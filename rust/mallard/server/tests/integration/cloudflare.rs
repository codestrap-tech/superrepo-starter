use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::support::{Lake, QueryProcess};
use aws_lc_rs::{
    rand::SystemRandom,
    rsa::{KeyPair, KeySize, PublicKeyComponents},
    signature::{KeyPair as _, RSA_PKCS1_SHA256},
};
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{RequestBuilder, StatusCode as Status};
use serde_json::{Value, json};

const ADMIN: &str = "admin@example.com";
const MCP: &str = "https://issuer.test/mcp";
const OPS: &str = "https://issuer.test/ops";
const DOWN: &str = "https://issuer.test/down";
const MCP_AUDIENCE: &str = "https://lake.test/mcp";
const USER: &str = "user_01OPERATOR";

struct Signer {
    key: KeyPair,
    kid: String,
}

impl Signer {
    fn new(kid: &str) -> Self {
        Self {
            key: KeyPair::generate(KeySize::Rsa2048).unwrap(),
            kid: kid.to_owned(),
        }
    }

    fn jwk(&self) -> Value {
        let public = PublicKeyComponents::<Vec<u8>>::from(self.key.public_key());
        json!({
            "kty": "RSA", "use": "sig", "alg": "RS256", "kid": self.kid,
            "n": URL_SAFE_NO_PAD.encode(&public.n), "e": URL_SAFE_NO_PAD.encode(&public.e),
        })
    }

