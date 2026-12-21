use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::Context as _;
use duckdb::{
    Connection,
    arrow::{
        array::{Array as _, AsArray as _},
        datatypes::{Int64Type, Schema, SchemaRef},
        record_batch::RecordBatch,
    },
};

use crate::workbench::load::{self, ident};

#[derive(Clone, Default)]
pub struct Local(Arc<Mutex<State>>);

#[derive(Default)]
enum State {
    #[default]
    Unopened,
    Open(Connection),
    Closed,
}

impl Local {
    pub fn with<T>(&self, f: impl FnOnce(&Connection) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let State::Unopened = *guard {
            let conn = Connection::open_in_memory()?;
            conn.execute_batch("SET TimeZone = 'UTC'")?;
            *guard = State::Open(conn);
        }
        match &*guard {
            State::Open(conn) => f(conn),
            _ => anyhow::bail!("the app is closing"),
        }
    }

    pub fn close(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = State::Closed;
    }
}

#[derive(Clone)]
pub struct Stored(Arc<Table>);

struct Table {
    local: Local,
    name: String,
}

impl Drop for Table {
    fn drop(&mut self) {
        let (local, sql) = (
            self.local.clone(),
            format!("DROP TABLE IF EXISTS {}", ident(&self.name)),
        );
        std::thread::spawn(move || _ = local.with(|conn| Ok(conn.execute_batch(&sql)?)));
    }
}

impl Stored {
    pub fn load(
        local: Local,
        name: String,
        schema: &duckdb::arrow::datatypes::Schema,
        batches: &[duckdb::arrow::record_batch::RecordBatch],
    ) -> anyhow::Result<Self> {
        local.with(|conn| load::load(conn, &name, schema, batches))?;
        Ok(Self(Arc::new(Table { local, name })))
    }

    pub fn order(&self, col: usize, ascending: bool) -> anyhow::Result<Vec<u32>> {
        self.0.local.with(|conn| {
            let sql = format!(
                "SELECT rowid FROM {} ORDER BY {} {} NULLS LAST, rowid",
                ident(&self.0.name),
                load::column(col),
                if ascending { "ASC" } else { "DESC" }
            );
            let mut order = vec![];
            for batch in conn.prepare(&sql)?.query_arrow([])? {
                let rows = batch
                    .column(0)
                    .as_primitive_opt::<Int64Type>()
                    .context("row numbers")?;
                order.extend(rows.values().iter().map(|&r| r as u32));
                debug_assert_eq!(rows.null_count(), 0);
            }
            Ok(order)
        })
    }

    pub fn summarize(&self, schema: &Schema) -> anyhow::Result<(SchemaRef, Vec<RecordBatch>)> {
        self.0.local.with(|conn| {
            let columns: Vec<String> = schema
                .fields()
                .iter()
                .enumerate()
                .map(|(i, field)| {
                    format!(
                        "({i}, {}, {}, {})",
                        text(&load::column(i)),
                        text(field.name()),
                        text(&load::display_type(field))
                    )
                })
                .collect();
            let sql = format!(
                "SELECT cols.name AS column_name, cols.sql_type AS column_type, \
                        stats.* EXCLUDE (column_name, column_type) \
                 FROM (SUMMARIZE {}) AS stats \
                 JOIN (VALUES {}) AS cols(pos, stored, name, sql_type) ON stats.column_name = cols.stored \
                 ORDER BY cols.pos",
                ident(&self.0.name),
                columns.join(", ")
            );
            let mut statement = conn.prepare(&sql)?;
            let arrow = statement.query_arrow([])?;
            let schema = arrow.get_schema();
            Ok((schema, arrow.collect()))
        })
    }

    pub fn export(
        &self,
        schema: &Schema,
        sorted: Option<(usize, bool)>,
        path: &Path,
        format: Export,
    ) -> anyhow::Result<()> {
        let path = path.to_str().context("the file name isn't valid UTF-8")?;
        let order = match sorted {
            Some((col, ascending)) => format!(
                " ORDER BY t.{} {} NULLS LAST, t.rowid",
                load::column(col),
                if ascending { "ASC" } else { "DESC" }
            ),
            None => " ORDER BY t.rowid".into(),
        };
        let options = match format {
            Export::Csv => "FORMAT csv, HEADER true",
            Export::Parquet => "FORMAT parquet",
        };
        let sql = format!(
            "COPY ({}{order}) TO '{}' ({options})",
            self.named(schema),
            path.replace('\'', "''")
        );
        self.0.local.with(|conn| Ok(conn.execute_batch(&sql)?))
    }

    fn named(&self, schema: &Schema) -> String {
        let columns: Vec<String> = schema
            .fields()
            .iter()
            .enumerate()
            .map(|(i, field)| format!("t.{} AS {}", load::column(i), ident(field.name())))
            .collect();
        format!(
            "SELECT {} FROM {} AS t",
            columns.join(", "),
            ident(&self.0.name)
        )
    }
}

fn text(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Export {
    Csv,
    Parquet,
}

impl Export {
    pub fn extension(self) -> &'static str {
        match self {
            Export::Csv => "csv",
            Export::Parquet => "parquet",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    use super::{Local, Stored};

    #[test]
    fn summary_distinguishes_json_from_text_with_the_same_arrow_type() {
        use duckdb::arrow::{
            array::AsArray as _,
            datatypes::{DataType, Field, Schema},
        };

        let mut json = Field::new("value", DataType::Utf8, true);
        json.metadata_mut()
            .insert(mallard_protocol::SQL_TYPE_KEY, "JSON");
        let schema = Schema::new(vec![json, Field::new("value", DataType::Utf8, true)]);
        let stored = Stored::load(Local::default(), "sample".into(), &schema, &[]).unwrap();
        let (_, batches) = stored.summarize(&schema).unwrap();
        let types = batches[0].column(1).as_string::<i32>();
        assert_eq!(types.value(0), "JSON");
        assert_eq!(types.value(1), "VARCHAR");
    }

    #[test]
    fn closing_waits_for_a_call_in_progress_and_refuses_later_ones() {
        let local = Local::default();
        let finished = Arc::new(AtomicBool::new(false));
        let (started, inside) = mpsc::channel();
        let call = thread::spawn({
            let (local, finished) = (local.clone(), finished.clone());
            move || {
                local.with(|conn| {
                    started.send(()).unwrap();
                    thread::sleep(Duration::from_millis(200));
                    conn.execute_batch("SELECT 1")?;
                    finished.store(true, Ordering::SeqCst);
                    Ok(())
                })
            }
        });
        inside.recv().unwrap();
        local.close();
        assert!(
            finished.load(Ordering::SeqCst),
            "closed while a call was inside DuckDB"
        );
        assert!(local.with(|_| Ok(())).is_err());
        call.join().unwrap().unwrap();
    }
}
