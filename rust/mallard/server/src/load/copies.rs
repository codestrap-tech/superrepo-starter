use std::{
    collections::{BTreeMap, BTreeSet},
    env,
};

use anyhow::{Context, bail, ensure};
use duckdb::Connection;

use super::Loader;
use crate::transforms::copies::CopyGroup;
use crate::{
    config::Config,
    duckdb_shared::{SnapshotId, ident, offline_config, quote},
    transforms::copies::CopyTarget,
};

#[derive(Default)]
pub struct CopyKeys {
    basin: Option<BasinKey>,
    named_basins: BTreeMap<String, BasinKey>,
    glue: Option<GlueKey>,
}

struct BasinKey {
    account_id: String,
    bucket: String,
    token: String,
}

struct GlueKey {
    account_id: String,
    region: String,
    bucket: String,
    access_key_id: String,
    secret_access_key: String,
}

const BASIN_KEYS: [&str; 3] = ["ACCOUNT_ID", "BUCKET", "TOKEN"];

impl CopyKeys {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_vars(
            env::vars_os()
                .filter_map(|(name, value)| {
                    Some((name.into_string().ok()?, value.into_string().ok()?))
                })
                .collect(),
        )
    }

    fn from_vars(vars: BTreeMap<String, String>) -> anyhow::Result<Self> {
        let group = |names: &[String]| -> anyhow::Result<Option<Vec<String>>> {
            let values: Vec<Option<String>> = names
                .iter()
                .map(|n| vars.get(n).filter(|v| !v.is_empty()).cloned())
                .collect();
            if values.iter().all(Option::is_none) {
                return Ok(None);
            }
            names
                .iter()
                .zip(values)
                .map(|(name, value)| match value {
                    None => bail!("Copy credentials are incomplete. Set {name} with the rest of this target’s \
                        credentials, or unset the whole group to skip this target."),
                    Some(value) => mallard_transforms::load::not_placeholder(name, value),
                })
                .collect::<anyhow::Result<Vec<_>>>()
                .map(Some)
        };
        let basin = |prefix: &str| -> anyhow::Result<Option<BasinKey>> {
            let names = BASIN_KEYS.map(|key| format!("{prefix}{key}"));
            Ok(group(&names)?.map(|v| BasinKey {
                account_id: v[0].clone(),
                bucket: v[1].clone(),
                token: v[2].clone(),
            }))
        };
        let names: BTreeSet<&str> = vars
            .keys()
            .filter_map(|var| {
                let rest = var.strip_prefix("MALLARD_BASIN_")?;
                BASIN_KEYS.iter().find_map(|key| {
                    rest.strip_suffix(key)?
                        .strip_suffix('_')
                        .filter(|name| !name.is_empty())
                })
            })
            .collect();
        let mut named_basins = BTreeMap::new();
        for name in names {
            if let Some(key) = basin(&format!("MALLARD_BASIN_{name}_"))? {
                named_basins.insert(name.to_owned(), key);
            }
        }
        let glue = group(
            &[
                "MALLARD_GLUE_ACCOUNT_ID",
                "MALLARD_GLUE_REGION",
                "MALLARD_GLUE_BUCKET",
                "MALLARD_GLUE_ACCESS_KEY_ID",
                "MALLARD_GLUE_SECRET_ACCESS_KEY",
            ]
            .map(String::from),
        )?
        .map(|v| GlueKey {
            account_id: v[0].clone(),
            region: v[1].clone(),
            bucket: v[2].clone(),
            access_key_id: v[3].clone(),
            secret_access_key: v[4].clone(),
        });
        Ok(Self {
            basin: basin("MALLARD_BASIN_")?,
            named_basins,
            glue,
        })
    }

    fn basin(&self, target: Option<&str>) -> Option<&BasinKey> {
        match target {
            None => self.basin.as_ref(),
            Some(target) => self
                .named_basins
                .get(&target.to_ascii_uppercase().replace('-', "_")),
        }
    }
}

