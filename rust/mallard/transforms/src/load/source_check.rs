use anyhow::{Context, bail};
use futures::TryStreamExt;
use object_store::{ObjectStoreExt, path::Path};

use mallard_protocol::transforms::{Source as BucketInput, SourceKind};

use super::{
    Sources,
    r2_source::{first_load_prefix, matches},
};

const MAX_LISTED: usize = 1000;

impl Sources {
    pub fn resolve(&self, input: &BucketInput) -> anyhow::Result<&super::Source> {
        let connection = &input.connection;
        let account_id = input.account_id.as_deref();
        if connection.is_empty()
            || !connection
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            bail!(
                "Connection {connection:?} is not a valid connection name. Use letters, digits, - and _."
            );
        }
        let group = connection.to_ascii_uppercase().replace('-', "_");
        let entry = self
            .by_bucket
            .values()
            .find(|b| b.connection == group)
            .with_context(|| {
                format!(
                    "No loader source is configured for connection {connection}. Set \
                    MALLARD_R2_{group}_BUCKET or MALLARD_LOCAL_{group}_BUCKET on the loader."
                )
            })?;
        if self
            .by_bucket
            .get(&input.bucket)
            .is_none_or(|b| b.connection != group)
        {
            bail!(
                "Connection {connection} is not configured for bucket {}. Check the transform \
                source bucket and the connection's MALLARD_*_{group}_BUCKET.",
                input.bucket
            );
        }
        match (&entry.r2, account_id) {
            (Some(key), Some(expected)) if key.account_id != expected => bail!(
                "Connection {connection} is configured for a different Cloudflare account than \
                the one expected for bucket {}. Check MALLARD_R2_{group}_ACCOUNT_ID.",
                input.bucket
            ),
            (Some(_), Some(_)) if input.kind == SourceKind::R2 => {}
            (None, None) if input.kind == SourceKind::Local => {}
            (Some(_), Some(_)) | (None, None) => bail!("Storage kind mismatch for {connection}"),
            (Some(_), None) => bail!(
                "Connection {connection} is an R2 source. Pass its expected Cloudflare account ID."
            ),
            (None, Some(_)) => bail!(
                "Connection {connection} is a local source, but a Cloudflare account was expected."
            ),
        }
        if input.prefixes.is_empty() {
            bail!(
                "The source for bucket {} has no prefixes to verify.",
                input.bucket
            );
        }
        Ok(&entry.source)
    }
    pub async fn validate_source(&self, input: &BucketInput) -> anyhow::Result<usize> {
        let source = self.resolve(input)?;
        for prefix in &input.prefixes {
            probe(source, input, prefix).await?;
        }
        Ok(input.prefixes.len())
    }
}

async fn probe(entry: &super::Source, input: &BucketInput, prefix: &str) -> anyhow::Result<()> {
    let bucket = &input.bucket;
    let store = &entry.store;
    let mut listed = store.list(Some(&Path::from(first_load_prefix(prefix))));
    let mut seen = 0;
    let found = loop {
        let Some(meta) = listed
            .try_next()
            .await
            .map_err(|err| failure("list", bucket, prefix, &err))?
        else {
            bail!(
                "No non-empty object in {bucket} matches prefix {prefix}. The source cannot be \
                verified until it has data there."
            );
        };
        if meta.size > 0 && matches(prefix, meta.location.as_ref()) {
            break meta;
        }
        seen += 1;
        if seen >= MAX_LISTED {
            bail!(
                "No object matching prefix {prefix} in {bucket} among the first {MAX_LISTED} \
                listed. The check is inconclusive; narrow the prefix."
            );
        }
    };
    drop(listed);
    let read = store
        .get_range(&found.location, 0..1)
        .await
        .map_err(|err| failure("read", bucket, prefix, &err))?;
    if read.len() != 1 {
        bail!("Reading an object under prefix {prefix} in {bucket} returned no data.");
    }
    Ok(())
}

