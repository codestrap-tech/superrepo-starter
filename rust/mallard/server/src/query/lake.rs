use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use anyhow::Context;
use arrow_array::RecordBatch;
use arrow_ipc::writer::StreamWriter;
use duckdb::{
    Connection,
    arrow::datatypes::{DataType, SchemaRef},
    types::Value as DuckValue,
};
use mallard_protocol::{ResultColumn, ResultRows};
use serde_json::Value;
use tokio::sync::OwnedSemaphorePermit;

use mallard_sql::policy::{DEFAULT_SCHEMA, Relation, check_schemas_from};

use super::{limits::ReadLimits, result, statement, volatile::Volatile};
use crate::{
    config::Config,
    duckdb_shared::{SnapshotId, offline_config, quote},
    telemetry::time_encoding,
};

#[derive(Clone)]
pub struct Lake {
    inner: Arc<Inner>,
}

struct Inner {
    primary: Mutex<Connection>,
    volatile: Volatile,
}

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("{}", statement::refusal_message(.0))]
    Refused(#[from] statement::Refusal),
    #[error(
        "Query exceeded the {0:?} read timeout. Filter the input to a smaller range or simplify \
            the joins before retrying."
    )]
    Timeout(std::time::Duration),
    #[error(
        "the result has more than {0} rows; add LIMIT {0}, or set truncate to true to receive \
            the rows that fit"
    )]
    TooManyRows(u32),
    #[error(
        "the result is larger than {0} bytes; select fewer or smaller columns, filter rows, \
            or set truncate to true for a partial result"
    )]
    TooLarge(usize),
    #[error("{0}")]
    Sql(String),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Output {
    #[default]
    Json,
    Arrow,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadShape {
    pub output: Output,
    pub truncate: bool,
}

impl ReadShape {
    pub fn cacheable(self) -> bool {
        self == Self::default()
    }
}

pub enum Rows {
    Json(ResultRows),
    Arrow(Vec<u8>),
}

pub struct ReadResult {
    pub snapshot_id: SnapshotId,
    pub rows: Rows,
    pub row_count: usize,
    pub bytes: usize,
    pub truncated: bool,
    pub repeatable: bool,
}

impl Lake {
    pub fn open_read_only(config: &Config) -> anyhow::Result<Self> {
        let data_path = &config.data_path;
        let data_path = format!("{}/", data_path.display());

        let duckdb_config = offline_config(config.extension_directory.as_deref())?
            .with("threads", config.duckdb_threads.to_string())?
            .with("arrow_lossless_conversion", "true")?;
        let conn = Connection::open_in_memory_with_flags(duckdb_config)?;

        conn.execute_batch("LOAD httpfs; LOAD ducklake; LOAD postgres;")
            .context(
                "Cannot load the query extensions. Check that httpfs, ducklake and postgres \
                match the installed DuckDB version",
            )?;
        let volatile = Volatile::load(&conn).context("Cannot list DuckDB's functions")?;
        conn.execute_batch(&format!(
            "ATTACH {catalog} AS lake (DATA_PATH {data}, METADATA_SCHEMA 'ducklake', READ_ONLY);
             USE lake;
             SET memory_limit = {memory};
             SET temp_directory = {temp};",
            catalog = quote(&config.catalog),
            data = quote(&data_path),
            memory = quote(&config.duckdb_memory_limit),
            temp = quote(
                &config
                    .duckdb_temp_directory
                    .as_ref()
                    .map_or(String::new(), |d| d.display().to_string())
            ),
        ))
        .context("Cannot open the lake for queries. Check MALLARD_CATALOG, the reader credentials and the \
            MALLARD_DATA_PATH mount")?;
        conn.execute_batch(&format!(
            "SET allowed_directories = [{data}];
             SET enable_external_access = false;
             SET lock_configuration = true;",
            data = quote(&data_path),
        ))
        .context(
            "Cannot apply the read-only DuckDB restrictions. Check the lake data directory and the \
            installed DuckDB version",
        )?;

        Ok(Self {
            inner: Arc::new(Inner {
                primary: Mutex::new(conn),
                volatile,
            }),
        })
    }

    pub async fn latest_snapshot(&self) -> anyhow::Result<SnapshotId> {
        let conn = self.clone_connection()?;
        tokio::task::spawn_blocking(move || current_snapshot(&conn)).await?
    }

    pub async fn read(
        &self,
        sql: &str,
        params: Vec<DuckValue>,
        limits: ReadLimits,
        slot: OwnedSemaphorePermit,
        shape: ReadShape,
        denied_schemas: &[String],
    ) -> Result<ReadResult, ReadError> {
        let sql = sql.to_owned();
        let denied = denied_schemas.to_vec();
        let inner = self.inner.clone();
        self.on_connection(limits, slot, move |conn, stop| {
            run(
                conn,
                stop,
                &sql,
                params,
                limits,
                shape,
                &denied,
                &inner.volatile,
            )
        })
        .await
    }

    pub(super) async fn on_connection<T: Send + 'static>(
        &self,
        limits: ReadLimits,
        slot: OwnedSemaphorePermit,
        work: impl FnOnce(&Connection, &Stop) -> Result<T, ReadError> + Send + 'static,
    ) -> Result<T, ReadError> {
        let conn = self.clone_connection()?;
        let stop = Stop::default();
        let _interrupt = Interrupt {
            handle: conn.interrupt_handle(),
            stop: stop.clone(),
        };
        let task = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            work(&conn, &stop)
        });
        match tokio::time::timeout(limits.timeout, task).await {
            Ok(joined) => joined.map_err(anyhow::Error::from)?,
            Err(_) => Err(ReadError::Timeout(limits.timeout)),
        }
    }

    pub(super) fn clone_connection(&self) -> anyhow::Result<Connection> {
        let primary = self
            .inner
            .primary
            .lock()
            .map_err(|_| anyhow::anyhow!("The shared query connection is unusable after a failed operation. Restart the query process."))?;
        Ok(primary.try_clone()?)
    }
}

