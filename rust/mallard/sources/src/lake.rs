mod events;
mod transforms;

use std::{env, str::FromStr, time::Duration};

use anyhow::{Context as _, Result, anyhow, ensure};
use arrow_buffer::Buffer;
use arrow_ipc::reader::StreamDecoder;
use arrow_schema::ArrowError;
use mallard_protocol::{
    ARROW_STREAM, CACHED_HEADER, Catalog, ErrorBody, Format, SNAPSHOT_HEADER, STEP_HEADER,
    STEP_ID_HEADER, SqlRequest, SqlResponse, TRUNCATED_HEADER,
    activity::Activity,
    journeys::{Journey, JourneyDetail, RecordAnswer, StartJourney},
};
use reqwest::{Client, Method, RequestBuilder, Response, Url, header::HeaderMap};
use serde::de::DeserializeOwned;
use uuid::Uuid;

pub use events::Events;

use crate::{ARROW_LIMIT, ReadMeta, Refused, Reply};

const CONNECT: Duration = Duration::from_secs(5);
const ANSWER: Duration = Duration::from_secs(40);
const TRANSFER: Duration = Duration::from_secs(120);
const REFUSAL_LIMIT: usize = 64 << 10;
pub const JOURNEY_PAGE: usize = 100;

#[derive(Clone)]
pub struct Lake {
    base: String,
    http: Client,
}

impl Lake {
    pub fn new(url: &str, allow_http: bool) -> Result<Self> {
        Self::build(url, allow_http, None)
    }

    pub fn from_env(allow_http: bool) -> Result<Self> {
        let url = env::var("MALLARD_URL")
            .context("Set MALLARD_URL to the HTTPS address of Mallard on your tailnet")?;
        let ca = env::var_os("SSL_CERT_FILE")
            .map(|path| std::fs::read(path).context("Cannot read the CA bundle in SSL_CERT_FILE"))
            .transpose()?;
        Self::build(&url, allow_http, ca.as_deref())
    }