impl CopyGroup {
    pub fn at_snapshot(&self, config: &Config, snapshot: SnapshotId) -> anyhow::Result<Connection> {
        let conn = open(config)?;
        let schema = ident(&self.schema);
        conn.execute_batch(&format!(
            "ATTACH ':memory:' AS lake; CREATE SCHEMA IF NOT EXISTS lake.{schema}"
        ))?;
        for (table, key) in self.tables()? {
            let name = ident(table);
            conn.execute_batch(&format!("CREATE VIEW lake.{schema}.{name} AS SELECT * FROM source_lake.{schema}.{name} AT (VERSION => {snapshot})"))?;
            check_keys(&conn, &self.schema, table, key)?;
        }
        Ok(conn)
    }

    fn tables(&self) -> anyhow::Result<Vec<(&str, &[String])>> {
        self.target
            .tables()
            .iter()
            .map(|table| {
                let key = self.keys.get(table).context("Copy table requires a key")?;
                Ok((table.as_str(), key.as_slice()))
            })
            .collect()
    }
}

fn deliver(
    app: &Loader,
    conn: &Connection,
    group: &CopyGroup,
) -> anyhow::Result<BTreeMap<String, u64>> {
    let target = &group.target;
    let tables = group.tables()?;
    let lake_schema = &group.schema;
    let keys = &app.copy_keys;
    let (schema, atomic, location) = match target {
        CopyTarget::Basin {
            target, namespace, ..
        } => {
            let key = keys.basin(target.as_deref()).expect("checked by run");
            conn.execute(
                "CREATE TEMPORARY SECRET dest_secret (TYPE ICEBERG, TOKEN ?)",
                [&key.token],
            )?;
            conn.execute_batch(&format!(
                "ATTACH {warehouse} AS dest (TYPE ICEBERG, ENDPOINT {endpoint});",
                warehouse = quote(&format!("{}_{}", key.account_id, key.bucket)),
                endpoint = quote(&format!(
                    "https://catalog.cloudflarestorage.com/{}/{}",
                    key.account_id, key.bucket
                )),
            ))
            .context("Cannot open the Basin copy target. Check its endpoint, credentials and catalog permissions")?;
            conn.execute_batch(&format!(
                "CREATE SCHEMA IF NOT EXISTS dest.{};",
                ident(namespace)
            ))?;
            (namespace.clone(), true, None)
        }
        CopyTarget::Glue { database, .. } => {
            let key = keys.glue.as_ref().expect("checked by run");
            conn.execute(
                "CREATE TEMPORARY SECRET dest_secret (TYPE S3, KEY_ID ?, SECRET ?, REGION ?)",
                [&key.access_key_id, &key.secret_access_key, &key.region],
            )?;
            conn.execute_batch(&format!(
                "ATTACH {account} AS dest (TYPE ICEBERG, ENDPOINT_TYPE GLUE, DISABLE_MULTI_TABLE_COMMIT true);",
                account = quote(&key.account_id),
            ))
            .context("Cannot open the Glue copy target. Check the region, credentials and catalog permissions")?;
            let namespace = group.location.as_ref().unwrap_or(database);
            (
                database.clone(),
                false,
                Some(format!("s3://{}/{namespace}", key.bucket)),
            )
        }
    };

    copy_tables(
        conn,
        lake_schema,
        &schema,
        &tables,
        location.as_deref(),
        atomic,
    )
}