#[derive(Clone, Default)]
pub(super) struct Stop(Arc<AtomicBool>);

impl Stop {
    fn check(&self) -> Result<(), ReadError> {
        if self.0.load(Ordering::Acquire) {
            return Err(anyhow::anyhow!("The read stopped because its caller left.").into());
        }
        Ok(())
    }
}

struct Interrupt {
    handle: Arc<duckdb::InterruptHandle>,
    stop: Stop,
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        self.stop.0.store(true, Ordering::Release);
        self.handle.interrupt();
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    conn: &Connection,
    stop: &Stop,
    sql: &str,
    params: Vec<DuckValue>,
    limits: ReadLimits,
    shape: ReadShape,
    denied_schemas: &[String],
    volatile: &Volatile,
) -> Result<ReadResult, ReadError> {
    let serialized = checked_statement(conn, sql, denied_schemas)?;
    let repeatable = !volatile.called_by(&serialized);

    let result = (|| {
        let snapshot_id = current_snapshot(conn)?;
        let read = stream(
            conn,
            stop,
            sql,
            &serialized,
            params,
            limits,
            shape,
            snapshot_id,
        )?;
        Ok(ReadResult { repeatable, ..read })
    })();
    let _ = conn.execute_batch("ROLLBACK");
    result
}

pub(super) fn checked_statement(
    conn: &Connection,
    sql: &str,
    denied_schemas: &[String],
) -> Result<String, ReadError> {
    let serialized: String = conn
        .query_row("SELECT json_serialize_sql(?)", [sql], |row| row.get(0))
        .map_err(|err| ReadError::Sql(err.to_string()))?;
    statement::check(&serialized)?;
    let tables = statement::check_schemas(&serialized, denied_schemas)?;
    conn.execute_batch("BEGIN TRANSACTION; USE lake.main")
        .map_err(anyhow::Error::from)?;
    if !tables.is_empty() {
        check_views(conn, tables, denied_schemas)?;
    }
    Ok(serialized)
}

