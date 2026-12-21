use serde_json::Value;

pub const TABLE_FUNCTIONS: &[&str] = &[
    "range",
    "generate_series",
    "unnest",
    "json_each",
    "json_tree",
    "duckdb_columns",
    "duckdb_constraints",
    "duckdb_databases",
    "duckdb_dependencies",
    "duckdb_functions",
    "duckdb_indexes",
    "duckdb_keywords",
    "duckdb_schemas",
    "duckdb_secrets",
    "duckdb_sequences",
    "duckdb_settings",
    "duckdb_tables",
    "duckdb_types",
    "duckdb_views",
    "pragma_table_info",
    "pragma_version",
    "pg_timezone_names",
    "summary",
    "ducklake_current_snapshot",
    "ducklake_last_committed_snapshot",
    "ducklake_snapshots",
    "ducklake_table_info",
    "ducklake_table_changes",
    "ducklake_table_insertions",
    "ducklake_table_deletions",
];

pub const READ_NODES: &[&str] = &[
    "SELECT_NODE",
    "SET_OPERATION_NODE",
    "RECURSIVE_CTE_NODE",
    "CTE_NODE",
];

pub const DENIED: &[&str] = &[
    "getenv",
    "sleep_ms",
    "pg_sleep",
    "write_log",
    "setseed",
    "nextval",
    "setval",
    "currval",
];
pub const DENIED_PREFIXES: &[&str] = &["quack_", "postgres_", "ducklake_", "mallard_"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("only a single SELECT statement can run")]
    NotOneSelect,
    #[error("{message}")]
    Syntax {
        message: String,
        position: Option<usize>,
    },
    #[error("{0} can't be called here")]
    Function(String),
    #[error("functions can't be qualified with a catalog or schema: {0}")]
    Qualified(String),
    #[error("only a single SELECT statement can run; this one holds a {0}")]
    Statement(String),
    #[error("the statement could not be checked")]
    Unreadable,
    #[error("this caller may not read the schema {0}")]
    Schema(String),
    #[error("this caller may only read tables by name, not {0}")]
    FilePath(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub refusal: Refusal,
    pub location: Option<usize>,
}

pub fn function_refused(name: &str) -> bool {
    DENIED.contains(&name) || DENIED_PREFIXES.iter().any(|p| name.starts_with(p))
}

pub fn check(serialized: &str) -> Result<(), Refusal> {
    match violations(serialized)?.into_iter().next() {
        Some(violation) => Err(violation.refusal),
        None => Ok(()),
    }
}

const ROW_FUNCTIONS: &[&str] = &[
    "ducklake_table_changes",
    "ducklake_table_insertions",
    "ducklake_table_deletions",
];

const METADATA_CATALOG_PREFIX: &str = "__ducklake_metadata";

#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Relation {
    pub schema: String,
    pub table: String,
    pub historical: bool,
}

pub const DEFAULT_SCHEMA: &str = "main";

pub fn check_schemas(serialized: &str, denied: &[String]) -> Result<Vec<Relation>, Refusal> {
    check_schemas_from(serialized, denied, &|_| vec![DEFAULT_SCHEMA.to_owned()])
}

pub fn check_schemas_from(
    serialized: &str,
    denied: &[String],
    unqualified: &dyn Fn(&str) -> Vec<String>,
) -> Result<Vec<Relation>, Refusal> {
    let mut tables = vec![];
    if !denied.is_empty() {
        let value: Value = serde_json::from_str(serialized).map_err(|_| Refusal::Unreadable)?;
        walk_schemas(&value, denied, unqualified, &mut vec![], &mut tables)?;
    }
    Ok(tables)
}

