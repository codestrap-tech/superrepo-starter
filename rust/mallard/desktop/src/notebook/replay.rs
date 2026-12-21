use std::sync::Arc;

use duckdb::Connection;
use mallard_sources::{Refused, Reply, Source, lake::Lake};
use mallard_sql::references::References;
use serde_json::Value;

use crate::{workbench::catalog::Catalog, workbench::tab::read};

pub(crate) struct Replay {
    pub snapshot: Option<i64>,
    pub catalog: Option<Arc<Catalog>>,
}

#[derive(Clone, Copy)]
pub enum ReadAt {
    Recorded(i64),
    Latest,
    AsWritten,
}

impl Replay {
    pub async fn run(
        self,
        lake: &Lake,
        sql: &str,
        values: &[Value],
        checker: Option<&std::sync::Mutex<Connection>>,
    ) -> anyhow::Result<(Reply, ReadAt)> {
        let serialize = |conn: &Connection| crate::workbench::check::serialize(conn, sql).ok();
        let serialized = match checker {
            Some(checker) => checker.lock().ok().and_then(|conn| serialize(&conn)),
            None => Connection::open_in_memory()
                .ok()
                .and_then(|conn| serialize(&conn)),
        };
        let mut pins = Pins::default();
        if let Some(references) = serialized.as_deref().and_then(References::of) {
            let catalog = match self.catalog {
                Some(catalog) => Some(catalog),
                None => Catalog::fetch(&Source::Lake(lake.clone()))
                    .await
                    .ok()
                    .map(Arc::new),
            };
            pins = Pins::new(&references, catalog.as_deref());
        }
        let original = if pins.explicit {
            ReadAt::AsWritten
        } else {
            ReadAt::Latest
        };
        let pinned = self
            .snapshot
            .and_then(|snapshot| pins.pin(sql, snapshot).map(|sql| (sql, snapshot)));
        let run = |sql: &str| lake.arrow(read("mallard-desktop", sql, values));
        if let Some((pinned, snapshot)) = pinned {
            match run(&pinned).await {
                Err(e)
                    if e.downcast_ref::<Refused>()
                        .is_some_and(|r| r.status == 400 || r.status == 422) =>
                {
                    Ok((run(sql).await?, original))
                }
                result => Ok((result?, ReadAt::Recorded(snapshot))),
            }
        } else {
            Ok((run(sql).await?, original))
        }
    }
}

#[derive(Default)]
struct Pins {
    tables: Vec<usize>,
    unsupported: bool,
    explicit: bool,
}

impl Pins {
    fn new(references: &References, catalog: Option<&Catalog>) -> Self {
        let mut pins = Pins {
            unsupported: !references.table_functions.is_empty(),
            ..Pins::default()
        };
        for table in &references.tables {
            if table.time_travel {
                pins.explicit = true;
                continue;
            }
            let name = &table.name;
            let schema = name.schema.as_deref().unwrap_or("main");
            let physical = name
                .catalog
                .as_deref()
                .is_none_or(|database| database.eq_ignore_ascii_case("lake"))
                && catalog.is_some_and(|c| {
                    c.tables.iter().any(|((s, t), info)| {
                        s.eq_ignore_ascii_case(schema)
                            && t.eq_ignore_ascii_case(&name.table)
                            && info.rows.is_some()
                    })
                });
            if table.cte {
                pins.unsupported |= physical;
            } else if physical && let Some(at) = table.location {
                pins.tables.push(at);
            } else {
                pins.unsupported = true;
            }
        }
        pins
    }

    fn pin(&mut self, sql: &str, snapshot: i64) -> Option<String> {
        if self.unsupported || self.tables.is_empty() {
            return None;
        }
        self.tables.sort_unstable();
        self.tables.dedup();
        let mut result = sql.to_owned();
        for &offset in self.tables.iter().rev() {
            result.insert_str(
                name_end(sql, offset)?,
                &format!(" AT (VERSION => {snapshot})"),
            );
        }
        Some(result)
    }
}

fn name_end(sql: &str, start: usize) -> Option<usize> {
    let mut rest = sql.get(start..)?;
    loop {
        if let Some(quoted) = rest.strip_prefix('"') {
            let mut tail = quoted;
            loop {
                let (_, after) = tail.split_once('"')?;
                if let Some(next) = after.strip_prefix('"') {
                    tail = next;
                } else {
                    rest = after;
                    break;
                }
            }
        } else {
            let len = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(rest.len());
            if len == 0 {
                return None;
            }
            rest = &rest[len..];
        }
        let next = rest.trim_start();
        if let Some(after) = next.strip_prefix('.') {
            rest = after.trim_start();
        } else if next.starts_with("/*") || next.starts_with("--") {
            return None;
        } else {
            return Some(sql.len() - rest.len());
        }
    }
}