fn copy_tables(
    conn: &Connection,
    lake_schema: &str,
    schema: &str,
    tables: &[(&str, &[String])],
    location: Option<&str>,
    atomic: bool,
) -> anyhow::Result<BTreeMap<String, u64>> {
    let present: Vec<String> = conn
        .prepare(
            "SELECT table_name FROM information_schema.tables
             WHERE table_catalog = 'dest' AND table_schema = ?",
        )?
        .query_map([schema], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let missing: Vec<&str> = tables
        .iter()
        .map(|&(table, _)| table)
        .filter(|table| !present.iter().any(|p| p.eq_ignore_ascii_case(table)))
        .collect();
    for &(table, _) in tables {
        if !missing.contains(&table) {
            check_columns(conn, lake_schema, schema, table)?;
        }
    }
    create_missing(conn, lake_schema, schema, &missing, location)?;
    let mut rows = BTreeMap::new();
    if atomic {
        conn.execute_batch("BEGIN TRANSACTION")?;
    }
    let inserted = (|| {
        for (table, key) in tables {
            let sql = insert_missing(conn, lake_schema, schema, table, key)?;
            let count = conn
                .execute(&sql, [])
                .with_context(|| format!("Cannot insert rows into target table {table}. Check its column types and write permissions"))?;
            rows.insert((*table).to_owned(), count as u64);
        }
        if atomic {
            conn.execute_batch("COMMIT")?;
        }
        anyhow::Ok(())
    })();
    if let Err(err) = inserted {
        if atomic {
            let _ = conn.execute_batch("ROLLBACK");
        }
        return Err(err);
    }
    Ok(rows)
}

fn open(config: &Config) -> anyhow::Result<Connection> {
    let conn = Connection::open_in_memory_with_flags(offline_config(
        config.extension_directory.as_deref(),
    )?)?;
    conn.execute_batch(&format!(
        "LOAD ducklake; LOAD postgres;
         SET TimeZone = 'UTC';
         SET threads = {threads};
         SET memory_limit = {memory};
         ATTACH {catalog} AS source_lake (DATA_PATH {data}, METADATA_SCHEMA 'ducklake', READ_ONLY);",
        threads = config.duckdb_threads,
        memory = quote(&config.duckdb_memory_limit),
        catalog = quote(&config.catalog),
        data = quote(&format!("{}/", config.data_path.display())),
    ))
    .context("Cannot open the lake for copying. Check the DuckDB extensions, catalog connection and lake \
        data mount")?;
    Ok(conn)
}

pub fn pinned(
    app: &Loader,
    group: &CopyGroup,
    snapshot: SnapshotId,
) -> anyhow::Result<Option<u64>> {
    let configured = match &group.target {
        CopyTarget::Basin { target, .. } => app.copy_keys.basin(target.as_deref()).is_some(),
        CopyTarget::Glue { .. } => app.copy_keys.glue.is_some(),
    };
    if !configured {
        return Ok(None);
    }
    let conn = group.at_snapshot(&app.config, snapshot)?;
    conn.execute_batch("LOAD httpfs; LOAD iceberg;")?;
    Ok(Some(deliver(app, &conn, group)?.values().sum()))
}

fn create_missing(
    conn: &Connection,
    lake_schema: &str,
    schema: &str,
    tables: &[&str],
    location: Option<&str>,
) -> anyhow::Result<()> {
    for &table in tables {
        let definition: Vec<String> = columns(conn, lake_schema, table)?
            .into_iter()
            .map(|(name, kind)| {
                format!(
                    "{} {}",
                    ident(&name),
                    if kind == "JSON" { "VARCHAR" } else { &kind }
                )
            })
            .collect();
        let with = location.map_or(String::new(), |l| {
            format!(" WITH ('location' = {})", quote(&format!("{l}/{table}")))
        });
        conn.execute_batch(&format!(
            "CREATE TABLE dest.{}.{} ({}){with};",
            ident(schema),
            ident(table),
            definition.join(", ")
        ))
        .with_context(|| format!("Cannot create {table} in the copy target. Check namespace and table creation permissions"))?;
    }
    Ok(())
}

fn check_keys(
    conn: &Connection,
    lake_schema: &str,
    table: &str,
    key: &[String],
) -> anyhow::Result<()> {
    let any_null: Vec<String> = key
        .iter()
        .map(|k| format!("{} IS NULL", ident(k)))
        .collect();
    let nulls: i64 = conn
        .query_row(
            &format!(
                "SELECT count(*) FROM lake.{}.{} WHERE {}",
                ident(lake_schema),
                ident(table),
                any_null.join(" OR ")
            ),
            [],
            |row| row.get(0),
        )
        .with_context(|| format!("Cannot read the copy keys of {table}. Check the copy keys against the source table columns"))?;
    ensure!(
        nulls == 0,
        "Copy failed because {table} contains NULL values in its key ({}). Fix the affected rows \
            ({nulls}) before the next load.",
        key.join(", ")
    );
    Ok(())
}

fn check_columns(
    conn: &Connection,
    lake_schema: &str,
    schema: &str,
    table: &str,
) -> anyhow::Result<()> {
    let present: Vec<String> = conn
        .prepare(&format!("DESCRIBE dest.{}.{}", ident(schema), ident(table)))?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let missing: Vec<String> = columns(conn, lake_schema, table)?
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| !present.iter().any(|p| p.eq_ignore_ascii_case(name)))
        .collect();
    ensure!(
        missing.is_empty(),
        "Copy failed. The target table {table} is missing columns {}. Add them to the target with \
            matching types before the next load.",
        missing.join(", ")
    );
    Ok(())
}