pub fn check_table_access(
    catalog: Option<&str>,
    schema: Option<&str>,
    table: &str,
    denied: &[String],
) -> Result<(), Refusal> {
    if denied.is_empty() {
        return Ok(());
    }
    for name in [schema, catalog].into_iter().flatten() {
        let lower = name.to_lowercase();
        if denied.iter().any(|s| s.eq_ignore_ascii_case(&lower))
            || lower.starts_with(METADATA_CATALOG_PREFIX)
        {
            return Err(Refusal::Schema(lower));
        }
    }
    if !table
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(Refusal::FilePath(table.to_owned()));
    }
    Ok(())
}

fn walk_schemas<'a>(
    value: &'a Value,
    denied: &[String],
    unqualified: &dyn Fn(&str) -> Vec<String>,
    ctes: &mut Vec<&'a str>,
    tables: &mut Vec<Relation>,
) -> Result<(), Refusal> {
    match value {
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| walk_schemas(item, denied, unqualified, ctes, tables)),
        Value::Object(object) => {
            let kind = value["type"].as_str();
            match kind {
                Some("BASE_TABLE" | "SHOW_REF") => {
                    let part = |key: &str| value[key].as_str().filter(|s| !s.is_empty());
                    let catalog = part("catalog_name");
                    let schema = part("schema_name");
                    let table = value["table_name"].as_str().ok_or(Refusal::Unreadable)?;
                    let cte = catalog.is_none()
                        && schema.is_none()
                        && ctes.iter().any(|name| name.eq_ignore_ascii_case(table));
                    let described_query =
                        kind == Some("SHOW_REF") && table.is_empty() && !value["query"].is_null();
                    if !cte && !described_query {
                        let (catalog, schemas) = match (catalog, schema) {
                            (None, Some(schema)) if !schema.eq_ignore_ascii_case("lake") => {
                                ("lake", vec![schema.to_owned()])
                            }
                            (Some(catalog), Some(schema)) => (catalog, vec![schema.to_owned()]),
                            (catalog, _) => (catalog.unwrap_or("lake"), unqualified(table)),
                        };
                        for schema in schemas {
                            check_table_access(Some(catalog), Some(&schema), table, denied)?;
                            if catalog.eq_ignore_ascii_case("lake") {
                                tables.push(Relation {
                                    schema: schema.to_lowercase(),
                                    table: table.to_lowercase(),
                                    historical: !value["at_clause"].is_null(),
                                });
                            }
                        }
                    }
                }
                Some("TABLE_FUNCTION") => {
                    let call = object.get("function").ok_or(Refusal::Unreadable)?;
                    let name = function_name(call)?;
                    if ROW_FUNCTIONS.contains(&name) {
                        let schema = constant_string(call, 1)
                            .ok_or_else(|| Refusal::Function(name.to_owned()))?;
                        let schema = if schema.is_empty() {
                            DEFAULT_SCHEMA
                        } else {
                            schema
                        };
                        check_table_access(None, Some(schema), "", denied)?;
                    }
                }
                _ => {}
            }
            let outer = ctes.len();
            if let Some(entries) = value.pointer("/cte_map/map").and_then(Value::as_array) {
                for entry in entries {
                    walk_schemas(entry, denied, unqualified, ctes, tables)?;
                    ctes.push(entry["key"].as_str().ok_or(Refusal::Unreadable)?);
                }
            }
            for (key, child) in object {
                if key == "cte_map" {
                    continue;
                }
                if kind == Some("RECURSIVE_CTE_NODE") && key == "right" {
                    ctes.push(value["cte_name"].as_str().ok_or(Refusal::Unreadable)?);
                    walk_schemas(child, denied, unqualified, ctes, tables)?;
                    ctes.pop();
                } else {
                    walk_schemas(child, denied, unqualified, ctes, tables)?;
                }
            }
            ctes.truncate(outer);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn constant_string(call: &Value, index: usize) -> Option<&str> {
    let arguments = call.get("arguments")?.as_array()?;
    if arguments
        .iter()
        .any(|arg| arg.get("name").and_then(Value::as_str) != Some(""))
    {
        return None;
    }
    let arg = arguments.get(index)?.get("expression")?;
    if arg.get("class")?.as_str()? != "CONSTANT"
        || arg.pointer("/literal/kind")?.as_str()? != "STRING"
    {
        return None;
    }
    arg.pointer("/literal/text")?.as_str()
}

pub fn violations(serialized: &str) -> Result<Vec<Violation>, Refusal> {
    let value: Value = serde_json::from_str(serialized).map_err(|_| Refusal::Unreadable)?;
    if value.get("error") != Some(&Value::Bool(false)) {
        if value.get("error_type").and_then(Value::as_str) == Some("parser") {
            let message = value.get("error_message").and_then(Value::as_str);
            return Err(Refusal::Syntax {
                message: message.unwrap_or("syntax error").to_owned(),
                position: value
                    .get("position")
                    .and_then(Value::as_str)
                    .and_then(|p| p.parse().ok()),
            });
        }
        return Err(Refusal::NotOneSelect);
    }
    match value.get("statements") {
        Some(Value::Array(statements)) if statements.len() == 1 => {
            let mut found = vec![];
            walk(&statements[0], &mut found);
            Ok(found)
        }
        _ => Err(Refusal::NotOneSelect),
    }
}

fn walk(value: &Value, found: &mut Vec<Violation>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| walk(item, found)),
        Value::Object(object) => {
            if let Some(kind) = object.get("type").and_then(Value::as_str)
                && kind.ends_with("_NODE")
                && !READ_NODES.contains(&kind)
            {
                found.push(Violation {
                    refusal: Refusal::Statement(statement_name(kind)),
                    location: None,
                });
            }
            if object.get("type").and_then(Value::as_str) == Some("TABLE_FUNCTION") {
                let Some(call) = object.get("function") else {
                    found.push(Violation {
                        refusal: Refusal::Unreadable,
                        location: None,
                    });
                    return;
                };
                match function_name(call) {
                    Ok(name) if TABLE_FUNCTIONS.contains(&name) => {}
                    Ok(name) => found.push(Violation {
                        refusal: Refusal::Function(name.to_owned()),
                        location: None,
                    }),
                    Err(refusal) => found.push(Violation {
                        refusal,
                        location: None,
                    }),
                }
                if let Some(call) = call.as_object() {
                    call.values().for_each(|part| walk(part, found));
                }
                object
                    .iter()
                    .filter(|(key, _)| *key != "function")
                    .for_each(|(_, child)| walk(child, found));
                return;
            }
            if object.contains_key("function_name") {
                let location = object
                    .get("query_location")
                    .and_then(Value::as_u64)
                    .filter(|&l| l < u64::MAX / 2)
                    .map(|l| l as usize);
                match function_name(value) {
                    Ok(name) if function_refused(name) => found.push(Violation {
                        refusal: Refusal::Function(name.to_owned()),
                        location,
                    }),
                    Ok(_) => {}
                    Err(refusal) => found.push(Violation { refusal, location }),
                }
            }
            object.values().for_each(|child| walk(child, found));
        }
        _ => {}
    }
}

