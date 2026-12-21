use std::{collections::HashMap, sync::Arc};

use futures::TryStreamExt;
use object_store::{ObjectMeta, ObjectStore, ObjectStoreExt, path::Path};
use time::{Date, Duration, OffsetDateTime};

use mallard_protocol::transforms::Source as BucketInput;

pub struct Source {
    pub store: Arc<dyn ObjectStore>,
    pub uri_prefix: String,
}

#[derive(Debug, thiserror::Error)]
#[error(
    "list prefix {prefix} in {bucket}: {cause:#}\nCheck the source bucket and the loader’s list permission."
)]
pub struct ListingError {
    prefix: String,
    bucket: String,
    cause: anyhow::Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    pub uri: String,
    pub key: String,
    pub etag: String,
    pub bytes: u64,
    pub modified_at: OffsetDateTime,
}

pub async fn new_files(
    source: &Source,
    input: &BucketInput,
    loaded: &HashMap<String, String>,
    today: Date,
    last_success: Option<Date>,
) -> anyhow::Result<Vec<SourceFile>> {
    let mut files = Vec::new();
    for prefix in prefixes(input, today, last_success) {
        let listed: Vec<_> = source
            .store
            .list(Some(&Path::from(prefix.as_str())))
            .try_collect()
            .await
            .map_err(|err| ListingError {
                prefix,
                bucket: input.bucket.clone(),
                cause: err.into(),
            })?;
        for meta in listed {
            let key = meta.location.to_string();
            if !matches_any(&input.prefixes, &key) {
                continue;
            }
            let file = source_file(source, meta)?;
            if loaded.get(&file.uri) == Some(&file.etag) {
                continue;
            }
            files.push(file);
        }
    }
    files.sort_by(|a, b| a.uri.cmp(&b.uri));
    files.dedup_by(|a, b| a.uri == b.uri);
    Ok(files)
}

