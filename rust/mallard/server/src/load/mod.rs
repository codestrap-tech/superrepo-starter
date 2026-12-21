pub mod backup;
mod copies;
pub mod execute;
pub mod groups;

pub mod scheduler;
pub mod trigger;

use anyhow::Context;
use duckdb::Connection;
pub use mallard_transforms::load::Sources;
use mallard_transforms::load::{R2Key, r2_bucket, r2_source, required_env, source_batch};
use std::sync::{Arc, Mutex};

use crate::{
    config::Config,
    duckdb_shared::{offline_config, quote},
    store,
};

pub struct Loader {
    pub config: Config,
    pub lake: LakeWriter,
    pub sources: Sources,
    pub copy_keys: copies::CopyKeys,
    pub db: sqlx::PgPool,
}

const CA_BUNDLES: &[&str] = &[
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

fn ca_bundle(candidates: &[&str]) -> anyhow::Result<std::path::PathBuf> {
    candidates
        .iter()
        .find_map(|p| std::fs::canonicalize(p).ok().filter(|p| p.is_file()))
        .with_context(|| {
            format!(
                "no CA bundle at {} to verify R2's certificate; install ca-certificates",
                candidates.join(", ")
            )
        })
}

pub struct LakeWriter {
    conn: Mutex<Connection>,
}

impl LakeWriter {
    fn open(config: &Config, sources: &Sources) -> anyhow::Result<Self> {
        let duckdb_config = offline_config(config.extension_directory.as_deref())?
            .with("threads", config.duckdb_threads.to_string())?;
        let conn = Connection::open_in_memory_with_flags(duckdb_config)?;
        let data_path = &config.data_path;
        let reads_r2 = sources.entries().any(|(_, _, _, key)| key.is_some());
        if reads_r2 {
            conn.execute_batch("LOAD httpfs").context(
                "Cannot load httpfs for the R2 source. Check the matching extension in \
                    MALLARD_DUCKDB_EXTENSION_DIRECTORY",
            )?;
        }
        conn.execute_batch("LOAD ducklake; LOAD postgres;")
            .context("Cannot load the ducklake and postgres extensions. Check the extensions shipped with \
                this DuckDB version")?;
        conn.execute_batch(&format!(
            "ATTACH {catalog} AS lake (DATA_PATH {data}, METADATA_SCHEMA 'ducklake');
             USE lake;
             SET memory_limit = {memory};
             SET temp_directory = {temp};",
            catalog = quote(&config.catalog),
            data = quote(&format!("{}/", data_path.display())),
            memory = quote(&config.duckdb_memory_limit),
            temp = quote(
                &config
                    .duckdb_temp_directory
                    .as_ref()
                    .map_or(String::new(), |d| d.display().to_string())
            ),
        ))
        .context(
            "Cannot open the lake for loading. Check MALLARD_CATALOG, the writer credentials and \
            MALLARD_DATA_PATH",
        )?;
        conn.execute_batch(&format!(
            "CALL lake.set_option('parquet_row_group_size_bytes', '{ROW_GROUP_BYTES}');"
        ))
        .context("Cannot set the lake row group size. Check that the writer can update DuckLake catalog settings")?;
        for (bucket, _, _, r2) in sources.entries() {
            if let Some(key) = r2 {
                create_r2_secret(&conn, bucket, key)?;
            }
        }
        let mut allowed = vec![format!("{}/", data_path.display())];
        allowed.extend(
            config
                .duckdb_temp_directory
                .iter()
                .map(|d| format!("{}/", d.display())),
        );
        allowed.extend(sources.entries().map(|(_, _, s, _)| s.uri_prefix.clone()));
        let allowed: Vec<String> = allowed.iter().map(|d| quote(d)).collect();
        let ca = if reads_r2 {
            let path = quote(&ca_bundle(CA_BUNDLES)?.display().to_string());
            format!("SET ca_cert_file = {path}; SET allowed_paths = [{path}];")
        } else {
            String::new()
        };
        conn.execute_batch(&format!(
            "{ca}
             SET allowed_directories = [{}];
             SET enable_external_access = false;
             SET allow_community_extensions = false;
             SET lock_configuration = true;",
            allowed.join(", ")
        ))
        .context(
            "Cannot apply the loader’s DuckDB access restrictions. Check its extension, data and \
            spill directories",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn connection(&self) -> anyhow::Result<Connection> {
        self.session("USE lake;")
    }

    fn session(&self, setup: &str) -> anyhow::Result<Connection> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("The lake writer connection was interrupted. Restart the loader before running another transform."))?;
        let job = conn.try_clone()?;
        job.execute_batch(setup)?;
        Ok(job)
    }
}

impl Loader {
    pub fn open(config: Config, db: sqlx::PgPool) -> anyhow::Result<Self> {
        let sources = Sources::from_env()?;
        let lake = LakeWriter::open(&config, &sources)?;
        Ok(Self {
            lake,
            sources,
            copy_keys: copies::CopyKeys::from_env()?,
            db,
            config,
        })
    }
}

pub async fn publish_sources(db: &sqlx::PgPool, sources: &Sources) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    crate::transforms::catalog::lock(&mut tx).await?;
    sqlx::query("DELETE FROM transform_sources")
        .execute(&mut *tx)
        .await?;
    for (bucket, name, _, key) in sources.entries() {
        sqlx::query("INSERT INTO transform_sources(bucket, kind, connection, account_id) VALUES ($1, $2, $3, $4)")
            .bind(bucket)
            .bind(if key.is_some() { "r2" } else { "local" })
            .bind(name.to_ascii_lowercase())
            .bind(key.map(|k| &k.account_id))
            .execute(&mut *tx).await?;
    }
    sqlx::query(
        "UPDATE transform_versions v
         SET definition = jsonb_set(definition, '{spec,source}', (definition #> '{spec,source}') ||
           jsonb_strip_nulls(jsonb_build_object('kind', s.kind, 'connection', s.connection, 'accountId', s.account_id)))
         FROM transform_sources s
         WHERE definition #>> '{spec,source,bucket}' = s.bucket AND definition #>> '{spec,source,connection}' IS NULL"
    ).execute(&mut *tx).await?;
    anyhow::ensure!(!sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM transform_versions WHERE definition #>> '{spec,source,bucket}' IS NOT NULL AND definition #>> '{spec,source,connection}' IS NULL)"
    ).fetch_one(&mut *tx).await?, "Missing loader configuration for an existing bucket");
    tx.commit().await?;
    Ok(())
}

