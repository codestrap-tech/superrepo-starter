use std::collections::HashSet;

use duckdb::Connection;
use serde_json::Value;

const CLOCK_KEYWORDS: &[&str] = &[
    "current_date",
    "current_time",
    "current_timestamp",
    "localtime",
    "localtimestamp",
];

pub(super) struct Volatile(HashSet<String>);

impl Volatile {
    pub(super) fn load(conn: &Connection) -> duckdb::Result<Self> {
        let mut statement = conn.prepare(
            "SELECT function_name FROM duckdb_functions() WHERE stability IS NOT NULL
             GROUP BY function_name HAVING bool_and(stability <> 'CONSISTENT')",
        )?;
        let names = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<duckdb::Result<HashSet<_>>>()?;
        Ok(Self(names))
    }

    pub(super) fn called_by(&self, serialized: &str) -> bool {
        serde_json::from_str(serialized).map_or(true, |ast| self.walk(&ast))
    }

    fn walk(&self, node: &Value) -> bool {
        match node {
            Value::Array(items) => items.iter().any(|item| self.walk(item)),
            Value::Object(fields) => {
                let name = |key| {
                    fields
                        .get(key)
                        .and_then(Value::as_str)
                        .map(str::to_lowercase)
                };
                let volatile = match fields.get("class").and_then(Value::as_str) {
                    Some("FUNCTION") => name("function_name").is_some_and(|f| self.0.contains(&f)),
                    Some("COLUMN_REF") => match fields.get("column_names") {
                        Some(Value::Array(parts)) if parts.len() == 1 => {
                            parts[0].as_str().is_some_and(|part| {
                                CLOCK_KEYWORDS.contains(&part.to_lowercase().as_str())
                            })
                        }
                        _ => false,
                    },
                    _ => false,
                };
                volatile
                    || fields.get("sample").is_some_and(|s| !s.is_null())
                    || fields.values().any(|child| self.walk(child))
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(sql: &str) -> bool {
        let conn = Connection::open_in_memory().unwrap();
        let serialized: String = conn
            .query_row("SELECT json_serialize_sql(?)", [sql], |r| r.get(0))
            .unwrap();
        Volatile::load(&conn).unwrap().called_by(&serialized)
    }

    #[test]
    fn clock_random_sequence_and_sample_reads_are_volatile() {
        for sql in [
            "SELECT now()",
            "SELECT NOW()",
            "SELECT current_date",
            "SELECT 1 WHERE CURRENT_TIMESTAMP > TIMESTAMP '2000-01-01'",
            "SELECT * FROM range(3) WHERE i < random()",
            "WITH x AS (SELECT uuid() AS u) SELECT * FROM x",
            "SELECT (SELECT gen_random_uuid())",
            "SELECT * FROM range(10) USING SAMPLE 5",
            "SELECT * FROM range(10) TABLESAMPLE 50%",
        ] {
            assert!(calls(sql), "{sql}");
        }
    }

    #[test]
    fn constant_reads_are_not_volatile() {
        for sql in [
            "SELECT count(*) FROM range(10)",
            "SELECT year(TIMESTAMPTZ '2024-06-01 12:00:00+00') + 1",
            "SELECT date_trunc('day', TIMESTAMP '2024-06-01 12:00:00')",
            "SELECT 'now()' AS text, uuid FROM (SELECT 1 AS uuid)",
        ] {
            assert!(!calls(sql), "{sql}");
        }
    }
}
