use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, Result, anyhow, ensure};
use duckdb::{AccessMode, Config, Connection, params_from_iter, types::Value as DuckValue};
use mallard_protocol::SqlRequest;
use mallard_sql::policy::{self, Refusal};
use serde_json::Value;

use crate::{ARROW_LIMIT, ReadMeta, Refused, Reply};

#[derive(Clone)]
pub struct DuckDbFile {
    path: PathBuf,
    opened: Arc<Mutex<Option<Opened>>>,
}

struct Opened {
    conn: Connection,
    database: String,
}

impl DuckDbFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            opened: Arc::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn with<T>(&self, f: impl FnOnce(&Opened) -> Result<T>) -> Result<T> {
        let mut opened = self.opened.lock().unwrap_or_else(|e| e.into_inner());
        if opened.is_none() {
            *opened = Some(open(&self.path)?);
        }
        f(opened.as_ref().expect("opened above"))
    }

    pub fn database(&self) -> Result<String> {
        self.with(|opened| Ok(opened.database.clone()))
    }

    pub async fn check(&self) -> Result<()> {
        let file = self.clone();
        tokio::task::spawn_blocking(move || {
            file.with(|opened| Ok(opened.conn.execute_batch("SELECT 1")?))
        })
        .await?
    }

    pub async fn query(&self, request: SqlRequest) -> Result<Reply> {
        let file = self.clone();
        tokio::task::spawn_blocking(move || file.with(|opened| read(&opened.conn, &request)))
            .await?
    }
}

fn open(path: &Path) -> Result<Opened> {
    let name = path.display();
    ensure!(
        path.is_file(),
        "Couldn’t find the DuckDB file {name}. Check that it still exists, or remove it from the sources."
    );
    let conn = Config::default()
        .access_mode(AccessMode::ReadOnly)
        .and_then(|config| Connection::open_with_flags(path, config))
        .map_err(|e| anyhow!("Couldn’t open {name} as a DuckDB file. {e}"))?;
    let database = conn
        .query_row("SELECT current_database()", [], |row| row.get(0))
        .context("Couldn’t read the database name")?;
    conn.execute_batch(
        "SET TimeZone = 'UTC'; SET enable_external_access = false; \
         SET autoinstall_known_extensions = false; SET lock_configuration = true;",
    )
    .context("Couldn’t apply the read-only DuckDB restrictions")?;
    Ok(Opened { conn, database })
}

fn read(conn: &Connection, request: &SqlRequest) -> Result<Reply> {
    let serialized: String = conn
        .query_row("SELECT json_serialize_sql(?)", [&request.sql], |row| {
            row.get(0)
        })
        .map_err(refused)?;
    policy::check(&serialized).map_err(|refusal| {
        let position = match &refusal {
            Refusal::Syntax { position, .. } => *position,
            _ => None,
        };
        Refused {
            status: 400,
            message: refusal.to_string(),
            position,
        }
    })?;
    let mut statement = conn.prepare(&request.sql).map_err(refused)?;
    let params = request.params.iter().map(to_duckdb);
    let arrow = statement
        .query_arrow(params_from_iter(params))
        .map_err(refused)?;
    let schema = arrow.get_schema();
    let max_rows = request.max_rows.map_or(usize::MAX, |n| n as usize);
    let (mut batches, mut rows, mut bytes, mut truncated) = (Vec::new(), 0, 0, false);
    for batch in arrow {
        let room = max_rows - rows;
        if batch.num_rows() > room {
            ensure!(
                request.truncate,
                Refused {
                    status: 400,
                    message: format!("The result has more than {max_rows} rows. Add a LIMIT."),
                    position: None,
                }
            );
            truncated = true;
            batches.push(batch.slice(0, room));
            break;
        }
        bytes += batch.get_array_memory_size();
        ensure!(
            bytes <= ARROW_LIMIT,
            "The result is larger than {} MiB. Add a LIMIT or select fewer columns.",
            ARROW_LIMIT >> 20
        );
        rows += batch.num_rows();
        batches.push(batch);
    }
    Ok(Reply {
        meta: ReadMeta {
            truncated,
            ..ReadMeta::default()
        },
        schema,
        batches,
    })
}

fn refused(error: duckdb::Error) -> anyhow::Error {
    Refused {
        status: 400,
        message: error.to_string(),
        position: None,
    }
    .into()
}

fn to_duckdb(value: &Value) -> DuckValue {
    match value {
        Value::Null => DuckValue::Null,
        Value::Bool(b) => DuckValue::Boolean(*b),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => DuckValue::BigInt(i),
            (None, Some(f)) => DuckValue::Double(f),
            (None, None) => DuckValue::Text(n.to_string()),
        },
        Value::String(s) => DuckValue::Text(s.clone()),
        other => DuckValue::Text(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(sql: &str) -> SqlRequest {
        SqlRequest {
            sql: sql.into(),
            max_rows: Some(3),
            truncate: true,
            ..SqlRequest::default()
        }
    }

    #[tokio::test]
    async fn a_file_is_read_only_and_cannot_reach_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop.duckdb");
        let written = dir.path().join("written.csv");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE orders AS SELECT range AS id FROM range(10)")
            .unwrap();
        let file = DuckDbFile::new(&path);
        assert_eq!(file.database().unwrap(), "shop");

        let reply = file.query(request("SELECT id FROM orders")).await.unwrap();
        let rows: usize = reply.batches.iter().map(|b| b.num_rows()).sum();
        assert_eq!((rows, reply.meta.truncated), (3, true));

        for sql in [
            "DELETE FROM orders",
            "CREATE TABLE more (x INTEGER)",
            &format!("COPY orders TO '{}'", written.display()),
            &format!(
                "SELECT * FROM read_csv('{}')",
                path.with_extension("csv").display()
            ),
        ] {
            let error = file.query(request(sql)).await.err().expect(sql);
            assert_eq!(
                error.downcast_ref::<Refused>().unwrap().status,
                400,
                "{sql}"
            );
        }
        assert!(!written.exists());
        let count = file
            .query(request("SELECT count(*) AS n FROM orders"))
            .await
            .unwrap();
        assert_eq!(count.batches[0].num_rows(), 1);
    }
}