fn check_views(
    conn: &Connection,
    mut tables: Vec<Relation>,
    denied: &[String],
) -> Result<(), ReadError> {
    let mut views = HashMap::new();
    let mut statement = conn
        .prepare(
            "SELECT s.schema_name, v.view_name, json_serialize_sql(v.sql),
                v.end_snapshot <= $1 OR s.end_snapshot <= $1
         FROM __ducklake_metadata_lake.ducklake.ducklake_view v
         JOIN __ducklake_metadata_lake.ducklake.ducklake_schema s USING (schema_id)
         WHERE v.begin_snapshot <= $1 AND s.begin_snapshot <= $1",
        )
        .map_err(anyhow::Error::from)?;
    let mut rows = statement
        .query([current_snapshot(conn)?])
        .map_err(anyhow::Error::from)?;
    while let Some(row) = rows.next().map_err(anyhow::Error::from)? {
        let text = |i: usize| row.get::<_, String>(i).map_err(anyhow::Error::from);
        let key = (text(0)?.to_lowercase(), text(1)?.to_lowercase());
        let expired = row
            .get::<_, Option<bool>>(3)
            .map_err(anyhow::Error::from)?
            .unwrap_or(false);
        views
            .entry(key)
            .or_insert_with(Vec::new)
            .push((text(2)?, expired));
    }
    let live = live_relations(conn)?;
    let mut seen = HashSet::new();
    while let Some(table) = tables.pop() {
        let historical = table.historical;
        let key = (table.schema, table.table);
        let Some(definitions) = views.get(&key) else {
            continue;
        };
        if !seen.insert((key.clone(), historical)) {
            continue;
        }
        let schema = &key.0;
        let unqualified = |name: &str| {
            let own = (schema.clone(), name.to_lowercase());
            if schema == DEFAULT_SCHEMA || (!historical && live.contains(&own)) {
                vec![own.0]
            } else {
                vec![own.0, DEFAULT_SCHEMA.to_owned()]
            }
        };
        for (sql, expired) in definitions {
            if *expired && !historical {
                continue;
            }
            statement::check(sql)?;
            for mut source in check_schemas_from(sql, denied, &unqualified)? {
                source.historical |= historical;
                tables.push(source);
            }
        }
    }
    Ok(())
}

fn live_relations(conn: &Connection) -> Result<HashSet<(String, String)>, ReadError> {
    let mut statement = conn
        .prepare(
            "SELECT schema_name, table_name FROM duckdb_tables() WHERE database_name = 'lake'
             UNION ALL
             SELECT schema_name, view_name FROM duckdb_views() WHERE database_name = 'lake'",
        )
        .map_err(anyhow::Error::from)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?.to_lowercase(),
                row.get::<_, String>(1)?.to_lowercase(),
            ))
        })
        .map_err(anyhow::Error::from)?;
    Ok(rows
        .collect::<Result<_, _>>()
        .map_err(anyhow::Error::from)?)
}

pub(super) fn current_snapshot(conn: &Connection) -> anyhow::Result<SnapshotId> {
    Ok(crate::duckdb_shared::current_snapshot(conn)?)
}

pub(super) fn sql_error(error: duckdb::Error) -> ReadError {
    match error {
        duckdb::Error::InvalidParameterCount(given, expected) => ReadError::Sql(format!(
            "SQL parameter count mismatch. The statement expects {expected} and params contains {given}. \
             Supply one entry per positional parameter in binding order."
        )),
        other => ReadError::Sql(other.to_string()),
    }
}

