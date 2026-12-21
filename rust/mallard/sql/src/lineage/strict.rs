use super::{Cursor, Effect, Kind, Lineage, Statement, push, qualified, statements};
use crate::references::References;

const PURE_TABLE_FUNCTIONS: &[&str] = &["range", "generate_series", "unnest", "json_each"];

pub fn split(sql: &str) -> Vec<String> {
    statements(sql)
        .iter()
        .map(|statement| statement.slice(0, statement.tokens.len()))
        .collect()
}

pub fn strict(sql: &str, serialize: impl Fn(&str) -> Option<String>) -> Result<Lineage, String> {
    let mut views = Vec::new();
    let mut temporary: Vec<String> = vec![];
    let mut reads: Vec<String> = vec![];
    let mut writes: Vec<String> = vec![];
    for (index, statement) in statements(sql).iter().enumerate() {
        let fail = |reason: String| format!("statement {}: {reason}", index + 1);
        let effect = analyzable(statement).map_err(fail)?;
        let target = effect.target.as_ref().map(|t| t.name.clone());
        if let Some(target) = &effect.target {
            if target.temporary {
                if reads
                    .iter()
                    .chain(&writes)
                    .any(|n| n.eq_ignore_ascii_case(&target.name))
                {
                    return Err(fail("temporary name shadows a table".into()));
                }
                temporary.push(target.name.to_ascii_lowercase());
            } else if statement.word(1).as_deref() == Some("view") {
                push(&mut views, &target.name);
            } else {
                push(&mut writes, &target.name);
            }
        }
        let Some(probe) = effect.probe.as_deref() else {
            continue;
        };
        let references = serialize(probe)
            .and_then(|serialized| References::of(&serialized))
            .ok_or_else(|| fail("this statement could not be analyzed".to_owned()))?;
        for table in references.tables.iter().filter(|t| !t.cte) {
            let name = qualified(&table.name);
            if target
                .as_ref()
                .is_none_or(|target| !target.eq_ignore_ascii_case(&name))
            {
                push(&mut reads, &name);
            }
        }
        for function in references.table_functions {
            let lower = function.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "read_json"
                    | "read_json_auto"
                    | "read_ndjson"
                    | "read_parquet"
                    | "read_csv"
                    | "read_csv_auto"
            ) {
                push(&mut reads, &format!("{function}()"));
            } else if !PURE_TABLE_FUNCTIONS.contains(&lower.as_str()) {
                return Err(fail("unsupported table function".into()));
            }
        }
    }
    let internal = |name: &String| temporary.contains(&name.to_ascii_lowercase());
    reads.retain(|name| !internal(name));
    writes.retain(|name| !internal(name));
    Ok(Lineage {
        reads,
        writes,
        temporary,
        views,
    })
}

fn analyzable(statement: &Statement) -> Result<Effect, String> {
    if statement
        .tokens
        .iter()
        .any(|t| t.kind == Kind::Punct && &statement.text[t.start..t.end] == "$")
    {
        return Err("parameters and dollar-quoted strings are not supported".into());
    }
    let first = statement.word(0).unwrap_or_default();
    match first.as_str() {
        "with" | "select" | "from" | "values" | "(" => {}
        "insert" => {
            if has(statement, "returning") {
                return Err("INSERT ... RETURNING is not supported".into());
            }
            if has(statement, "do update") {
                return Err("ON CONFLICT DO UPDATE is not supported; use DELETE and INSERT".into());
            }
        }
        "delete" => {
            if has(statement, "returning") {
                return Err("DELETE ... RETURNING is not supported".into());
            }
        }
        "create" => {
            if let Some(macro_body) = scalar_macro(statement)? {
                return Ok(Effect {
                    target: None,
                    probe: Some(macro_body),
                });
            }
            create(statement)?;
        }
        "update" => return Err("UPDATE is not supported; use DELETE and INSERT".into()),
        "merge" => return Err("MERGE is not supported; use DELETE and INSERT".into()),
        _ => return Err("unsupported statement kind".into()),
    }
    let effect = Effect::of(statement).ok_or("this statement could not be analyzed")?;

    let unprobed = effect.probe.is_none()
        && match first.as_str() {
            "insert" => !has(statement, "default values"),
            "create" => has(statement, "as"),
            _ => true,
        };
    if unprobed {
        return Err("this statement could not be analyzed".into());
    }
    Ok(effect)
}