pub async fn run(config: Config) -> anyhow::Result<()> {
    let connections = u32::try_from(config.transform_concurrency)? + 3;
    let db = store::connect_pool(&config.database_url, connections).await?;
    store::migrate(&db).await?;
    let loader = Loader::open(config, db)?;
    tracing::info!(
        concurrency = loader.config.transform_concurrency,
        "loader started"
    );
    scheduler::run(Arc::new(loader)).await
}

fn create_r2_secret(conn: &Connection, bucket: &str, key: &R2Key) -> anyhow::Result<()> {
    let name: String = bucket
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    conn.execute(
        &format!("CREATE SECRET r2_{name} (TYPE r2, KEY_ID ?, SECRET ?, ACCOUNT_ID ?, SCOPE ?)"),
        [
            key.access_key_id.as_str(),
            key.secret_access_key.as_str(),
            key.account_id.as_str(),
            &format!("r2://{bucket}/"),
        ],
    )
    .with_context(|| {
        format!(
            "Cannot configure credentials for R2 bucket {bucket}. Check the loader’s R2 settings"
        )
    })?;
    Ok(())
}

const ROW_GROUP_BYTES: &str = "8MB";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_bucket_gets_its_own_r2_secret_from_parameters() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("INSTALL httpfs; LOAD httpfs;").unwrap();
        for (bucket, account) in [
            ("example-traces", "fake-account-a"),
            ("example-raw", "fake-account-b"),
        ] {
            let key = R2Key {
                account_id: account.into(),
                access_key_id: "fake-key-id".into(),
                secret_access_key: "fake-secret".into(),
            };
            create_r2_secret(&conn, bucket, &key).unwrap();
        }
        let mut statement = conn
            .prepare(
                "SELECT name, type, scope[1], secret_string FROM duckdb_secrets() ORDER BY name",
            )
            .unwrap();
        let secrets: Vec<(String, String, String, String)> = statement
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let summary: Vec<(&str, &str, &str)> = secrets
            .iter()
            .map(|(name, kind, scope, _)| (name.as_str(), kind.as_str(), scope.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                ("r2_example_raw", "r2", "r2://example-raw/"),
                ("r2_example_traces", "r2", "r2://example-traces/"),
            ]
        );
        for (_, _, _, shown) in &secrets {
            assert!(
                shown.contains("fake-account") && !shown.contains("fake-secret"),
                "{shown}"
            );
        }
    }

    #[test]
    fn the_ca_bundle_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.pem").display().to_string();
        let err = ca_bundle(&[&missing]).unwrap_err().to_string();
        assert!(err.contains("no CA bundle at"), "{err}");

        let present = dir.path().join("bundle.pem");
        std::fs::write(&present, "certificates").unwrap();
        let link = dir.path().join("link.pem");
        std::os::unix::fs::symlink(&present, &link).unwrap();
        let found = ca_bundle(&[&missing, &link.display().to_string()]).unwrap();
        assert_eq!(
            found,
            present.canonicalize().unwrap(),
            "resolved past the link"
        );
    }
}
