use anyhow::anyhow;
use duckdb::Connection;
use tokio::runtime::Handle;

use super::r2_source::{self, Source, SourceFile};

pub enum Failure {
    Source(String),
    Changed,
    Fatal(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(err: anyhow::Error) -> Self {
        Failure::Fatal(err)
    }
}

pub fn classify(err: duckdb::Error) -> Failure {
    let message = err.to_string();
    if let Some(rest) = message.strip_prefix("Invalid Input Error: source:") {
        let reason: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if !reason.is_empty() {
            return Failure::Source(reason);
        }
    }
    if message.contains("Malformed JSON") {
        return Failure::Source("invalid_json_export".into());
    }
    if message.contains("maximum_object_size") {
        return Failure::Source("json_object_too_large".into());
    }
    Failure::Fatal(anyhow!(message))
}

pub fn fill(conn: &Connection, files: &[SourceFile]) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE OR REPLACE TEMP TABLE batch_files (
           source_uri VARCHAR, etag VARCHAR, source_bytes BIGINT, object_modified_at TIMESTAMPTZ)",
    )?;
    let mut insert =
        conn.prepare("INSERT INTO temp.main.batch_files VALUES (?, ?, ?, make_timestamptz(?))")?;
    for file in files {
        insert.execute(duckdb::params![
            file.uri,
            file.etag,
            file.bytes as i64,
            (file.modified_at.unix_timestamp_nanos() / 1000) as i64
        ])?;
    }
    conn.execute_batch(
        "SET VARIABLE batch_paths =
           (SELECT list(source_uri ORDER BY source_uri) FROM temp.main.batch_files)",
    )?;
    Ok(())
}

pub fn changed(source: &Source, files: &[SourceFile]) -> anyhow::Result<bool> {
    let current = Handle::current().block_on(r2_source::current(source, files))?;
    Ok(files
        .iter()
        .zip(current)
        .any(|(file, now)| now.is_none_or(|now| now.etag != file.etag)))
}

pub fn refresh(source: &Source, files: Vec<SourceFile>) -> anyhow::Result<Vec<SourceFile>> {
    Handle::current().block_on(r2_source::refresh(source, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(message: &str) -> Option<String> {
        let err = duckdb::Error::DuckDBFailure(
            duckdb::ffi::Error {
                code: duckdb::ErrorCode::Unknown,
                extended_code: 1,
            },
            Some(message.to_owned()),
        );
        match classify(err) {
            Failure::Source(reason) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn classifies_source_errors() {
        assert_eq!(
            reason("Invalid Input Error: source:missing_id").as_deref(),
            Some("missing_id")
        );
        assert_eq!(
            reason("Invalid Input Error: Malformed JSON in file \"x\", at byte 21").as_deref(),
            Some("invalid_json_export")
        );
        assert_eq!(
            reason("Invalid Input Error: \"maximum_object_size\" of 16 bytes exceeded").as_deref(),
            Some("json_object_too_large")
        );
        assert_eq!(
            reason("Catalog Error: Table with name x does not exist"),
            None
        );
        assert_eq!(
            reason("Conversion Error: Could not convert string 'datasource:abc' to INT32"),
            None
        );
    }
}