pub(super) fn describe(
    conn: &Connection,
    parsed: &str,
    params: &[DuckValue],
) -> duckdb::Result<Vec<String>> {
    let sql: String = conn.query_row("SELECT json_deserialize_sql(?)", [parsed], |r| r.get(0))?;
    let mut statement = conn.prepare(&format!("DESCRIBE {sql}"))?;
    statement
        .query_map(duckdb::params_from_iter(params), |row| {
            row.get(1).map(result::type_name)
        })?
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn stream(
    conn: &Connection,
    stop: &Stop,
    sql: &str,
    parsed: &str,
    params: Vec<DuckValue>,
    limits: ReadLimits,
    shape: ReadShape,
    snapshot_id: SnapshotId,
) -> Result<ReadResult, ReadError> {
    let mut statement = conn.prepare(sql).map_err(sql_error)?;
    let types = match describe(conn, parsed, &params) {
        Ok(columns) => columns,
        Err(error) => {
            let _ = statement
                .stream_arrow(duckdb::params_from_iter(&params))
                .map_err(sql_error)?;
            return Err(sql_error(error));
        }
    };
    stop.check()?;
    let batches = statement
        .stream_arrow(duckdb::params_from_iter(params))
        .map_err(sql_error)?;
    stop.check()?;
    let stage = match shape.output {
        Output::Json => "batch_json",
        Output::Arrow => "batch_arrow",
    };
    let source_schema = batches.get_schema();
    let schema = result::schema(&source_schema, &types)?;
    let columns = source_schema
        .fields()
        .iter()
        .zip(types)
        .map(|(f, ty)| ResultColumn {
            name: f.name().clone(),
            data_type: Some(ty),
        })
        .collect();
    let mut out = time_encoding(stage, || {
        Encoder::new(shape.output, &schema, columns, limits.max_bytes)
    })?;
    let max_rows = limits.max_rows as usize;
    let (mut row_count, mut truncated) = (0, false);
    for batch in batches {
        let mut batch = batch.map_err(sql_error)?;
        stop.check()?;
        if row_count + batch.num_rows() > max_rows {
            if !shape.truncate {
                return Err(ReadError::TooManyRows(limits.max_rows));
            }
            batch = batch.slice(0, max_rows - row_count);
            truncated = true;
        }
        let count = batch.num_rows();
        let written = time_encoding(stage, || {
            let batch = result::batch(batch, &schema)?;
            out.append(&batch, limits.max_bytes)
        })?;
        row_count += written;
        if written < count {
            if !shape.truncate {
                return Err(ReadError::TooLarge(limits.max_bytes));
            }
            truncated = true;
        }
        if truncated {
            break;
        }
    }
    let (rows, bytes) = time_encoding(stage, || out.finish())?;
    Ok(ReadResult {
        snapshot_id,
        rows,
        row_count,
        bytes,
        truncated,
        repeatable: false,
    })
}

enum Encoder {
    Json(ResultRows, usize),
    Arrow(Box<StreamWriter<Vec<u8>>>),
}

const ARROW_END_BYTES: usize = 8;

impl Encoder {
    fn new(
        output: Output,
        schema: &SchemaRef,
        columns: Vec<ResultColumn>,
        max_bytes: usize,
    ) -> Result<Self, ReadError> {
        let encoder = match output {
            Output::Json => {
                let result = ResultRows {
                    columns,
                    rows: Vec::new(),
                };
                let bytes = serde_json::to_vec(&result)
                    .map_err(anyhow::Error::from)?
                    .len();
                Self::Json(result, bytes)
            }
            Output::Arrow => Self::Arrow(Box::new(
                StreamWriter::try_new(Vec::new(), schema).map_err(anyhow::Error::from)?,
            )),
        };
        if encoder.bytes() > max_bytes {
            return Err(ReadError::TooLarge(max_bytes));
        }
        Ok(encoder)
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Json(_, bytes) => *bytes,
            Self::Arrow(writer) => writer.get_ref().len() + ARROW_END_BYTES,
        }
    }

    fn append(&mut self, batch: &RecordBatch, max_bytes: usize) -> anyhow::Result<usize> {
        match self {
            Self::Json(result, bytes) => {
                for i in 0..batch.num_rows() {
                    let row = result::row(batch, i)?;
                    let size =
                        serde_json::to_vec(&row)?.len() + usize::from(!result.rows.is_empty());
                    if *bytes + size > max_bytes {
                        return Ok(i);
                    }
                    *bytes += size;
                    result.rows.push(row);
                }
            }
            Self::Arrow(writer) => {
                let before = writer.get_ref().len();
                writer.write(batch)?;
                if writer.get_ref().len() + ARROW_END_BYTES > max_bytes {
                    writer.get_mut().truncate(before);
                    if batch
                        .schema()
                        .fields()
                        .iter()
                        .any(|f| has_dictionary(f.data_type()))
                    {
                        return Ok(0);
                    }
                    let (mut fits, mut too_many) = (0, batch.num_rows());
                    while too_many.saturating_sub(fits) > 1 {
                        let mid = (fits + too_many) / 2;
                        let mut trial = StreamWriter::try_new(Vec::new(), &batch.schema())?;
                        let header = trial.get_ref().len();
                        trial.write(&batch.slice(0, mid))?;
                        if before + trial.get_ref().len() - header + ARROW_END_BYTES <= max_bytes {
                            fits = mid;
                        } else {
                            too_many = mid;
                        }
                    }
                    if fits > 0 {
                        writer.write(&batch.slice(0, fits))?;
                    }
                    return Ok(fits);
                }
            }
        }
        Ok(batch.num_rows())
    }

    fn finish(self) -> Result<(Rows, usize), ReadError> {
        let bytes = self.bytes();
        Ok((
            match self {
                Self::Json(rows, _) => Rows::Json(rows),
                Self::Arrow(writer) => {
                    Rows::Arrow(writer.into_inner().map_err(anyhow::Error::from)?)
                }
            },
            bytes,
        ))
    }
}

