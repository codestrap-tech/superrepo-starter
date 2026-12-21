use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use duckdb::Connection;
use mallard_sources::{
    Reply, Source,
    foundry::{Column, Entry, Page},
};

use crate::{workbench::load::ident, workbench::results::ResultSet, workbench::tab::read};

pub const PREVIEW_ROWS: u32 = 100;

pub fn sql(database: &str) -> String {
    format!(
        "SELECT c.schema_name, c.table_name, t.estimated_size AS row_estimate, \
         c.column_name, c.data_type \
         FROM duckdb_columns() c LEFT JOIN duckdb_tables() t \
         ON t.database_name = c.database_name AND t.schema_name = c.schema_name AND t.table_name = c.table_name \
         WHERE c.database_name = {} \
         ORDER BY c.schema_name, c.table_name, c.column_index",
        text(database)
    )
}

fn text(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Dialect {
    #[default]
    DuckDb,
    Foundry,
}

impl Dialect {
    pub fn of(source: &Source) -> Self {
        match source {
            Source::Foundry(_) => Self::Foundry,
            _ => Self::DuckDb,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pending {
    Unloaded,
    Waiting,
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub struct Table {
    pub rows: Option<i64>,
    pub columns: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub entry: Arc<Entry>,
    pub pending: Option<Pending>,
    pub children: Vec<String>,
    pub next_page_token: Option<String>,
    pub columns: Vec<Column>,
}

impl Node {
    pub fn new(entry: Entry) -> Self {
        Self {
            entry: Arc::new(entry),
            pending: Some(Pending::Unloaded),
            children: Vec::new(),
            next_page_token: None,
            columns: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub database: String,
    pub dialect: Dialect,
    pub tables: BTreeMap<(String, String), Table>,
    pub nodes: BTreeMap<String, Node>,
    pub lookups: BTreeSet<String>,
}

impl Catalog {
    pub async fn fetch(source: &Source) -> anyhow::Result<Self> {
        if let Source::Foundry(_) = source {
            return Ok(Self {
                database: "foundry".into(),
                dialect: Dialect::Foundry,
                nodes: Entry::roots()
                    .into_iter()
                    .map(|entry| (entry.path.clone(), Node::new(entry)))
                    .collect(),
                ..Self::default()
            });
        }
        let database = source.database()?;
        let reply = source
            .query(read("mallard-desktop catalog", &sql(&database), &[]))
            .await?;
        Ok(Self::from_reply(database, reply))
    }

    fn from_reply(database: String, reply: Reply) -> Self {
        let result = ResultSet::new(reply.schema, reply.batches);
        let mut tables: BTreeMap<_, Table> = BTreeMap::new();
        for row in 0..result.rows() {
            let text = |col| result.text(row, col).unwrap_or_default();
            let table = tables.entry((text(0), text(1))).or_default();
            table.rows = result.text(row, 2).and_then(|n| n.parse().ok());
            table.columns.push((text(3), text(4)));
        }
        Self {
            database,
            tables,
            ..Self::default()
        }
    }

    pub fn listed(&mut self, path: &str, listed: anyhow::Result<Page<Entry>>) {
        let Some(node) = self.nodes.get_mut(path) else {
            return;
        };
        let page = match listed {
            Ok(page) => page,
            Err(e) => {
                node.pending = Some(Pending::Failed(format!("{e:#}")));
                return;
            }
        };
        node.pending = None;
        node.next_page_token = page.next_page_token;
        let mut children = std::mem::take(&mut node.children);
        for entry in page.items {
            self.lookups.remove(&entry.path);
            children.push(entry.path.clone());
            self.nodes
                .entry(entry.path.clone())
                .or_insert_with(|| Node::new(entry));
        }
        children.sort_by_cached_key(|p| (self.nodes[p].entry.sort_key(), p.clone()));
        children.dedup();
        self.nodes.get_mut(path).unwrap().children = children;
    }

    pub fn described(&mut self, path: &str, columns: anyhow::Result<Vec<Column>>) {
        let Some(node) = self.nodes.get_mut(path) else {
            return;
        };
        match columns {
            Ok(columns) => {
                node.pending = None;
                node.columns = columns;
            }
            Err(e) => node.pending = Some(Pending::Failed(format!("{e:#}"))),
        }
    }

    pub fn name(&self, schema: &str, table: &str) -> String {
        match self.dialect {
            Dialect::DuckDb => qualified(schema, table),
            Dialect::Foundry => self.full_name(schema, table),
        }
    }

    pub fn full_name(&self, schema: &str, table: &str) -> String {
        match self.dialect {
            Dialect::DuckDb => full_name(schema, table),
            Dialect::Foundry => self.nodes[table].entry.table(),
        }
    }

    pub fn title(&self, schema: &str, table: &str) -> String {
        match self.dialect {
            Dialect::DuckDb => full_name(schema, table),
            Dialect::Foundry => self.nodes[table].entry.name.clone(),
        }
    }

    pub fn preview(&self, schema: &str, table: &str) -> String {
        format!(
            "SELECT *\nFROM {}\nLIMIT {PREVIEW_ROWS}",
            self.name(schema, table)
        )
    }

    #[cfg(test)]
    pub(crate) fn from_columns<'a>(
        rows: impl IntoIterator<Item = (&'a str, &'a str, &'a str, &'a str)>,
    ) -> Self {
        let mut tables: BTreeMap<_, Table> = BTreeMap::new();
        for (schema, table, column, ty) in rows {
            let table = tables
                .entry((schema.to_owned(), table.to_owned()))
                .or_default();
            table.columns.push((column.to_owned(), ty.to_owned()));
        }
        Self {
            database: "lake".into(),
            tables,
            ..Self::default()
        }
    }

    pub fn local_copy(&self) -> anyhow::Result<Connection> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(&format!(
            "SET TimeZone = 'UTC'; ATTACH ':memory:' AS {database}; USE {database}; \
             SET enable_external_access = false; SET autoinstall_known_extensions = false; \
             SET autoload_known_extensions = false; SET lock_configuration = true;",
            database = ident(&self.database)
        ))?;
        for schema in self.schemas() {
            if schema != "main" {
                conn.execute_batch(&format!("CREATE SCHEMA {}", ident(schema)))?;
            }
        }
        for ((schema, table), info) in &self.tables {
            if info.columns.iter().any(|(_, t)| t.contains(';')) {
                continue;
            }
            let columns: Vec<String> = info
                .columns
                .iter()
                .map(|(c, t)| format!("{} {t}", ident(c)))
                .collect();
            _ = conn.execute(
                &format!(
                    "CREATE TABLE {}.{} ({})",
                    ident(schema),
                    ident(table),
                    columns.join(", ")
                ),
                [],
            );
        }
        Ok(conn)
    }

    pub fn schemas(&self) -> Vec<&str> {
        let mut schemas: Vec<&str> = self.tables.keys().map(|(s, _)| s.as_str()).collect();
        schemas.sort_unstable();
        schemas.dedup();
        schemas.sort_by_key(|s| (*s != "main", *s));
        schemas
    }

    pub fn tables_in<'a>(&'a self, schema: &'a str) -> impl Iterator<Item = (&'a str, &'a Table)> {
        self.tables
            .iter()
            .filter(move |((s, _), _)| s == schema)
            .map(|((_, t), table)| (t.as_str(), table))
    }
}

pub fn filtered(schema: &str, table: &str, column: &str) -> String {
    format!(
        "SELECT *\nFROM {}\nWHERE {} IS NOT DISTINCT FROM $1\nLIMIT 100",
        qualified(schema, table),
        quote(column)
    )
}

pub fn summarize(schema: &str, table: &str) -> String {
    format!("SELECT *\nFROM (SUMMARIZE {})", qualified(schema, table))
}

pub fn changes(schema: &str, table: &str) -> String {
    format!(
        "SELECT c.snapshot_id, s.snapshot_time, c.change_type, count(*) AS row_changes\n\
         FROM ducklake_table_changes('lake', {}, {}, now() - INTERVAL 1 DAY, now()) AS c\n\
         JOIN ducklake_snapshots('lake') AS s USING (snapshot_id)\n\
         GROUP BY ALL\n\
         ORDER BY c.snapshot_id DESC, c.change_type",
        text(schema),
        text(table)
    )
}

const RESERVED: &[&str] = &[
    "all",
    "analyse",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "asymmetric",
    "both",
    "case",
    "cast",
    "check",
    "collate",
    "column",
    "constraint",
    "create",
    "default",
    "deferrable",
    "desc",
    "describe",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "false",
    "fetch",
    "for",
    "foreign",
    "from",
    "group",
    "having",
    "in",
    "initially",
    "intersect",
    "into",
    "lambda",
    "lateral",
    "leading",
    "limit",
    "not",
    "null",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "pivot",
    "pivot_longer",
    "pivot_wider",
    "placing",
    "primary",
    "qualify",
    "references",
    "returning",
    "select",
    "show",
    "some",
    "summarize",
    "symmetric",
    "table",
    "then",
    "to",
    "trailing",
    "true",
    "union",
    "unique",
    "unpivot",
    "using",
    "variadic",
    "when",
    "where",
    "window",
    "with",
];

pub fn qualified(schema: &str, table: &str) -> String {
    if schema == "main" {
        quote(table)
    } else {
        full_name(schema, table)
    }
}

pub fn full_name(schema: &str, table: &str) -> String {
    format!("{}.{}", quote(schema), quote(table))
}

fn quote(name: &str) -> String {
    let plain = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && !RESERVED.contains(&name);
    if plain {
        name.to_owned()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

pub fn short_type(ty: &str) -> String {
    let ty = ty.to_lowercase();
    for (long, short) in [
        ("timestamp with time zone", "timestamptz"),
        ("time with time zone", "timetz"),
    ] {
        if let Some(rest) = ty.strip_prefix(long) {
            return format!("{short}{rest}");
        }
    }
    ty
}

pub fn approx(n: i64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 10_000 => format!("{}k", (n as f64 / 1e3).round()),
        n if n >= 1_000 => format!("{:.1}k", n as f64 / 1e3),
        n => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT schema_name || '.' || table_name FROM duckdb_tables() ORDER BY 1")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    }

    #[test]
    fn a_type_the_local_copy_lacks_skips_only_its_table() {
        let conn = Catalog::from_columns(vec![
            ("main", "invoices", "id", "VARCHAR"),
            ("main", "places", "shape", "NOT_A_LOCAL_TYPE"),
            ("finance", "usage", "n", "BIGINT"),
        ])
        .local_copy()
        .unwrap();
        assert_eq!(tables(&conn), ["finance.usage", "main.invoices"]);
    }

    #[test]
    fn a_column_type_cannot_reach_the_file_system() {
        let dir = tempfile::tempdir().unwrap();
        let written = dir.path().join("written.csv");
        let ty = format!(
            "INTEGER); COPY (SELECT 1) TO '{}'; CREATE TABLE after (x INTEGER",
            written.display()
        );
        let conn = Catalog::from_columns(vec![
            ("main", "invoices", "id", "VARCHAR"),
            ("main", "evil", "x", ty.as_str()),
        ])
        .local_copy()
        .unwrap();
        assert!(!written.exists());
        assert_eq!(tables(&conn), ["main.invoices"]);
        assert!(
            conn.execute_batch("SET enable_external_access = true")
                .is_err()
        );
    }
}