fn insert_missing(
    conn: &Connection,
    lake_schema: &str,
    schema: &str,
    table: &str,
    key: &[String],
) -> anyhow::Result<String> {
    let select: Vec<String> = columns(conn, lake_schema, table)?
        .into_iter()
        .map(|(name, kind)| {
            if kind == "JSON" {
                format!("CAST(l.{0} AS VARCHAR) AS {0}", ident(&name))
            } else {
                format!("l.{}", ident(&name))
            }
        })
        .collect();
    let matches: Vec<String> = key
        .iter()
        .map(|k| format!("d.{0} = l.{0}", ident(k)))
        .collect();
    Ok(format!(
        "INSERT INTO dest.{schema}.{table} BY NAME
         SELECT {select} FROM lake.{lake_schema}.{table} AS l
         WHERE NOT EXISTS (SELECT 1 FROM dest.{schema}.{table} AS d WHERE {matches})",
        schema = ident(schema),
        lake_schema = ident(lake_schema),
        table = ident(table),
        select = select.join(", "),
        matches = matches.join(" AND "),
    ))
}

fn columns(
    conn: &Connection,
    lake_schema: &str,
    table: &str,
) -> anyhow::Result<Vec<(String, String)>> {
    let columns: Vec<(String, String)> = conn
        .prepare(
            "SELECT column_name, data_type FROM duckdb_columns()
             WHERE database_name = 'lake' AND schema_name = ? AND table_name = ?
             ORDER BY column_index",
        )?
        .query_map([lake_schema, table], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if columns.is_empty() {
        bail!(
            "Cannot copy {table} because the lake has no such table. Check the copy \
                table name and schema SQL."
        );
    }
    Ok(columns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lake_and_target() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "ATTACH ':memory:' AS lake; ATTACH ':memory:' AS dest; CREATE SCHEMA dest.ns;
             CREATE TABLE lake.main.invoices (invoice_id VARCHAR, channel VARCHAR);
             CREATE TABLE lake.main.invoice_events (invoice_id VARCHAR, attempt INTEGER, body JSON);
             INSERT INTO lake.main.invoices VALUES ('g1', 'm1'), ('g2', 'm2');
             INSERT INTO lake.main.invoice_events VALUES
               ('g1', 0, '{\"a\": 1}'), ('g1', 1, '{\"a\": 2}'), ('g2', 0, NULL);",
        )
        .unwrap();
        conn
    }

    fn copy_all(conn: &Connection) -> anyhow::Result<Vec<u64>> {
        let key = ["invoice_id".to_owned()];
        let tables = [
            ("invoice_events", key.as_slice()),
            ("invoices", key.as_slice()),
        ];
        for (table, key) in &tables {
            check_keys(conn, "main", table, key)?;
        }
        let rows = copy_tables(conn, "main", "ns", &tables, None, false)?;
        Ok(tables.iter().map(|(t, _)| rows[*t]).collect())
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn copies_whole_calls_once_json_as_text() {
        let conn = lake_and_target();
        assert_eq!(copy_all(&conn).unwrap(), [3, 2]);
        let kind: String = conn
            .query_row(
                "SELECT data_type FROM duckdb_columns()
                 WHERE database_name = 'dest' AND table_name = 'invoice_events' AND column_name = 'body'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kind, "VARCHAR");
        assert_eq!(copy_all(&conn).unwrap(), [0, 0]);
    }

    #[test]
    fn a_call_the_target_has_keeps_its_version() {
        let conn = lake_and_target();
        copy_all(&conn).unwrap();
        conn.execute_batch(
            "DELETE FROM lake.main.invoice_events WHERE invoice_id = 'g1';
             INSERT INTO lake.main.invoice_events VALUES ('g1', 0, NULL), ('g1', 1, NULL), ('g1', 2, NULL), ('g3', 0, NULL);
             INSERT INTO lake.main.invoices VALUES ('g3', 'm3');",
        )
        .unwrap();
        assert_eq!(
            copy_all(&conn).unwrap(),
            [1, 1],
            "only g3 is new to the target"
        );
        let g1: i64 = conn
            .query_row(
                "SELECT count(*) FROM dest.ns.invoice_events WHERE invoice_id = 'g1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(g1, 2, "the target keeps its own version of g1");
    }

    #[test]
    fn a_null_key_stops_the_copy() {
        let conn = lake_and_target();
        conn.execute_batch("INSERT INTO lake.main.invoices VALUES (NULL, 'm3'), (NULL, 'm4')")
            .unwrap();
        let err = copy_all(&conn).unwrap_err().to_string();
        assert!(
            err.contains(
                "invoices contains NULL values in its key (invoice_id). Fix the affected rows (2)"
            ),
            "{err}"
        );
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM information_schema.tables WHERE table_catalog = 'dest'"
            ),
            0,
            "the target was not touched"
        );
    }

    #[test]
    fn a_new_lake_column_stops_the_copy_until_the_target_has_it() {
        let conn = lake_and_target();
        copy_all(&conn).unwrap();
        conn.execute_batch(
            "ALTER TABLE lake.main.invoices ADD COLUMN cost DOUBLE;
             INSERT INTO lake.main.invoice_events VALUES ('g3', 0, NULL);
             INSERT INTO lake.main.invoices VALUES ('g3', 'm3', 1.5);",
        )
        .unwrap();
        let err = copy_all(&conn).unwrap_err().to_string();
        assert!(
            err.contains("The target table invoices is missing columns cost"),
            "{err}"
        );
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM dest.ns.invoice_events WHERE invoice_id = 'g3'"
            ),
            0,
            "no table was written, not even the one listed first"
        );

        conn.execute_batch("ALTER TABLE dest.ns.invoices ADD COLUMN cost DOUBLE")
            .unwrap();
        assert_eq!(copy_all(&conn).unwrap(), [1, 1]);
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM dest.ns.invoices WHERE cost = 1.5"
            ),
            1
        );
    }

    #[test]
    fn a_refused_copy_creates_no_table() {
        let conn = lake_and_target();
        copy_all(&conn).unwrap();
        conn.execute_batch(
            "DROP TABLE dest.ns.invoice_events;
             ALTER TABLE lake.main.invoices ADD COLUMN cost DOUBLE;",
        )
        .unwrap();
        let err = copy_all(&conn).unwrap_err().to_string();
        assert!(err.contains("is missing columns cost"), "{err}");
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM information_schema.tables
                 WHERE table_catalog = 'dest' AND table_name = 'invoice_events'"
            ),
            0
        );
    }

    #[test]
    fn copies_read_the_pipelines_lake_schema() {
        let conn = lake_and_target();
        conn.execute_batch(
            "CREATE SCHEMA lake.project_b;
             CREATE TABLE lake.project_b.invoices (invoice_id VARCHAR, region VARCHAR);
             INSERT INTO lake.project_b.invoices VALUES ('b1', 'r1');",
        )
        .unwrap();
        let key = ["invoice_id".to_owned()];
        let tables = [("invoices", key.as_slice())];
        check_keys(&conn, "project_b", "invoices", &key).unwrap();
        let rows = copy_tables(&conn, "project_b", "ns", &tables, None, false).unwrap();
        assert_eq!(rows["invoices"], 1);
        let copied: (String, String) = conn
            .query_row(
                "SELECT invoice_id, region FROM dest.ns.invoices",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(copied, ("b1".to_owned(), "r1".to_owned()));

        conn.execute_batch("INSERT INTO lake.main.invoices VALUES (NULL, 'm3')")
            .unwrap();
        check_keys(&conn, "project_b", "invoices", &key).unwrap();
    }

    fn keys(vars: &[(&str, &str)]) -> anyhow::Result<CopyKeys> {
        CopyKeys::from_vars(
            vars.iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        )
    }

    fn bucket<'a>(keys: &'a CopyKeys, target: Option<&str>) -> Option<&'a str> {
        keys.basin(target).map(|key| key.bucket.as_str())
    }

    #[test]
    fn basin_keys_come_from_the_default_and_named_groups() {
        let parsed = keys(&[
            ("MALLARD_BASIN_ACCOUNT_ID", "account-default"),
            ("MALLARD_BASIN_BUCKET", "bucket-default"),
            ("MALLARD_BASIN_TOKEN", "token-default"),
            ("MALLARD_BASIN_EU_ACCOUNT_ID", "account-eu"),
            ("MALLARD_BASIN_EU_BUCKET", "bucket-eu"),
            ("MALLARD_BASIN_EU_TOKEN", "token-eu"),
            ("MALLARD_BASIN_PROJECT_B_ACCOUNT_ID", "account-b"),
            ("MALLARD_BASIN_PROJECT_B_BUCKET", "bucket-b"),
            ("MALLARD_BASIN_PROJECT_B_TOKEN", "token-b"),
        ])
        .unwrap();
        assert_eq!(bucket(&parsed, None), Some("bucket-default"));
        assert_eq!(bucket(&parsed, Some("eu")), Some("bucket-eu"));
        assert_eq!(bucket(&parsed, Some("project_b")), Some("bucket-b"));
        assert_eq!(bucket(&parsed, Some("project-b")), Some("bucket-b"));
        assert_eq!(
            bucket(&parsed, Some("us")),
            None,
            "a target never falls back"
        );

        let parsed = keys(&[
            ("MALLARD_BASIN_EU_ACCOUNT_ID", "account-eu"),
            ("MALLARD_BASIN_EU_BUCKET", "bucket-eu"),
            ("MALLARD_BASIN_EU_TOKEN", "token-eu"),
            ("MALLARD_BASIN_EU_BUCKET_EXTRA", "ignored"),
        ])
        .unwrap();
        assert_eq!(bucket(&parsed, None), None);
        assert_eq!(bucket(&parsed, Some("eu")), Some("bucket-eu"));
    }

    #[test]
    fn refuses_an_incomplete_or_placeholder_basin_group() {
        for (vars, expected) in [
            (
                &[
                    ("MALLARD_BASIN_EU_ACCOUNT_ID", "account-eu"),
                    ("MALLARD_BASIN_EU_BUCKET", "bucket-eu"),
                ][..],
                "Set MALLARD_BASIN_EU_TOKEN with the rest",
            ),
            (
                &[
                    ("MALLARD_BASIN_EU_ACCOUNT_ID", "account-eu"),
                    ("MALLARD_BASIN_EU_BUCKET", "bucket-eu"),
                    ("MALLARD_BASIN_EU_TOKEN", "[secret]"),
                ][..],
                "MALLARD_BASIN_EU_TOKEN contains an ESC placeholder",
            ),
            (
                &[("MALLARD_BASIN_TOKEN", "token-default")][..],
                "Set MALLARD_BASIN_ACCOUNT_ID with the rest",
            ),
        ] {
            let err = keys(vars).err().expect("refused").to_string();
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn basin_targets_with_one_namespace_have_distinct_progress() {
        let basin = |target: Option<&str>| CopyTarget::Basin {
            target: target.map(str::to_owned),
            namespace: "sample".to_owned(),
            tables: vec!["sample_calls".to_owned()],
        };
        let names: Vec<String> = [basin(None), basin(Some("eu")), basin(Some("us"))]
            .iter()
            .map(CopyTarget::name)
            .collect();
        assert_eq!(
            names,
            ["basin:sample", "basin:eu:sample", "basin:us:sample"]
        );
    }

    #[test]
    fn target_names_match_without_case() {
        let conn = lake_and_target();
        conn.execute_batch(
            "CREATE TABLE dest.ns.\"Invoices\" (\"INVOICE_ID\" VARCHAR, \"Channel\" VARCHAR)",
        )
        .unwrap();
        assert_eq!(copy_all(&conn).unwrap(), [3, 2]);
    }
}