fn failure(action: &str, bucket: &str, prefix: &str, err: &object_store::Error) -> anyhow::Error {
    let reason = match err {
        object_store::Error::NotFound { .. } => "it was not found",
        object_store::Error::PermissionDenied { .. }
        | object_store::Error::Unauthenticated { .. } => {
            "access was denied. Check the connection's credentials and permissions"
        }
        _ => "the storage request failed. Check the connection and that the bucket is reachable",
    };
    anyhow::anyhow!("Cannot {action} prefix {prefix} in {bucket}: {reason}.")
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Arc};

    use object_store::memory::InMemory;

    use super::*;
    use crate::load::{Bucket, R2Key, Source};

    const SECRET: &str = "fake-secret-value";

    fn input(bucket: &str, prefixes: &[&str]) -> BucketInput {
        BucketInput {
            kind: mallard_protocol::transforms::SourceKind::Local,
            connection: "input".into(),
            account_id: None,
            bucket: bucket.into(),
            prefixes: prefixes.iter().map(|p| p.to_string()).collect(),
            lookback_days: 1,
            batch_files: 10,
        }
    }

    fn r2(bucket: &str, prefixes: &[&str], connection: &str, account: Option<&str>) -> BucketInput {
        BucketInput {
            kind: SourceKind::R2,
            connection: connection.into(),
            account_id: account.map(str::to_owned),
            ..input(bucket, prefixes)
        }
    }

    fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn r2_vars(name: &str, bucket: &str, account: &str) -> Vec<(String, String)> {
        [
            ("BUCKET", bucket),
            ("ACCOUNT_ID", account),
            ("ACCESS_KEY_ID", "fake-key-id"),
            ("SECRET_ACCESS_KEY", SECRET),
        ]
        .iter()
        .map(|(field, value)| (format!("MALLARD_R2_{name}_{field}"), value.to_string()))
        .collect()
    }

    fn local(dir: &std::path::Path) -> Sources {
        Sources::from_vars(&vars(&[
            ("MALLARD_LOCAL_INPUT_BUCKET", "example-input"),
            ("MALLARD_LOCAL_INPUT_PATH", dir.to_str().unwrap()),
        ]))
        .unwrap()
    }

    fn write(dir: &std::path::Path, key: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    async fn r2_in_memory(keys: &[&str]) -> Sources {
        let store = InMemory::new();
        for key in keys {
            store.put(&Path::from(*key), "{}\n".into()).await.unwrap();
        }
        let mut sources = Sources {
            by_bucket: HashMap::new(),
        };
        sources
            .add(
                "example-data".into(),
                Bucket {
                    connection: "EXAMPLE_DATA".into(),
                    source: Source {
                        store: Arc::new(store),
                        uri_prefix: "r2://example-data/".into(),
                    },
                    r2: Some(R2Key {
                        account_id: "fake-account-a".into(),
                        access_key_id: "fake-key-id".into(),
                        secret_access_key: SECRET.into(),
                    }),
                },
            )
            .unwrap();
        sources
    }

    #[test]
    fn duplicate_r2_buckets_across_accounts_are_rejected() {
        let mut pairs = r2_vars("FIRST", "example-data", "fake-account-a");
        pairs.extend(r2_vars("SECOND", "example-data", "fake-account-b"));
        let err = Sources::from_vars(&pairs.into_iter().collect())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("configured more than once"), "{err}");
        assert!(
            !err.contains(SECRET) && !err.contains("fake-account"),
            "{err}"
        );
    }

    #[test]
    fn a_connection_cannot_be_both_r2_and_local() {
        let dir = tempfile::tempdir().unwrap();
        let mut pairs = r2_vars("INPUT", "example-data", "fake-account-a");
        pairs.push(("MALLARD_LOCAL_INPUT_BUCKET".into(), "example-input".into()));
        pairs.push((
            "MALLARD_LOCAL_INPUT_PATH".into(),
            dir.path().display().to_string(),
        ));
        let err = Sources::from_vars(&pairs.into_iter().collect())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("both an R2 and a local source"), "{err}");

        let mut pairs = r2_vars("DATA", "example-input", "fake-account-a");
        pairs.push(("MALLARD_LOCAL_INPUT_BUCKET".into(), "example-input".into()));
        pairs.push((
            "MALLARD_LOCAL_INPUT_PATH".into(),
            dir.path().display().to_string(),
        ));
        let err = Sources::from_vars(&pairs.into_iter().collect())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("configured more than once"), "{err}");
    }

    #[tokio::test]
    async fn verifies_each_local_prefix_by_reading_a_matching_object() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "traces/2026/11/30/a.jsonl", "{}\n");
        write(dir.path(), "fixed/b.jsonl", "{}\n");
        let sources = local(dir.path());
        let verified = sources
            .validate_source(&input(
                "example-input",
                &["traces/{yyyy}/{mm}/{dd}/", "fixed/"],
            ))
            .await
            .unwrap();
        assert_eq!(verified, 2);
    }

    #[tokio::test]
    async fn an_empty_or_unmatched_prefix_is_not_verified() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "raw/v1/manifest.json", "{}\n");
        write(dir.path(), "raw/v1/dt=2026-11-30/empty.ndjson", "");
        let sources = local(dir.path());
        for prefix in ["raw/v1/dt={yyyy}-{mm}-{dd}/", "missing/"] {
            let err = sources
                .validate_source(&input("example-input", &[prefix]))
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("No non-empty object"), "{err}");
        }
    }

    #[tokio::test]
    async fn a_failed_read_is_reported_without_the_local_path() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "fixed/a.jsonl", "{}\n");
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o000))
            .unwrap();
        let err = local(dir.path())
            .validate_source(&input("example-input", &["fixed/"]))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("Cannot read prefix fixed/"), "{err}");
        assert!(!err.contains(dir.path().to_str().unwrap()), "{err}");
    }

    #[tokio::test]
    async fn a_listing_without_a_match_is_inconclusive() {
        let keys: Vec<String> = (0..=MAX_LISTED).map(|i| format!("raw/{i:05}")).collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let sources = r2_in_memory(&keys).await;
        let err = sources
            .validate_source(&r2(
                "example-data",
                &["raw/dt={yyyy}/"],
                "example-data",
                Some("fake-account-a"),
            ))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("inconclusive"), "{err}");
    }

    #[tokio::test]
    async fn r2_must_match_the_expected_account_before_any_read() {
        let sources = r2_in_memory(&["traces/2026/11/30/a.jsonl"]).await;
        let mut source = r2(
            "example-data",
            &["traces/{yyyy}/{mm}/{dd}/"],
            "example-data",
            Some("fake-account-a"),
        );
        assert_eq!(sources.validate_source(&source).await.unwrap(), 1);
        for (connection, account, expected) in [
            (
                "example-data",
                Some("fake-account-b"),
                "different Cloudflare account",
            ),
            (
                "example-data",
                None,
                "Pass its expected Cloudflare account ID",
            ),
            ("other-data", Some("fake-account-a"), "No loader source"),
            (
                "example.data",
                Some("fake-account-a"),
                "not a valid connection",
            ),
        ] {
            source.connection = connection.to_owned();
            source.account_id = account.map(str::to_owned);
            let err = sources.resolve(&source).err().unwrap().to_string();
            assert!(err.contains(expected), "{err}");
            assert!(
                !err.contains(SECRET)
                    && !err.contains("fake-key-id")
                    && !err.contains("fake-account-a"),
                "{err}"
            );
        }
        let err = sources
            .validate_source(&r2(
                "example-other",
                &["traces/"],
                "example-data",
                Some("fake-account-a"),
            ))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("not configured for bucket example-other"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_local_connection_rejects_an_expected_account() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "fixed/a.jsonl", "{}\n");
        let err = local(dir.path())
            .validate_source(&r2(
                "example-input",
                &["fixed/"],
                "input",
                Some("fake-account-a"),
            ))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("is a local source"), "{err}");
    }
}