fn has_dictionary(t: &DataType) -> bool {
    match t {
        DataType::Dictionary(..) => true,
        DataType::List(f)
        | DataType::LargeList(f)
        | DataType::ListView(f)
        | DataType::LargeListView(f)
        | DataType::FixedSizeList(f, _)
        | DataType::Map(f, _) => has_dictionary(f.data_type()),
        DataType::Struct(fields) => fields.iter().any(|f| has_dictionary(f.data_type())),
        DataType::Union(fields, _) => fields.iter().any(|(_, f)| has_dictionary(f.data_type())),
        DataType::RunEndEncoded(_, values) => has_dictionary(values.data_type()),
        _ => false,
    }
}

pub(crate) fn to_duckdb(value: &Value) -> DuckValue {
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
    use arrow_array::{cast::AsArray as _, types::Int64Type};

    use super::*;

    fn parsed(conn: &Connection, sql: &str) -> String {
        conn.query_row("SELECT json_serialize_sql(?)", [sql], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn arrow_output_stays_within_the_byte_limit() {
        let conn = Connection::open_in_memory().unwrap();
        let batch = conn
            .prepare("SELECT i FROM range(100) t(i)")
            .unwrap()
            .query_arrow([])
            .unwrap()
            .next()
            .unwrap();
        let schema = batch.schema();
        for max_bytes in 0..2_000 {
            let Ok(mut out) = Encoder::new(Output::Arrow, &schema, Vec::new(), max_bytes) else {
                continue;
            };
            while out.append(&batch, max_bytes).unwrap() == batch.num_rows() {}
            let (_, bytes) = out.finish().unwrap();
            assert!(bytes <= max_bytes, "{bytes} > {max_bytes}");
        }
    }

    #[test]
    fn a_truncated_read_keeps_the_rows_of_an_oversized_batch_that_fit() {
        let conn = Connection::open_in_memory().unwrap();
        let sql = "SELECT i, repeat('x', 1000) AS pad FROM range(100) t(i)";
        let limits = ReadLimits {
            timeout: std::time::Duration::from_secs(5),
            max_rows: 1_000,
            max_bytes: 50_000,
        };
        for output in [Output::Json, Output::Arrow] {
            let shape = ReadShape {
                output,
                truncate: true,
            };
            let read = stream(
                &conn,
                &Stop::default(),
                sql,
                &parsed(&conn, sql),
                vec![],
                limits,
                shape,
                1,
            )
            .unwrap();
            assert!(read.truncated);
            assert!(
                (40..50).contains(&read.row_count),
                "{output:?}: {} rows",
                read.row_count
            );
            assert!(read.bytes <= limits.max_bytes, "{output:?}: {}", read.bytes);
            let ids: Vec<i64> = match read.rows {
                Rows::Json(rows) => rows
                    .rows
                    .iter()
                    .map(|r| {
                        serde_json::from_str::<String>(r[0].get())
                            .unwrap()
                            .parse()
                            .unwrap()
                    })
                    .collect(),
                Rows::Arrow(ipc) => arrow_ipc::reader::StreamReader::try_new(&ipc[..], None)
                    .unwrap()
                    .flat_map(|b| {
                        let b = b.unwrap();
                        let ids = b.column(0).as_primitive::<Int64Type>().clone();
                        ids.values().to_vec()
                    })
                    .collect(),
            };
            let leading: Vec<i64> = (0..read.row_count as i64).collect();
            assert_eq!(ids, leading, "{output:?}");
        }
    }

    #[test]
    fn a_truncated_read_with_an_enum_stays_readable() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TYPE mood AS ENUM ('calm', 'busy')")
            .unwrap();
        let sql = "SELECT i, 'busy'::mood AS m, repeat('x', 1000) AS pad FROM range(100) t(i)";
        let limits = ReadLimits {
            timeout: std::time::Duration::from_secs(5),
            max_rows: 1_000,
            max_bytes: 50_000,
        };
        let shape = ReadShape {
            output: Output::Arrow,
            truncate: true,
        };
        let read = stream(
            &conn,
            &Stop::default(),
            sql,
            &parsed(&conn, sql),
            vec![],
            limits,
            shape,
            1,
        )
        .unwrap();
        assert!(read.truncated);
        let Rows::Arrow(ipc) = read.rows else {
            unreachable!()
        };
        let rows: usize = arrow_ipc::reader::StreamReader::try_new(&ipc[..], None)
            .unwrap()
            .map(|b| b.unwrap().num_rows())
            .sum();
        assert_eq!(rows, read.row_count);
    }
}