fn scalar_macro(statement: &Statement) -> Result<Option<String>, String> {
    let mut c = Cursor { statement, at: 1 };
    if c.eat("or") && !c.eat("replace") {
        return Err("invalid macro declaration".into());
    }
    if !(c.eat("temp") || c.eat("temporary")) || !c.eat("macro") {
        return Ok(None);
    }
    let err = "only temporary scalar macros with plain parameters are supported";
    c.name().ok_or(err)?;
    c.expect("(").ok_or(err)?;
    if !c.eat(")") {
        loop {
            c.name().ok_or(err)?;
            if c.eat(")") {
                break;
            }
            c.expect(",").ok_or(err)?;
        }
    }
    c.expect("as").ok_or(err)?;
    if c.peek().as_deref() == Some("table") {
        return Err(err.into());
    }
    Ok(Some(format!("SELECT {}", c.text_until(c.at, &[]))))
}

fn create(statement: &Statement) -> Result<(), String> {
    let unsupported = || "expected a table definition or temporary view".to_owned();
    let mut cursor = Cursor { statement, at: 1 };
    let replace = cursor.eat("or");
    if replace && !cursor.eat("replace") {
        return Err(unsupported());
    }
    let temporary = cursor.eat("temp") || cursor.eat("temporary");
    let view = cursor.eat("view");
    if !view && !cursor.eat("table") {
        return Err(unsupported());
    }
    if temporary {
        return Ok(());
    }
    let exists = cursor.eat("if") && cursor.eat("not") && cursor.eat("exists");
    if view && (!exists || replace) {
        return Err("only CREATE VIEW IF NOT EXISTS is supported".into());
    }
    cursor.name().ok_or_else(unsupported)?;
    if cursor.eat("as") && cursor.query_at(cursor.at) {
        return Ok(());
    }
    if view || cursor.peek().as_deref() != Some("(") {
        return Err("Unsupported table definition".into());
    }
    if replace || !exists {
        return Err("create persistent tables with CREATE TABLE IF NOT EXISTS".into());
    }
    cursor.skip_group();
    if cursor.at < statement.tokens.len() {
        return Err("CREATE TABLE IF NOT EXISTS must end with its column list".into());
    }
    Ok(())
}

fn has(statement: &Statement, phrase: &str) -> bool {
    let cursor = Cursor { statement, at: 0 };
    (0..statement.tokens.len()).any(|i| cursor.top(i, phrase))
}

#[cfg(test)]
mod tests {
    use super::strict;
    use crate::lineage::Lineage;

    fn lineage(sql: &str) -> Result<Lineage, String> {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        strict(sql, |probe| {
            conn.query_row("SELECT json_serialize_sql(?)", [probe], |r| r.get(0))
                .ok()
        })
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn a_staged_delete_and_insert_script_reads_its_sources_and_writes_its_table() {
        assert_eq!(
            lineage(
                "CREATE TABLE IF NOT EXISTS sample_calls (id VARCHAR PRIMARY KEY, model VARCHAR, source_uri VARCHAR);
                 CREATE OR REPLACE TEMP TABLE staged AS
                 SELECT id, model, filename AS source_uri
                 FROM read_json(getvariable('batch_paths'), filename = true);
                 SELECT CASE WHEN count(*) FILTER (WHERE id IS NULL) > 0 THEN error('x;y') END FROM staged;
                 DELETE FROM sample_calls WHERE source_uri IN (SELECT source_uri FROM staged);
                 INSERT INTO sample_calls (id,model,source_uri) SELECT s.id, s.model, s.source_uri FROM staged s
                   JOIN lake.main.models m ON m.id = s.model ON CONFLICT DO NOTHING;"
            ),
            Ok(Lineage {
                reads: names(&["read_json()", "lake.main.models"]),
                writes: names(&["sample_calls"]),
                temporary: names(&["staged"]),
                views:vec![],
            })
        );
    }

    #[test]
    fn statements_that_cannot_be_fully_analyzed_are_rejected() {
        for sql in [
            "UPDATE totals SET n = (SELECT count(*) FROM calls)",
            "MERGE INTO costs c USING prices p ON p.model = c.model WHEN MATCHED THEN DELETE",
            "CREATE OR REPLACE TABLE totals (n INTEGER)",
            "CREATE VIEW totals AS SELECT * FROM calls",
            "SELECT * FROM query('SELECT * FROM calls')",
            "INSERT INTO totals SELECT * FROM calls ON CONFLICT DO UPDATE SET n = (SELECT 1 FROM other)",
            "EXECUTE refresh",
            "SELECT $1",
            "SELECT * FROM calls WHERE",
        ] {
            assert!(lineage(sql).is_err(), "{sql}");
        }
        assert!(
            lineage("SELECT 1; UPDATE totals SET n = 1")
                .is_err_and(|error| error.starts_with("statement 2:"))
        );
    }
}