    fn build(url: &str, allow_http: bool, ca: Option<&[u8]>) -> Result<Self> {
        let base = url.trim_end_matches('/').to_owned();
        let parsed = Url::parse(&base).context("Invalid MALLARD_URL")?;
        let plain_http = allow_http && parsed.scheme() == "http";
        ensure!(
            (parsed.scheme() == "https" || plain_http)
                && parsed.host().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed.query().is_none()
                && parsed.fragment().is_none(),
            "Set MALLARD_URL to an HTTPS base URL without credentials, a query or a fragment"
        );
        let mut http = Client::builder()
            .https_only(!plain_http)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT);
        if plain_http {
            http = http.no_proxy();
        }
        if let Some(pem) = ca {
            http = http.tls_certs_merge(reqwest::Certificate::from_pem_bundle(pem)?);
        }
        Ok(Self {
            base,
            http: http.build()?,
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn name(&self) -> String {
        name_for(&self.base)
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{}/{path}", self.base))
            .timeout(ANSWER)
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let response = request.send().await.map_err(|e| self.unreachable(e))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let plain = is_plain_text(response.headers());
        let body = self.read_limited(response, REFUSAL_LIMIT).await?;
        Err(refusal(status.as_u16(), plain, &body))
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        let response = self.send(request).await?;
        response.json().await.map_err(|e| {
            if e.is_decode() {
                anyhow::Error::new(e).context(format!(
                    "{} answered in an unexpected shape. Check that the address points to a compatible Mallard server.",
                    self.base
                ))
            } else {
                self.interrupted(e)
            }
        })
    }

    pub async fn check(&self) -> Result<()> {
        let response = self.send(self.request(Method::GET, "healthz")).await?;
        let body = self.read_limited(response, REFUSAL_LIMIT).await?;
        ensure!(
            body.trim_ascii() == b"ok",
            "{} answered the health check without Mallard’s “ok”. Enter the address of a Mallard server.",
            self.base
        );
        Ok(())
    }

    pub async fn context(&self) -> Result<Catalog> {
        self.json(self.request(Method::GET, "context")).await
    }

    pub async fn query(&self, request: SqlRequest) -> Result<SqlResponse> {
        let request = SqlRequest {
            format: Format::Json,
            ..request
        };
        self.json(self.request(Method::POST, "sql").json(&request))
            .await
    }

    pub async fn arrow(&self, request: SqlRequest) -> Result<Reply> {
        let (meta, mut response) = self.arrow_response(request, ANSWER).await?;
        let unreadable = |error: ArrowError| {
            anyhow::Error::new(error).context(
                "Couldn’t read the Arrow result. Retry the query or check the server version.",
            )
        };
        let mut decoder = StreamDecoder::new();
        let mut batches = Vec::new();
        let mut received = 0;
        while let Some(chunk) = response.chunk().await.map_err(|e| self.interrupted(e))? {
            received += chunk.len();
            ensure!(
                received <= ARROW_LIMIT,
                "The result is larger than {} MiB. Add a LIMIT or select fewer columns.",
                ARROW_LIMIT >> 20
            );
            let mut buffer = Buffer::from(chunk);
            while let Some(batch) = decoder.decode(&mut buffer).map_err(unreadable)? {
                batches.push(batch);
            }
        }
        decoder.finish().map_err(unreadable)?;
        let schema = decoder
            .schema()
            .ok_or_else(|| unreadable(ArrowError::IpcError("The stream has no schema".into())))?;
        Ok(Reply {
            meta,
            schema,
            batches,
        })
    }

    pub async fn arrow_stream(&self, request: SqlRequest) -> Result<(ReadMeta, Response)> {
        self.arrow_response(request, TRANSFER).await
    }

    async fn arrow_response(
        &self,
        request: SqlRequest,
        timeout: Duration,
    ) -> Result<(ReadMeta, Response)> {
        let request = SqlRequest {
            format: Format::Arrow,
            ..request
        };
        let journey = request.journey_id.is_some();
        let response = self
            .send(
                self.request(Method::POST, "sql")
                    .timeout(timeout)
                    .json(&request),
            )
            .await?;
        let meta = self.meta(response.headers(), journey)?;
        Ok((meta, response))
    }

    fn meta(&self, headers: &HeaderMap, journey: bool) -> Result<ReadMeta> {
        let compatible = "Check that the address points to a compatible Mallard server.";
        ensure!(
            headers.get("content-type").and_then(|v| v.to_str().ok()) == Some(ARROW_STREAM),
            "{} answered without an Arrow stream. {compatible}",
            self.base
        );
        fn value<T: FromStr>(headers: &HeaderMap, name: &str, compatible: &str) -> Result<T> {
            headers
                .get(name)
                .with_context(|| format!("The response is missing {name}. {compatible}"))?
                .to_str()
                .ok()
                .and_then(|v| v.parse().ok())
                .with_context(|| format!("The response has an invalid {name}. {compatible}"))
        }
        Ok(ReadMeta {
            snapshot_id: Some(value(headers, SNAPSHOT_HEADER, compatible)?),
            step: journey
                .then(|| value(headers, STEP_HEADER, compatible))
                .transpose()?,
            step_id: journey
                .then(|| value(headers, STEP_ID_HEADER, compatible))
                .transpose()?,
            cached: value(headers, CACHED_HEADER, compatible)?,
            truncated: value(headers, TRUNCATED_HEADER, compatible)?,
        })
    }

    pub async fn start_journey(&self, question: String, agent: Option<String>) -> Result<Journey> {
        self.json(
            self.request(Method::POST, "journeys")
                .json(&StartJourney { question, agent }),
        )
        .await
    }

    pub async fn answer(&self, id: Uuid, answer: String, step_ids: Vec<Uuid>) -> Result<Journey> {
        self.json(
            self.request(Method::PUT, &format!("journeys/{id}/answer"))
                .json(&RecordAnswer { answer, step_ids }),
        )
        .await
    }

    pub async fn journeys(&self, offset: usize) -> Result<Vec<Journey>> {
        self.json(self.request(
            Method::GET,
            &format!("journeys?limit={JOURNEY_PAGE}&offset={offset}"),
        ))
        .await
    }

    pub async fn journey(&self, id: Uuid) -> Result<JourneyDetail> {
        self.json(self.request(Method::GET, &format!("journeys/{id}")))
            .await
    }

    pub async fn activity(&self) -> Result<Activity> {
        self.json(self.request(Method::GET, "activity")).await
    }

    pub async fn events(&self) -> Result<Events> {
        let request = self
            .http
            .get(format!("{}/journeys/events", self.base))
            .header("accept", "text/event-stream");
        let response = tokio::time::timeout(Duration::from_secs(10), self.send(request))
            .await
            .context("The journey stream did not open in time.")??;
        Events::new(response)
    }

    async fn read_limited(&self, mut response: Response, limit: usize) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| self.interrupted(e))? {
            ensure!(
                body.len() + chunk.len() <= limit,
                "{} answered with more than {} KiB where Mallard sends a short message. Check the address.",
                self.base,
                limit >> 10
            );
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    fn unreachable(&self, error: reqwest::Error) -> anyhow::Error {
        let base = &self.base;
        if error.is_connect() {
            anyhow!("Can't reach Mallard at {base}. Check the address and your network connection.")
        } else if error.is_timeout() {
            self.too_slow()
        } else {
            anyhow::Error::new(error).context(format!(
                "Couldn’t contact {base}. Check the address and try again."
            ))
        }
    }

    fn interrupted(&self, error: reqwest::Error) -> anyhow::Error {
        if error.is_timeout() {
            return self.too_slow();
        }
        anyhow::Error::new(error).context(format!(
            "Mallard at {} stopped partway through its answer. Check the connection and retry.",
            self.base
        ))
    }

    fn too_slow(&self) -> anyhow::Error {
        anyhow!(
            "Mallard at {} didn't answer within {} s. Retry or check the server.",
            self.base,
            ANSWER.as_secs()
        )
    }
}

pub fn name_for(base: &str) -> String {
    let rest = base.split_once("://").map_or(base, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = authority.rsplit_once(':').map_or(authority, |(h, _)| h);
    if host == "localhost" || host.parse::<std::net::IpAddr>().is_ok() {
        authority.to_owned()
    } else {
        host.split('.').next().unwrap_or(host).to_owned()
    }
}

pub fn base_url(typed: &str) -> Result<String> {
    let typed = typed.trim();
    ensure!(!typed.is_empty(), "Enter the address of a Mallard server.");
    ensure!(
        !typed.contains(char::is_whitespace),
        "Remove spaces from the server address."
    );
    let url = if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("https://{typed}")
    };
    let parsed = Url::parse(&url).ok();
    ensure!(
        parsed
            .as_ref()
            .is_some_and(|u| matches!(u.scheme(), "http" | "https")
                && u.host_str().is_some_and(|h| !h.is_empty())
                && u.query().is_none())
            && !url.contains('#'),
        "Enter an HTTP or HTTPS server address, such as https://host."
    );
    Ok(url.trim_end_matches('/').to_owned())
}

fn is_plain_text(headers: &HeaderMap) -> bool {
    headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/plain"))
}

fn refusal(status: u16, plain: bool, body: &[u8]) -> anyhow::Error {
    if let Ok(error) = serde_json::from_slice::<ErrorBody>(body) {
        return Refused {
            status,
            message: error.error,
            position: error.position,
        }
        .into();
    }
    if plain
        && let Ok(text) = std::str::from_utf8(body)
        && !text.trim().is_empty()
    {
        return Refused {
            status,
            message: text.to_owned(),
            position: None,
        }
        .into();
    }
    anyhow!(
        "The server returned HTTP {status} without a Mallard error message. Check the server and retry."
    )
}

#[cfg(test)]
mod tests {
    use std::{
        io::{self, BufRead as _, Write as _},
        net::{Shutdown, TcpListener},
        time::Instant,
    };

    use arrow_ipc::writer::StreamWriter;
    use arrow_schema::Schema;

    use super::*;

    fn read() -> SqlRequest {
        SqlRequest {
            sql: "SELECT 1".into(),
            ..SqlRequest::default()
        }
    }

    #[tokio::test]
    async fn an_unreachable_service_fails_quickly_and_plainly() {
        let lake = Lake::new("http://127.0.0.1:1", true).unwrap();
        let started = Instant::now();
        let error = lake.arrow(read()).await.err().unwrap();
        assert!(started.elapsed() < CONNECT * 2, "{:?}", started.elapsed());
        assert!(
            error.to_string().starts_with("Can't reach Mallard at"),
            "{error:#}"
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let lake = Lake::new(&format!("http://{}", listener.local_addr().unwrap()), true).unwrap();
        let (accepted, response) = tokio::join!(
            tokio::time::timeout(CONNECT, listener.accept()),
            lake.arrow_response(read(), Duration::from_millis(250)),
        );
        let _connection = accepted.unwrap().unwrap();
        let error = response.unwrap_err();
        assert!(
            error.to_string().contains("didn't answer within"),
            "{error:#}"
        );
    }

    #[test]
    fn servers_are_named_by_their_host() {
        let name = |base: &str| Lake::new(base, true).unwrap().name();
        assert_eq!(name("http://localhost:8080"), "localhost:8080");
        assert_eq!(name("http://127.0.0.1:53211/"), "127.0.0.1:53211");
        assert_eq!(name("https://lake.example.ts.net:8443"), "lake");
        assert_eq!(
            base_url(" lake.example.ts.net/ ").unwrap(),
            "https://lake.example.ts.net"
        );
        assert_eq!(
            base_url("http://localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        for invalid in [
            "",
            "https://",
            "ftp://example.com",
            "two hosts",
            "https://host/?query=1",
        ] {
            assert!(base_url(invalid).is_err(), "{invalid}");
        }
    }

    #[tokio::test]
    async fn incomplete_arrow_and_http_responses_report_the_failed_layer() {
        let ipc = StreamWriter::try_new(Vec::new(), &Schema::empty())
            .unwrap()
            .into_inner()
            .unwrap();
        for (body, length, message) in [
            (ipc.clone(), ipc.len() + 1, "stopped partway"),
            (ipc[..6].to_vec(), ipc.len(), "stopped partway"),
            (ipc[..6].to_vec(), 6, "read the Arrow result"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let lake =
                Lake::new(&format!("http://{}", listener.local_addr().unwrap()), true).unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                read_request(&mut socket);
                write!(socket, "HTTP/1.1 200 OK\r\ncontent-type: {ARROW_STREAM}\r\ncontent-length: {length}\r\n{SNAPSHOT_HEADER}: 1\r\n{CACHED_HEADER}: false\r\n{TRUNCATED_HEADER}: false\r\nconnection: close\r\n\r\n").unwrap();
                socket.write_all(&body).unwrap();
                socket.shutdown(Shutdown::Write).unwrap();
                _ = io::copy(&mut socket, &mut io::sink());
            });
            let error = lake.arrow(read()).await.err().expect("partial response");
            assert!(error.to_string().contains(message), "{error:#}");
            server.join().unwrap();
        }
    }

    fn read_request(socket: &mut std::net::TcpStream) {
        let mut reader = io::BufReader::new(socket);
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        io::Read::read_exact(&mut reader, &mut vec![0; length]).unwrap();
    }

    #[test]
    fn server_messages_are_verbatim_even_at_the_time_limit() {
        let error = refusal(504, false, br#"{"error":"timed out","traceId":"x"}"#);
        assert_eq!(error.to_string(), "timed out");
        let error = refusal(400, false, br#"{"error":"Parser Error: x","position":3}"#);
        assert_eq!(error.downcast_ref::<Refused>().unwrap().position, Some(3));
    }
}