fn statement_name(kind: &str) -> String {
    kind.trim_end_matches("_NODE")
        .trim_end_matches("_QUERY")
        .replace('_', " ")
}

fn function_name(call: &Value) -> Result<&str, Refusal> {
    let name = call
        .get("function_name")
        .and_then(Value::as_str)
        .ok_or(Refusal::Unreadable)?;
    for part in ["catalog", "schema"] {
        if call
            .get(part)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return Err(Refusal::Qualified(name.to_owned()));
        }
    }
    if name.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err(Refusal::Unreadable);
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckdb::Connection;

    fn serialized(conn: &Connection, sql: &str) -> String {
        conn.query_row("SELECT json_serialize_sql(?)", [sql], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn allows_ordinary_reads() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in [
            "SELECT 1",
            "FROM range(3)",
            "WITH a AS (SELECT 1 AS x) SELECT x, count(*) OVER () FROM a",
            "SELECT list_transform([1, 2, 3], lambda x: x * 2)",
            "SELECT json_extract('{\"a\": 1}', '$.a')",
            "SELECT * FROM lake.main.t AT (VERSION => 3) WHERE id IN (SELECT 1)",
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 3) FROM r",
            "WITH a AS MATERIALIZED (SELECT 1 AS x) SELECT * FROM a, a AS b",
            "SELECT * FROM range((SELECT 3))",
            "SELECT * FROM ducklake_snapshots('lake')",
            "SELECT * FROM unnest([1, 2]) UNION ALL SELECT 3",
            "SELECT * FROM duckdb_secrets()",
            "SUMMARIZE SELECT 1",
        ] {
            assert_eq!(check(&serialized(&conn, sql)), Ok(()), "{sql}");
        }
    }

    #[test]
    fn denied_schemas_are_refused_wherever_they_are_named() {
        let conn = Connection::open_in_memory().unwrap();
        let denied = ["finance".to_owned()];
        for sql in [
            "SELECT * FROM finance.ledger",
            "SELECT * FROM \"Finance\".ledger",
            "SELECT * FROM lake.finance.ledger",
            "FROM finance.ledger SELECT count(*)",
            "SELECT 1 WHERE EXISTS (SELECT 1 FROM finance.ledger)",
            "WITH m AS (FROM finance.ledger) SELECT count(*) FROM m",
            "SELECT * FROM main.t UNION ALL SELECT * FROM finance.t",
            "SUMMARIZE finance.ledger",
            "SELECT * FROM summary((FROM finance.ledger))",
            "SELECT * FROM ducklake_table_changes('lake', 'finance', 'ledger', 1, 2)",
            "SELECT * FROM ducklake_table_insertions('lake', lower('FINANCE'), 'ledger', 1, 2)",
            "SELECT * FROM ducklake_table_deletions('lake', 'main', 'ledger', 1, 2, schema => 'finance')",
            "SELECT count(*) FROM '/lake/**/*.parquet'",
            "SELECT * FROM 'finance/ledger/x.parquet'",
            "SELECT * FROM \"x.parquet\"",
            "SELECT * FROM __ducklake_metadata_lake.main.ducklake_file_column_stats",
            "SELECT * FROM __ducklake_metadata_lake.ducklake_inlined_data_tables",
        ] {
            assert!(
                check_schemas(&serialized(&conn, sql), &denied).is_err(),
                "{sql}"
            );
        }
        for sql in [
            "SELECT * FROM ledger",
            "SELECT * FROM lake.main.ledger",
            "SELECT 'finance' AS name",
            "SELECT * FROM information_schema.tables WHERE table_schema = 'finance'",
            "SELECT * FROM ducklake_table_changes('lake', 'main', 'ledger', 1, 2)",
            "SUMMARIZE SELECT 1",
            "DESCRIBE main.ledger",
        ] {
            assert_eq!(
                check_schemas(&serialized(&conn, sql), &denied).map(drop),
                Ok(()),
                "{sql}"
            );
        }
        let everything = serialized(&conn, "SELECT * FROM finance.ledger");
        assert_eq!(check_schemas(&everything, &[]), Ok(vec![]));
    }

    #[test]
    fn default_schema_grants_follow_table_references() {
        let conn = Connection::open_in_memory().unwrap();
        let denied = ["main".to_owned()];
        for sql in [
            "FROM t",
            "FROM lake.t",
            "FROM public.a JOIN t USING (id)",
            "WITH a AS (FROM t) FROM a",
            "WITH t AS (FROM t) FROM t",
            "WITH a AS (SELECT 1) FROM t",
            "WITH a AS (FROM t), t AS (SELECT 1) FROM a",
            "WITH t AS (SELECT 1) FROM lake.t",
            "FROM ducklake_table_insertions('lake', '', 't', 1, 2)",
            "SELECT 1 WHERE EXISTS (FROM t)",
            "SUMMARIZE t",
            "FROM summary((FROM t))",
            "FROM ducklake_table_changes('lake', 'main', 't', 1, 2)",
        ] {
            assert_eq!(
                check_schemas(&serialized(&conn, sql), &denied).map(drop),
                Err(Refusal::Schema("main".into())),
                "{sql}"
            );
        }
        for sql in [
            "FROM public.t",
            "FROM lake.public.t",
            "WITH t AS (FROM public.t) FROM t",
            "DESCRIBE public.t",
            "FROM range(3)",
        ] {
            assert_eq!(
                check_schemas(&serialized(&conn, sql), &denied).map(drop),
                Ok(()),
                "{sql}"
            );
        }
    }

    #[test]
    fn refuses_everything_else() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in [
            "DETACH lake",
            "USE memory",
            "SET search_path = 'main'",
            "USE memory; DETACH lake",
            "SELECT 1; DETACH lake",
            "SELECT 1; SELECT 2",
            "PRAGMA enable_profiling",
            "COPY (SELECT 1) TO '/lake/x.csv'",
            "WITH x AS (INSERT INTO t VALUES (1) RETURNING *) SELECT * FROM x",
            "WITH x AS (UPDATE t SET a = 1 RETURNING *) SELECT * FROM x",
            "WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x",
            "WITH a AS (SELECT 1), b AS (DELETE FROM t RETURNING *) SELECT * FROM a",
            "SELECT * FROM range(length(getenv('HOME')))",
            "SELECT * FROM range((SELECT count(*) FROM postgres_query('db', 'SELECT 1')))",
            "SELECT * FROM range((WITH x AS (COPY (SELECT 1) TO '/lake/x.csv') SELECT 3))",
            "SELECT * FROM unnest((SELECT list(x) FROM read_text('/etc/passwd') t(x)))",
            "EXPLAIN SELECT 1",
            "SELECT * FROM query('DETACH lake')",
            "SELECT * FROM query_table('x')",
            "SELECT * FROM postgres_query('db', 'SELECT 1')",
            "SELECT * FROM postgres_execute('__ducklake_metadata_lake', 'DELETE FROM x')",
            "SELECT * FROM read_text('/etc/passwd')",
            "SELECT * FROM checkpoint('lake')",
            "SELECT * FROM ducklake_expire_snapshots('lake', older_than => now())",
            "SELECT getenv('HOME')",
            "SELECT sleep_ms(1000)",
            "SELECT 1 WHERE EXISTS (SELECT * FROM range(1), postgres_query('db', 'SELECT 1'))",
            "SELECT (SELECT getenv('HOME'))",
            "SELECT memory.main.some_function('a', 'b')",
            "SELECT * FROM lake.main.some_table_macro()",
            "not sql at all",
        ] {
            assert!(check(&serialized(&conn, sql)).is_err(), "{sql}");
        }
    }

    #[test]
    fn statements_hidden_in_a_with_clause_are_named() {
        let conn = Connection::open_in_memory().unwrap();
        assert_eq!(
            check(&serialized(
                &conn,
                "WITH x AS (COPY (SELECT 1) TO '/lake/x.csv') SELECT 1"
            )),
            Err(Refusal::Statement("COPY".to_owned()))
        );
    }

    #[test]
    fn syntax_errors_say_where() {
        let conn = Connection::open_in_memory().unwrap();
        let sql = "SELECT 'é' FROM t WHER x";
        assert_eq!(
            check(&serialized(&conn, sql)),
            Err(Refusal::Syntax {
                message: "syntax error at or near \"x\"".to_owned(),
                position: Some(sql.len() - 1),
            })
        );
        assert_eq!(
            check(&serialized(&conn, "DETACH lake")),
            Err(Refusal::NotOneSelect)
        );
    }
}
