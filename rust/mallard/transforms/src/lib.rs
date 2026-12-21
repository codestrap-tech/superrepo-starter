pub mod duckdb_shared;
pub mod load;
mod sql_check;
pub mod validate;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, ensure};
use duckdb::Connection;
use mallard_protocol::transforms::{Check, CreateTransform, Schedule};
use mallard_sql::lineage::{self, Lineage};
use serde::{Deserialize, Serialize};

use sql_check::SqlCheck;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Definition {
    pub spec: CreateTransform,
    pub outputs: Vec<String>,
    pub reads: Vec<String>,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

pub fn check_failed(conn: &Connection, check: &Check) -> anyhow::Result<bool> {
    let sql = check.sql.trim().trim_end_matches(';');
    conn.prepare(sql)
        .and_then(|mut statement| statement.exists([]))
        .with_context(|| format!("Check {}", check.name))
}

fn analyze(conn: &Connection, sql: &str) -> anyhow::Result<Lineage> {
    lineage::strict(sql, |probe| {
        conn.query_row("SELECT json_serialize_sql(?)", [probe], |row| row.get(0))
            .ok()
    })
    .map_err(anyhow::Error::msg)
}

fn table(schema: &str, name: &str) -> anyhow::Result<String> {
    let lower = name.to_ascii_lowercase();
    let mut parts = lower.rsplit('.');
    let table = parts.next().unwrap_or_default();
    let schema = parts.next().unwrap_or(schema);
    ensure!(
        parts.next().is_none_or(|p| p == "lake") && parts.next().is_none(),
        "Expected a lake table"
    );
    check_lake_schema(schema)?;
    check_lake_schema(table)?;
    Ok(format!("{schema}.{table}"))
}

fn file_input(name: &str) -> bool {
    name.eq_ignore_ascii_case("batch_files")
        || name.eq_ignore_ascii_case("temp.main.batch_files")
        || name.ends_with("()")
}

impl Definition {
    pub fn id(&self) -> String {
        format!("{}/{}", self.spec.project, self.spec.name)
    }
    pub fn build(conn: &Connection, spec: CreateTransform) -> anyhow::Result<Self> {
        ensure!(
            valid_name(&spec.project) && valid_name(&spec.name),
            "Invalid project or transform name"
        );
        check_lake_schema(&spec.lake_schema)?;
        let validator = SqlCheck::open()?;
        validator.script("transform", &spec.sql)?;
        let effect = analyze(conn, &spec.sql)?;
        let qualified = |n: &String| table(&spec.lake_schema, n);
        let outputs = effect
            .writes
            .iter()
            .map(qualified)
            .collect::<anyhow::Result<BTreeSet<_>>>()?;
        ensure!(
            !outputs.is_empty(),
            "A transform must write at least one persistent table"
        );
        ensure!(
            outputs
                .iter()
                .all(|name| name.starts_with(&format!("{}.", spec.lake_schema))),
            "Every output must be in the transform schema"
        );
        for view in &effect.views {
            let name = qualified(view)?;
            ensure!(
                name.starts_with(&format!("{}.", spec.lake_schema)) && !outputs.contains(&name),
                "A setup view must be distinct from output tables and in the transform schema"
            );
        }
        let load = effect.reads.iter().any(|n| file_input(n));
        ensure!(
            load == spec.source.is_some(),
            "File reads require a configured load source"
        );
        if let Some(source) = &spec.source {
            use mallard_protocol::transforms::SourceKind;
            ensure!(valid_name(&source.connection), "Invalid connection name");
            match source.kind {
                SourceKind::Local => ensure!(
                    source.account_id.is_none(),
                    "A local source has no accountId"
                ),
                SourceKind::R2 => ensure!(
                    source.account_id.as_ref().is_some_and(
                        |id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
                    ),
                    "An R2 source requires a 32-digit hexadecimal accountId"
                ),
            }
            ensure!(
                source.batch_files > 0 && !source.bucket.is_empty() && !source.prefixes.is_empty(),
                "Provide a bucket, prefixes and a positive batch size"
            );
            for prefix in &source.prefixes {
                check_prefix(prefix)?;
            }
        }
        let mut reads = effect
            .reads
            .iter()
            .filter(|n| !file_input(n))
            .map(qualified)
            .collect::<anyhow::Result<BTreeSet<_>>>()?;
        let mut names = BTreeSet::new();
        for check in &spec.checks {
            ensure!(
                valid_name(&check.name) && names.insert(&check.name),
                "Invalid or duplicate check name"
            );
            validator.select(&check.name, &check.sql)?;
            for name in &analyze(conn, &check.sql)?.reads {
                if effect
                    .temporary
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(name))
                    || (load && name.eq_ignore_ascii_case("batch_files"))
                {
                    continue;
                }
                ensure!(
                    !file_input(name),
                    "Checks must read staged or committed tables"
                );
                reads.insert(qualified(name)?);
            }
        }
        reads.retain(|t| !outputs.contains(t));
        ensure!(
            !load || reads.is_empty(),
            "Land files in a raw table before joining lake tables"
        );
        ensure!(
            spec.schedule != Schedule::After || !reads.is_empty(),
            "After requires an input table"
        );
        ensure!(
            !matches!(spec.schedule, Schedule::Every { seconds: 0 }),
            "The interval must be positive"
        );
        Ok(Self {
            spec,
            outputs: outputs.into_iter().collect(),
            reads: reads.into_iter().collect(),
        })
    }
}

pub fn order<'a>(
    definitions: impl IntoIterator<Item = &'a Definition>,
) -> anyhow::Result<Vec<&'a Definition>> {
    let mut remaining = BTreeMap::new();
    let mut names = BTreeSet::new();
    for def in definitions {
        ensure!(names.insert(def.id()), "Duplicate transform name");
        for output in &def.outputs {
            ensure!(
                remaining.insert(output, def).is_none(),
                "Multiple writers for {output}"
            );
        }
    }
    let mut result = Vec::new();
    while !remaining.is_empty() {
        let ready = remaining
            .values()
            .find(|d| d.reads.iter().all(|t| !remaining.contains_key(t)))
            .copied()
            .context("Transform dependencies form a cycle")?;
        for output in &ready.outputs {
            remaining.remove(output);
        }
        result.push(ready);
    }
    Ok(result)
}

pub(crate) fn check_lake_schema(schema: &str) -> anyhow::Result<()> {
    let mut chars = schema.chars();
    ensure!(
        chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
        "lakeSchema {schema:?} is not a valid schema name. Use lower-case letters, digits \
            and underscores, starting with a letter or underscore."
    );
    Ok(())
}

pub(crate) fn check_prefix(prefix: &str) -> anyhow::Result<()> {
    let mut rest = prefix;
    while let Some(start) = rest.find('{') {
        ensure!(
            !rest[..start].contains('}'),
            "Unmatched closing brace in {prefix}"
        );
        let end = rest[start..]
            .find('}')
            .map(|e| start + e)
            .with_context(|| {
                format!(
                    "Unclosed placeholder in {prefix}. Close the placeholder with a right brace."
                )
            })?;
        let name = &rest[start + 1..end];
        ensure!(
            matches!(name, "yyyy" | "mm" | "dd"),
            "unknown placeholder {{{name}}} in {prefix}; use {{yyyy}}, {{mm}} and {{dd}}"
        );
        rest = &rest[end + 1..];
    }
    ensure!(
        !std::path::Path::new(prefix).is_absolute() && !rest.contains('}'),
        "prefix {prefix} must be relative to the bucket and have balanced braces"
    );
    Ok(())
}
