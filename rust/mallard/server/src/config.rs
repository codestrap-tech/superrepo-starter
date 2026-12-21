use std::{
    env,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, bail, ensure};

pub const DEFAULT_JWKS_REFETCH_AFTER: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct Config {
    pub database_url: String,
    pub catalog: String,
    pub data_path: PathBuf,
    pub extension_directory: Option<PathBuf>,
    pub http_addr: SocketAddr,
    pub cloudflare_addr: Option<SocketAddr>,
    pub token_issuers: Vec<TokenIssuer>,
    pub jwks_refetch_after: Duration,
    pub metrics_addr: SocketAddr,
    pub queue_metrics_every: Duration,
    pub environment: String,
    pub duckdb_threads: u32,
    pub duckdb_memory_limit: String,
    pub duckdb_temp_directory: Option<PathBuf>,
    pub read_limits: ReadDefaults,
    pub cache_bytes: u64,
    pub admins: Vec<String>,
    pub otlp_traces_url: Option<String>,
    pub transform_concurrency: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenIssuer {
    pub issuer: String,
    pub jwks: String,
    #[serde(default)]
    pub audiences: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct ReadDefaults {
    pub timeout: Duration,
    pub max_rows: u32,
    pub max_bytes: usize,
    pub concurrent_reads: usize,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let catalog = required("MALLARD_CATALOG")?;
        check_catalog(&catalog).context("MALLARD_CATALOG")?;
        let http_addr = http_listener(
            optional("MALLARD_HTTP_ADDR")?
                .as_deref()
                .unwrap_or("127.0.0.1:8480"),
        )?;
        let cloudflare_addr = optional("MALLARD_CLOUDFLARE_ADDR")?
            .as_deref()
            .map(cloudflare_listener)
            .transpose()?;
        let token_issuers = optional("MALLARD_TOKEN_ISSUERS")?
            .map_or(Ok(Vec::new()), |v| token_issuers(&v))
            .context("MALLARD_TOKEN_ISSUERS")?;
        if let Some(addr) = cloudflare_addr {
            ensure!(
                addr != http_addr,
                "MALLARD_CLOUDFLARE_ADDR must differ from MALLARD_HTTP_ADDR: only the \
                 Tailscale listener reads Tailscale-User-Login"
            );
            ensure!(
                !token_issuers.is_empty(),
                "MALLARD_CLOUDFLARE_ADDR needs MALLARD_TOKEN_ISSUERS to verify forwarded tokens. \
                    Configure at least one issuer or unset the listener address."
            );
        }
        let jwks_refetch_after =
            duration("MALLARD_JWKS_REFETCH_AFTER")?.unwrap_or(DEFAULT_JWKS_REFETCH_AFTER);
        ensure!(
            (Duration::from_secs(1)..=DEFAULT_JWKS_REFETCH_AFTER).contains(&jwks_refetch_after),
            "MALLARD_JWKS_REFETCH_AFTER must be between 1s and 10s"
        );
        let data_path = PathBuf::from(optional("MALLARD_DATA_PATH")?.unwrap_or("/lake".into()));
        Ok(Self {
            database_url: required("MALLARD_DATABASE_URL")?,
            catalog,
            data_path: data_path
                .canonicalize()
                .with_context(|| format!("Cannot open MALLARD_DATA_PATH {}. Mount the lake data directory there and check its permissions.", data_path.display()))?,
            extension_directory: optional_path("MALLARD_DUCKDB_EXTENSION_DIRECTORY")?,
            http_addr,
            cloudflare_addr,
            token_issuers,
            metrics_addr: metrics_listener(
                optional("MALLARD_METRICS_ADDR")?
                    .as_deref()
                    .unwrap_or("127.0.0.1:9480"),
            )?,
            environment: optional("MALLARD_ENVIRONMENT")?.unwrap_or("prod".into()),
            duckdb_threads: parsed("MALLARD_DUCKDB_THREADS", 4)?,
            duckdb_memory_limit: optional("MALLARD_DUCKDB_MEMORY_LIMIT")?.unwrap_or("4GB".into()),
            duckdb_temp_directory: optional_path("MALLARD_DUCKDB_TEMP_DIRECTORY")?,
            read_limits: ReadDefaults {
                timeout: duration("MALLARD_READ_TIMEOUT")?.unwrap_or(Duration::from_secs(30)),
                max_rows: parsed("MALLARD_READ_MAX_ROWS", 100_000)?,
                max_bytes: parsed("MALLARD_READ_MAX_BYTES", 64 * 1024 * 1024)?,
                concurrent_reads: slots("MALLARD_CONCURRENT_READS", 4)?,
            },
            cache_bytes: parsed("MALLARD_CACHE_BYTES", 512 * 1024 * 1024)?,
            admins: optional("MALLARD_ADMINS")?
                .map(|s| {
                    s.split(',')
                        .map(|a| a.trim().to_owned())
                        .filter(|a| !a.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            otlp_traces_url: optional("MALLARD_OTLP_TRACES_URL")?,
            jwks_refetch_after,
            queue_metrics_every: duration("MALLARD_QUEUE_METRICS_EVERY")?
                .unwrap_or(Duration::from_secs(30)),
            transform_concurrency: slots("MALLARD_TRANSFORM_CONCURRENCY", 2)?,
        })
    }
}

const CATALOG_KEYS: &[&str] = &[
    "host",
    "hostaddr",
    "port",
    "dbname",
    "user",
    "sslmode",
    "application_name",
    "connect_timeout",
];

fn check_catalog(catalog: &str) -> anyhow::Result<()> {
    let conninfo = catalog
        .strip_prefix("ducklake:postgres:")
        .context("must be a ducklake:postgres: connection string")?;
    for pair in conninfo.split_whitespace() {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let plain = !value.is_empty()
            && !value.contains("://")
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/'));
        if !CATALOG_KEYS.contains(&key) || !plain {
            bail!(
                "must be key=value pairs of {}, each value only letters, digits and . _ - : /; \
                 libpq takes the password from PGPASSWORD, which DuckDB never shows",
                CATALOG_KEYS.join(", ")
            );
        }
    }
    Ok(())
}

fn optional(name: &str) -> anyhow::Result<Option<String>> {
    match env::var(name) {
        Ok(value) if value.is_empty() => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => {
            bail!("{name} contains invalid UTF-8. Set it to a UTF-8 value.")
        }
    }
}

fn resolve_path(path: &Path) -> std::io::Result<PathBuf> {
    match path.canonicalize() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            match (path.parent(), path.file_name()) {
                (Some(parent), Some(name)) => Ok(resolve_path(parent)?.join(name)),
                _ => Err(err),
            }
        }
        result => result,
    }
}

fn optional_path(name: &str) -> anyhow::Result<Option<PathBuf>> {
    optional(name)?
        .map(|path| resolve_path(&std::path::absolute(path)?))
        .transpose()
        .with_context(|| format!("Cannot resolve the path in {name}. Check its existing parent directories and permissions"))
}

fn required(name: &str) -> anyhow::Result<String> {
    optional(name)?
        .with_context(|| format!("{name} is missing or empty. Set {name} before starting Mallard."))
}

fn parsed<T: std::str::FromStr>(name: &str, default: T) -> anyhow::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    optional(name)?.map_or(Ok(default), |v| {
        v.parse().with_context(|| {
            format!(
                "Invalid {name}. Set it to a nonnegative whole number within the supported range"
            )
        })
    })
}

const MAX_SLOTS: usize = 64;

fn slots(name: &str, default: usize) -> anyhow::Result<usize> {
    let slots = parsed(name, default)?;
    check_slots(slots).with_context(|| format!("{name}={slots}"))?;
    Ok(slots)
}

fn check_slots(slots: usize) -> anyhow::Result<()> {
    ensure!(
        (1..=MAX_SLOTS).contains(&slots),
        "must be from 1 to {MAX_SLOTS}"
    );
    Ok(())
}

fn http_listener(value: &str) -> anyhow::Result<SocketAddr> {
    let addr: SocketAddr = value.parse().context(
        "Invalid MALLARD_HTTP_ADDR. Use a loopback IP address and port, such as 127.0.0.1:8480",
    )?;
    ensure!(
        addr.ip().is_loopback(),
        "MALLARD_HTTP_ADDR must be a loopback address"
    );
    Ok(addr)
}

fn cloudflare_listener(value: &str) -> anyhow::Result<SocketAddr> {
    let addr: SocketAddr = value.parse().context(
        "Invalid MALLARD_CLOUDFLARE_ADDR. Supply a loopback or private IPv4 address and port",
    )?;
    ensure!(
        addr.ip().is_loopback() || matches!(addr, SocketAddr::V4(v4) if v4.ip().is_private()),
        "MALLARD_CLOUDFLARE_ADDR must be a loopback address or a private IPv4 address"
    );
    Ok(addr)
}

fn token_issuers(value: &str) -> anyhow::Result<Vec<TokenIssuer>> {
    let issuers: Vec<TokenIssuer> = serde_json::from_str(value)?;
    for issuer in &issuers {
        ensure!(
            !issuer.issuer.is_empty(),
            "An issuer name is empty. Set issuer to the exact iss value used by the token signer."
        );
        let jwks = reqwest::Url::parse(&issuer.jwks).context(
            "Invalid jwks URL. Set jwks to the absolute HTTPS URL for the issuer’s signing keys",
        )?;
        let loopback = matches!(jwks.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        ensure!(
            jwks.scheme() == "https" || (jwks.scheme() == "http" && loopback),
            "The jwks URL must be https. Use HTTPS for the issuer’s signing keys, or HTTP on \
                loopback for local tests."
        );
        ensure!(
            issuer.audiences.iter().all(|a| !a.is_empty()),
            "Issuer {} has an empty audience. Supply a nonempty audience name or remove the empty entry.",
            issuer.issuer
        );
    }
    let mut names: Vec<&str> = issuers.iter().map(|i| i.issuer.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    ensure!(
        names.len() == issuers.len(),
        "An issuer is listed twice. Keep one entry per issuer and put its audiences in that entry."
    );
    Ok(issuers)
}

fn metrics_listener(value: &str) -> anyhow::Result<SocketAddr> {
    let addr: SocketAddr = value.parse().context(
        "Invalid MALLARD_METRICS_ADDR. Supply a loopback or Tailscale IP address and port",
    )?;
    let tailnet = match addr.ip() {
        std::net::IpAddr::V4(ip) => ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64,
        std::net::IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    };
    if !addr.ip().is_loopback() && !tailnet {
        bail!("MALLARD_METRICS_ADDR must be a loopback or Tailscale address, not {addr}");
    }
    Ok(addr)
}

pub fn duration(name: &str) -> anyhow::Result<Option<Duration>> {
    let Some(value) = optional(name)? else {
        return Ok(None);
    };
    parse_duration(&value)
        .map(Some)
        .with_context(|| format!("Invalid duration for {name}. Use a positive whole number and a unit, such as 250ms, 30s, 5m or 1h"))
}

fn parse_duration(value: &str) -> anyhow::Result<Duration> {
    let units = [("ms", 1), ("s", 1_000), ("m", 60_000), ("h", 3_600_000)];
    let (number, scale) = units
        .into_iter()
        .find_map(|(unit, scale)| value.strip_suffix(unit).map(|n| (n, scale)))
        .context("expected a number followed by ms, s, m or h")?;
    let millis = number
        .parse::<u64>()?
        .checked_mul(scale)
        .context("Duration exceeds the millisecond range. Choose a shorter interval.")?;
    ensure!(millis > 0, "must be more than zero");
    Ok(Duration::from_millis(millis))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_cloudflare_listener_accepts_a_private_network_address() {
        for value in ["127.0.0.1:8482", "[::1]:8482"] {
            assert!(http_listener(value).is_ok());
            assert!(cloudflare_listener(value).is_ok());
        }
        for value in ["10.0.0.2:8482", "172.16.0.2:8482", "192.168.1.2:8482"] {
            assert!(http_listener(value).is_err());
            assert_eq!(
                cloudflare_listener(value).unwrap(),
                value.parse::<SocketAddr>().unwrap()
            );
        }
        for value in [
            "0.0.0.0:8482",
            "[::]:8482",
            "203.0.113.4:8482",
            "100.64.0.1:8482",
            "169.254.1.1:8482",
            "[2001:db8::1]:8482",
        ] {
            assert!(http_listener(value).is_err(), "{value}");
            assert!(cloudflare_listener(value).is_err(), "{value}");
        }
    }

    #[test]
    fn metrics_listen_on_loopback_or_the_tailnet_only() {
        for ok in [
            "127.0.0.1:9480",
            "100.70.237.37:9480",
            "[fd7a:115c:a1e0::d335:ed26]:9481",
            "[::1]:9480",
        ] {
            assert!(metrics_listener(ok).is_ok(), "{ok}");
        }
        for bad in [
            "0.0.0.0:9480",
            "192.168.0.232:9480",
            "100.128.0.1:9480",
            "[::]:9480",
        ] {
            assert!(metrics_listener(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_catalog_cannot_carry_a_password() {
        for ok in [
            "ducklake:postgres:host=127.0.0.1 port=5433 dbname=lake user=lake_reader",
            "ducklake:postgres:dbname=lake user=lake_writer sslmode=disable",
            "ducklake:postgres:host=/run/postgresql hostaddr=fd7a:115c:a1e0::1 application_name=mallard-query_1",
        ] {
            assert!(check_catalog(ok).is_ok(), "{ok}");
        }
        for bad in [
            "ducklake:postgres:postgres://lake_reader:secret@127.0.0.1:5433/lake",
            "ducklake:postgres:postgresql://lake_reader:secret@127.0.0.1/lake",
            "ducklake:postgres:postgresql://127.0.0.1/lake?user=lake_reader&password=secret",
            "ducklake:postgres:host=127.0.0.1 dbname=lake user=lake_reader password=secret",
            "ducklake:postgres:host=127.0.0.1 dbname=lake PASSWORD=secret",
            "ducklake:postgres:host=127.0.0.1 dbname=lake passfile=/tmp/pass",
            "ducklake:postgres:host=127.0.0.1 dbname=lake user='lake_reader' password='secret'",
            "ducklake:postgres:host=127.0.0.1 dbname=lake sslpassword=secret",
            "ducklake:postgres:host = 127.0.0.1",
            "ducklake:/lake/catalog.ducklake",
            "ducklake:postgres:host=127.0.0.1 application_name=postgresql://u@h/db?password=secret",
            "ducklake:postgres:host=postgresql://127.0.0.1/lake",
            "ducklake:postgres:host=127.0.0.1 user=lake_reader:secret@h",
        ] {
            assert!(check_catalog(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn read_slots_are_bounded() {
        for ok in [1, 2, MAX_SLOTS] {
            assert!(check_slots(ok).is_ok(), "{ok}");
        }
        for bad in [0, MAX_SLOTS + 1, i64::MAX as usize + 1, usize::MAX] {
            assert!(check_slots(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("250ms").unwrap(), Duration::from_millis(250));
        assert_eq!(parse_duration("90s").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("10m").unwrap(), Duration::from_secs(600));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        for bad in ["", "10", "m", "0s", "0ms", "-1m", "1d"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }
}