pub async fn current(
    source: &Source,
    files: &[SourceFile],
) -> anyhow::Result<Vec<Option<SourceFile>>> {
    let mut current = Vec::with_capacity(files.len());
    for file in files {
        match source.store.head(&Path::from(file.key.as_str())).await {
            Ok(meta) => current.push(Some(source_file(source, meta)?)),
            Err(object_store::Error::NotFound { .. }) => current.push(None),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(current)
}

pub async fn refresh(source: &Source, files: Vec<SourceFile>) -> anyhow::Result<Vec<SourceFile>> {
    Ok(current(source, &files)
        .await?
        .into_iter()
        .flatten()
        .collect())
}

fn source_file(source: &Source, meta: ObjectMeta) -> anyhow::Result<SourceFile> {
    let key = meta.location.to_string();
    Ok(SourceFile {
        uri: format!("{}{key}", source.uri_prefix),
        key,
        etag: etag(meta.e_tag.as_deref()),
        bytes: meta.size,
        modified_at: OffsetDateTime::from_unix_timestamp_nanos(
            i128::from(meta.last_modified.timestamp_micros()) * 1000,
        )?,
    })
}

fn etag(raw: Option<&str>) -> String {
    raw.unwrap_or_default().trim_matches('"').to_owned()
}

fn matches_any(prefixes: &[String], key: &str) -> bool {
    prefixes.iter().any(|prefix| matches(prefix, key))
}

pub(super) fn matches(prefix: &str, key: &str) -> bool {
    let (mut prefix, mut key) = (prefix, key);
    loop {
        let Some(start) = prefix.find('{') else {
            return key.starts_with(prefix);
        };
        let Some(rest) = key.strip_prefix(&prefix[..start]) else {
            return false;
        };
        let Some(end) = prefix[start..].find('}') else {
            return false;
        };
        let width = match &prefix[start + 1..start + end] {
            "yyyy" => 4,
            "mm" | "dd" => 2,
            _ => return false,
        };
        if rest.len() < width || !rest[..width].bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        key = &rest[width..];
        prefix = &prefix[start + end + 1..];
    }
}

pub(super) fn first_load_prefix(prefix: &str) -> &str {
    let Some(placeholder) = prefix.find('{') else {
        return prefix;
    };
    let folder = prefix[..placeholder]
        .rfind('/')
        .map_or(0, |slash| slash + 1);
    &prefix[..folder]
}

fn prefixes(input: &BucketInput, today: Date, last_success: Option<Date>) -> Vec<String> {
    let mut out = Vec::new();
    for prefix in &input.prefixes {
        let Some(last_success) = last_success.filter(|_| prefix.contains('{')) else {
            out.push(first_load_prefix(prefix).to_owned());
            continue;
        };
        let days = (today - last_success)
            .whole_days()
            .max(i64::from(input.lookback_days));
        for back in 0..=days {
            let day = today - Duration::days(back);
            out.push(
                prefix
                    .replace("{yyyy}", &format!("{:04}", day.year()))
                    .replace("{mm}", &format!("{:02}", u8::from(day.month())))
                    .replace("{dd}", &format!("{:02}", day.day())),
            );
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use time::macros::date;

    use super::*;

    fn bucket_input(prefixes: &[&str], lookback_days: u32) -> BucketInput {
        BucketInput {
            kind: mallard_protocol::transforms::SourceKind::Local,
            connection: "sample".into(),
            account_id: None,
            bucket: "b".into(),
            prefixes: prefixes.iter().map(|p| p.to_string()).collect(),
            lookback_days,
            batch_files: 1,
        }
    }

    #[tokio::test]
    async fn refresh_takes_the_rewritten_file_whole() {
        let source = Source {
            store: Arc::new(object_store::memory::InMemory::new()),
            uri_prefix: "r2://b/".into(),
        };
        let key = Path::from("files/a.jsonl");
        let input = bucket_input(&["files/"], 0);
        source.store.put(&key, "one\n".into()).await.unwrap();
        let listed = new_files(
            &source,
            &input,
            &HashMap::new(),
            date!(2026 - 11 - 30),
            None,
        )
        .await
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        source
            .store
            .put(&key, "rewritten, longer\n".into())
            .await
            .unwrap();
        let now = source.store.head(&key).await.unwrap();

        let refreshed = refresh(&source, listed.clone()).await.unwrap();
        assert_eq!(refreshed.len(), 1);
        assert_ne!(refreshed[0].etag, listed[0].etag);
        assert_eq!(refreshed[0].etag, etag(now.e_tag.as_deref()));
        assert_eq!(refreshed[0].bytes, now.size);
        assert_eq!(
            refreshed[0].modified_at.unix_timestamp_nanos(),
            i128::from(now.last_modified.timestamp_micros()) * 1000
        );

        source.store.delete(&key).await.unwrap();
        assert!(refresh(&source, listed).await.unwrap().is_empty());
    }

    #[test]
    fn lists_today_and_the_lookback_days() {
        let input = bucket_input(
            &[
                "invoice-exports/{yyyy}/{mm}/{dd}/",
                "raw/v1/dt={yyyy}-{mm}-{dd}/",
            ],
            1,
        );
        assert_eq!(
            prefixes(&input, date!(2026 - 12 - 01), Some(date!(2026 - 12 - 01))),
            [
                "invoice-exports/2026/11/30/",
                "invoice-exports/2026/12/01/",
                "raw/v1/dt=2026-11-30/",
                "raw/v1/dt=2026-12-01/",
            ]
        );
    }

    #[tokio::test]
    async fn lists_back_to_the_last_successful_job() {
        let source = Source {
            store: Arc::new(object_store::memory::InMemory::new()),
            uri_prefix: "r2://b/".into(),
        };
        let input = bucket_input(&["traces/{yyyy}/{mm}/{dd}/"], 1);
        for day in ["2026/11/26", "2026/11/27", "2026/11/28", "2026/11/30"] {
            let key = Path::from(format!("traces/{day}/a.jsonl"));
            source.store.put(&key, "{}\n".into()).await.unwrap();
        }
        let loaded = HashMap::from([("r2://b/traces/2026/11/26/a.jsonl".to_owned(), "x".into())]);
        let listed = new_files(
            &source,
            &input,
            &loaded,
            date!(2026 - 11 - 30),
            Some(date!(2026 - 11 - 27)),
        )
        .await
        .unwrap();
        let keys: Vec<_> = listed.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "traces/2026/11/27/a.jsonl",
                "traces/2026/11/28/a.jsonl",
                "traces/2026/11/30/a.jsonl",
            ]
        );
    }

    #[test]
    fn a_first_load_lists_from_the_folder_above_the_days() {
        let input = bucket_input(
            &[
                "invoice-exports/{yyyy}/{mm}/{dd}/",
                "raw/v1/dt={yyyy}-{mm}-{dd}/",
                "fixed/",
            ],
            1,
        );
        assert_eq!(
            prefixes(&input, date!(2026 - 12 - 01), None),
            ["fixed/", "invoice-exports/", "raw/v1/"]
        );
    }

    #[test]
    fn etags_are_stored_without_quotes() {
        assert_eq!(
            etag(Some("\"d7ce3a46c3467f79e15646115399c241\"")),
            "d7ce3a46c3467f79e15646115399c241"
        );
        assert_eq!(
            etag(Some("d7ce3a46c3467f79e15646115399c241")),
            "d7ce3a46c3467f79e15646115399c241"
        );
        assert_eq!(etag(None), "");
    }

    #[test]
    fn keys_must_match_the_dated_pattern() {
        let prefixes = ["raw/v1/dt={yyyy}-{mm}-{dd}/".to_owned()];
        assert!(matches_any(&prefixes, "raw/v1/dt=2026-11-24/part-0.ndjson"));
        assert!(!matches_any(&prefixes, "raw/v1/manifest.json"));
        assert!(!matches_any(&prefixes, "raw/v1/dt=latest/part-0.ndjson"));
        assert!(!matches_any(&prefixes, "raw/v1/dt=2026-1-24/part-0.ndjson"));
    }
}