    fn sign(&self, header: &Value, claims: &Value) -> String {
        let message = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                message.as_bytes(),
                &mut signature,
            )
            .unwrap();
        format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
    }

    fn token(&self, iss: &str, edit: impl FnOnce(&mut Value)) -> String {
        let mut claims = json!({ "iss": iss, "sub": USER, "iat": now(), "exp": now() + 300 });
        edit(&mut claims);
        self.sign(
            &json!({ "alg": "RS256", "typ": "JWT", "kid": self.kid }),
            &claims,
        )
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[derive(Clone, Default)]
struct Jwks {
    keys: Arc<Mutex<Vec<Value>>>,
    failing: Arc<AtomicBool>,
    fetches: Arc<AtomicUsize>,
}

async fn serve_jwks(jwks: Jwks) -> String {
    async fn keys(State(jwks): State<Jwks>) -> Result<Json<Value>, StatusCode> {
        jwks.fetches.fetch_add(1, Ordering::SeqCst);
        if jwks.failing.load(Ordering::SeqCst) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        Ok(Json(json!({ "keys": *jwks.keys.lock().unwrap() })))
    }
    let app = Router::new()
        .route("/jwks", get(keys))
        .route("/down", get(|| async { StatusCode::BAD_GATEWAY }))
        .with_state(jwks);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn status(request: RequestBuilder) -> Status {
    request.send().await.unwrap().status()
}

pub(super) async fn journey_tokens() -> (Value, [String; 3]) {
    let signer = Signer::new("journeys");
    let jwks = Jwks::default();
    jwks.keys.lock().unwrap().push(signer.jwk());
    let base = serve_jwks(jwks).await;
    let issuers = json!([
        { "issuer": OPS, "jwks": format!("{base}/jwks") },
        { "issuer": MCP, "jwks": format!("{base}/jwks") },
    ]);
    (
        issuers,
        [
            signer.token(OPS, |_| {}),
            signer.token(OPS, |claims| {
                claims["sub"] = json!("another-operator");
                claims["exp"] = json!(now() as f64 + 300.5);
            }),
            signer.token(MCP, |_| {}),
        ],
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cloudflare_listener_is_mallard_api_and_checks_every_token_sent() {
    let lake = Lake::empty().await;
    let writer = &lake.db;
    let parser = duckdb::Connection::open_in_memory().unwrap();
    let definition=mallard_server::transforms::Definition::build(&parser,serde_json::from_value(json!({
        "project":"test","name":"sample","lakeSchema":"main",
        "sql":"CREATE OR REPLACE TABLE items AS SELECT 1 AS id","checks":[],"schedule":{"mode":"manual"}
    })).unwrap()).unwrap();
    mallard_server::transforms::catalog::save(
        &mut writer.acquire().await.unwrap(),
        &definition,
        None,
        "test",
    )
    .await
    .unwrap();
    let signer = Signer::new("key-1");
    let jwks = Jwks::default();
    jwks.keys.lock().unwrap().push(signer.jwk());
    let base = serve_jwks(jwks.clone()).await;
    let issuers = json!([
        { "issuer": MCP, "jwks": format!("{base}/jwks"), "audiences": [MCP_AUDIENCE, "client_test"] },
        { "issuer": OPS, "jwks": format!("{base}/jwks") },
        { "issuer": DOWN, "jwks": format!("{base}/down") },
    ]);
    let query = QueryProcess::with_private_store(
        &lake.postgres,
        &[
            ("MALLARD_ADMINS", ADMIN),
            ("MALLARD_JWKS_REFETCH_AFTER", "1s"),
        ],
        Some(&issuers.to_string()),
    )
    .await;
    let cloudflare = query.cloudflare.clone().unwrap();
    assert_eq!(
        status(query.client.post(format!("{cloudflare}/mcp"))).await,
        Status::NOT_FOUND
    );
    assert_eq!(
        query
            .client
            .post(format!(
                "{cloudflare}/arrow.flight.protocol.FlightService/GetFlightInfo"
            ))
            .header("content-type", "application/grpc")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let client = &query.client;
    let sql = |token: Option<&str>| {
        let request = client
            .post(format!("{cloudflare}/sql"))
            .json(&json!({ "label": "test.read", "sql": "SELECT 1 AS one" }));
        match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    };
    let change_schedule = |token: &str| {
        client
            .put(format!("{cloudflare}/transforms/test/sample/schedule"))
            .header("Tailscale-User-Login", ADMIN)
            .bearer_auth(token)
            .json(&json!({"version":1,"schedule":{"mode":"manual"}}))
    };

    let unattributed = client
        .post(format!("{cloudflare}/sql"))
        .header("Tailscale-User-Login", ADMIN)
        .json(&json!({ "label": "test.unattributed", "sql": "SELECT 1" }));
    assert_eq!(status(unattributed).await, Status::OK);
    let forged_change_schedule = client
        .put(format!("{cloudflare}/transforms/test/sample/schedule"))
        .header("Tailscale-User-Login", ADMIN)
        .json(&json!({"version":1,"schedule":{"mode":"manual"}}));
    assert_eq!(status(forged_change_schedule).await, Status::FORBIDDEN);
    let (caller, user): (String, Option<String>) =
        sqlx::query_as("SELECT caller, user_id FROM query_log WHERE label = 'test.unattributed'")
            .fetch_one(writer)
            .await
            .unwrap();
    assert_eq!((caller.as_str(), user.as_deref()), ("mallard-api", None));

    for (what, value) in [
        ("another scheme", "Basic dXNlcjpwYXNz"),
        ("an empty token", "Bearer "),
        ("a bare scheme", "Bearer"),
        ("an empty header", ""),
    ] {
        let request = client
            .post(format!("{cloudflare}/sql"))
            .header("Authorization", value)
            .json(&json!({ "sql": "SELECT 1" }));
        assert_eq!(status(request).await, Status::UNAUTHORIZED, "{what}");
    }
    let two = client
        .post(format!("{cloudflare}/sql"))
        .bearer_auth(signer.token(OPS, |_| {}))
        .header("Authorization", "Basic dXNlcjpwYXNz")
        .json(&json!({ "sql": "SELECT 1" }));
    assert_eq!(status(two).await, Status::UNAUTHORIZED, "two headers");

    let ops = signer.token(OPS, |_| {});
    assert_eq!(status(sql(Some(&ops))).await, Status::OK);
    let fractional = signer.token(OPS, |claims| {
        claims["exp"] = json!(now() as f64 + 300.5);
        claims["nbf"] = json!(now() as f64 - 2.25);
    });
    assert_eq!(status(sql(Some(&fractional))).await, Status::OK);
    let job: Value = client
        .post(format!("{cloudflare}/transforms/test/sample/runs"))
        .bearer_auth(&ops)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(job["state"], "queued");
    let id = job["id"].as_str().unwrap();
    let got = client
        .get(format!("{cloudflare}/transforms/test/sample/runs/{id}"))
        .bearer_auth(&ops)
        .send()
        .await
        .unwrap();
    assert_eq!(got.status(), Status::OK);
    let got: Value = got.json().await.unwrap();
    let got = &got["run"];
    assert_eq!(got["id"], id);
    assert!(
        got["queuedAt"].as_str().is_some_and(|t| t.ends_with('Z')),
        "{got}"
    );
    assert!(
        got["startedAt"].is_null() && got["finishedAt"].is_null(),
        "{got}"
    );
    assert_eq!(status(change_schedule(&ops)).await, Status::FORBIDDEN);
    let polled = client.get(format!("{cloudflare}/transforms/test/sample/runs/{id}"));
    assert_eq!(status(polled).await, Status::OK);

    let (caller, user): (String, Option<String>) =
        sqlx::query_as("SELECT caller, user_id FROM query_log WHERE label = 'test.read'")
            .fetch_one(writer)
            .await
            .unwrap();
    assert_eq!(
        (caller.as_str(), user.as_deref()),
        ("mallard-api", Some(USER))
    );
    let by: String =
        sqlx::query_scalar("SELECT requested_by FROM transform_runs WHERE id=$1::uuid")
            .bind(id)
            .fetch_one(writer)
            .await
            .unwrap();
    assert_eq!(by, format!("mallard-api:{USER}"));
    let mcp = signer.token(MCP, |c| c["aud"] = json!(MCP_AUDIENCE));
    assert_eq!(status(sql(Some(&mcp))).await, Status::OK);
    let mut stranger = Signer::new("key-1");
    let refused = [
        (
            "wrong audience",
            signer.token(MCP, |c| c["aud"] = json!("https://other.test")),
        ),
        ("no audience", signer.token(MCP, |_| {})),
        (
            "wrong audience with fractional expiry",
            signer.token(MCP, |c| {
                c["aud"] = json!("https://other.test");
                c["exp"] = json!(now() as f64 + 300.5);
            }),
        ),
        (
            "expired",
            signer.token(OPS, |c| c["exp"] = json!(now() - 120)),
        ),
        (
            "not yet valid",
            signer.token(OPS, |c| c["nbf"] = json!(now() + 300)),
        ),
        (
            "expired fractional date",
            signer.token(OPS, |c| {
                c["exp"] = json!(now() as f64 - 120.5);
            }),
        ),
        (
            "future fractional date",
            signer.token(OPS, |c| {
                c["exp"] = json!(now() as f64 + 600.5);
                c["nbf"] = json!(now() as f64 + 300.25);
            }),
        ),
        (
            "text date",
            signer.token(OPS, |c| {
                c["exp"] = json!(format!("{}.5", now() + 300));
            }),
        ),
        (
            "no expiry",
            signer.token(OPS, |c| {
                c.as_object_mut().unwrap().remove("exp");
            }),
        ),
        (
            "no subject",
            signer.token(OPS, |c| {
                c.as_object_mut().unwrap().remove("sub");
            }),
        ),
        ("unknown issuer", signer.token("https://evil.test", |_| {})),
        ("alg none", {
            let claims = json!({ "iss": OPS, "sub": USER, "exp": now() + 300 });
            format!(
                "{}.{}.",
                URL_SAFE_NO_PAD.encode(json!({ "alg": "none", "kid": "key-1" }).to_string()),
                URL_SAFE_NO_PAD.encode(claims.to_string())
            )
        }),
        ("HS256", {
            let token = signer.token(OPS, |_| {});
            let rest = token.split_once('.').unwrap().1;
            format!(
                "{}.{rest}",
                URL_SAFE_NO_PAD.encode(json!({ "alg": "HS256", "kid": "key-1" }).to_string())
            )
        }),
        (
            "another key under a known key ID",
            stranger.token(OPS, |_| {}),
        ),
        (
            "another signing key with fractional dates",
            stranger.token(OPS, |c| {
                c["exp"] = json!(now() as f64 + 300.5);
                c["nbf"] = json!(now() as f64 - 2.25);
            }),
        ),
        ("tampered claims", {
            let token = signer.token(OPS, |_| {});
            let mut parts: Vec<&str> = token.split('.').collect();
            let claims = URL_SAFE_NO_PAD.encode(
                json!({ "iss": OPS, "sub": "user_01SOMEONE_ELSE", "exp": now() + 300 }).to_string(),
            );
            parts[1] = &claims;
            parts.join(".")
        }),
        ("not a token", "not-a-jwt".to_owned()),
    ];
    for (what, token) in &refused {
        assert_eq!(
            status(sql(Some(token))).await,
            Status::UNAUTHORIZED,
            "{what}"
        );
    }

    let before = jwks.fetches.load(Ordering::SeqCst);
    stranger.kid = "key-unknown".into();
    for _ in 0..5 {
        let token = stranger.token(OPS, |_| {});
        assert_eq!(
            status(sql(Some(&token))).await,
            Status::UNAUTHORIZED,
            "unknown key"
        );
    }
    assert!(jwks.fetches.load(Ordering::SeqCst) - before <= 1);

    let down = signer.token(DOWN, |_| {});
    let response = sql(Some(&down)).send().await.unwrap();
    assert_eq!(response.status(), Status::SERVICE_UNAVAILABLE);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body["error"],
        "The server cannot verify the access token because issuer keys are unavailable. Retry shortly. If this persists, give the operator the traceId."
    );

    tokio::time::sleep(Duration::from_secs(1)).await;
    let rotated = Signer::new("key-2");
    jwks.keys.lock().unwrap().push(rotated.jwk());
    assert_eq!(
        status(sql(Some(&rotated.token(OPS, |_| {})))).await,
        Status::OK,
        "rotated key"
    );

    jwks.failing.store(true, Ordering::SeqCst);
    assert_eq!(
        status(sql(Some(&signer.token(OPS, |_| {})))).await,
        Status::OK
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    stranger.kid = "key-3".into();
    let unseen = stranger.token(OPS, |_| {});
    assert_eq!(
        status(sql(Some(&unseen))).await,
        Status::SERVICE_UNAVAILABLE
    );

    let tailnet_token = query
        .client
        .post(format!("{}/sql", query.http))
        .bearer_auth(&ops)
        .json(&json!({ "sql": "SELECT 1" }));
    assert_eq!(status(tailnet_token).await, Status::UNAUTHORIZED);
    assert_eq!(
        query.sql(json!({ "sql": "SELECT 1" })).await.status(),
        Status::OK
    );
}

#[test]
fn the_cloudflare_listener_needs_token_issuers() {
    let one = r#"{"issuer": "https://a.test", "jwks": "https://a.test/jwks"}"#;
    let good = format!("[{one}]");
    let twice = format!("[{one}, {one}]");
    let good = good.as_str();
    for (addr, issuers, refusal) in [
        ("127.0.0.1:8482", "", "needs MALLARD_TOKEN_ISSUERS"),
        ("172.16.0.2:8482", "", "needs MALLARD_TOKEN_ISSUERS"),
        ("127.0.0.1:8480", good, "must differ from MALLARD_HTTP_ADDR"),
        ("0.0.0.0:8482", good, "must be a loopback address"),
        (
            "127.0.0.1:8482",
            r#"[{"issuer": "https://a.test", "jwks": "http://a.test/jwks"}]"#,
            "must be https",
        ),
        (
            "127.0.0.1:8482",
            r#"[{"issuer": "https://a.test", "jwks": "https://a.test/jwks", "aud": ["x"]}]"#,
            "unknown field",
        ),
        ("127.0.0.1:8482", twice.as_str(), "listed twice"),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_mallard-server"))
            .arg("query")
            .env_clear()
            .env(
                "MALLARD_CATALOG",
                "ducklake:postgres:host=127.0.0.1 dbname=lake user=lake_reader",
            )
            .env(
                "MALLARD_DATABASE_URL",
                "postgres://analytics_api@127.0.0.1:1/lake",
            )
            .env("MALLARD_CLOUDFLARE_ADDR", addr)
            .env("MALLARD_TOKEN_ISSUERS", issuers)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(refusal),
            "{refusal}: {stderr}"
        );
    }
}
