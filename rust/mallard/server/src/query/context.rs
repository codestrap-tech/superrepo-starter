use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};

use axum::body::Bytes;
use duckdb::Connection;
use mallard_protocol::{Catalog, Column, Table};
use moka::future::Cache;
use tokio::sync::Mutex;

use super::{Lake, lake::current_snapshot};
use crate::duckdb_shared::ident;

#[derive(Clone)]
pub struct CatalogCache {
    current: Arc<Mutex<Option<Arc<Snapshot>>>>,
    views: Cache<(i64, Vec<String>), CatalogView>,
}

#[derive(Clone)]
pub struct CatalogView {
    pub catalog: Arc<Catalog>,
    pub json: Bytes,
}

struct Snapshot {
    catalog: Catalog,
    versions: HashMap<(i64, i64), Arc<Table>>,
}

impl CatalogCache {
    pub fn start(lake: Lake) -> Self {
        let cache = Self {
            current: Default::default(),
            views: Cache::builder()
                .max_capacity(16 * 1024 * 1024)
                .weigher(|_, view: &CatalogView| view.json.len().try_into().unwrap_or(u32::MAX))
                .build(),
        };
        let background = cache.clone();
        tokio::spawn(async move {
            loop {
                if let Err(error) = background.refresh(&lake).await {
                    tracing::warn!(%error, "could not refresh the agent catalog");
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        cache
    }

    async fn refresh(&self, lake: &Lake) -> anyhow::Result<Arc<Snapshot>> {
        let snapshot = lake.latest_snapshot().await?;
        let mut current = self.current.clone().lock_owned().await;
        if let Some(catalog) = current
            .as_ref()
            .filter(|c| c.catalog.snapshot_id >= snapshot)
        {
            return Ok(catalog.clone());
        }
        let conn = lake.clone_connection()?;
        tokio::task::spawn_blocking(move || {
            let catalog = Arc::new(read_catalog(conn, current.as_deref())?);
            *current = Some(catalog.clone());
            metrics::counter!("mallard_context_builds_total").increment(1);
            Ok(catalog)
        })
        .await?
    }

    pub async fn view(&self, lake: &Lake, denied: &[String]) -> anyhow::Result<CatalogView> {
        let snapshot = self.refresh(lake).await?;
        let mut denied = denied.to_vec();
        denied.sort_unstable();
        denied.dedup();
        Ok(self
            .views
            .get_with((snapshot.catalog.snapshot_id, denied.clone()), async move {
                let catalog = &snapshot.catalog;
                let visible = Catalog {
                    snapshot_id: catalog.snapshot_id,
                    tables: catalog
                        .tables
                        .iter()
                        .filter(|t| {
                            mallard_sql::policy::check_table_access(
                                Some("lake"),
                                Some(&t.schema),
                                &t.name,
                                &denied,
                            )
                            .is_ok()
                        })
                        .cloned()
                        .collect(),
                };
                CatalogView {
                    json: Bytes::from(
                        serde_json::to_vec(&visible).expect("catalog fields serialize"),
                    ),
                    catalog: Arc::new(visible),
                }
            })
            .await)
    }
}

fn read_catalog(mut conn: Connection, previous: Option<&Snapshot>) -> anyhow::Result<Snapshot> {
    let tx = conn.transaction()?;
    tx.execute_batch("USE lake")?;
    let snapshot_id = current_snapshot(&tx)?;
    let mut tables = BTreeMap::new();
    let mut complete_history = false;
    {
        let mut columns = tx.prepare(include_str!("context.sql"))?;
        let mut rows =
            columns.query([snapshot_id, previous.map_or(-1, |s| s.catalog.snapshot_id)])?;
        while let Some(row) = rows.next()? {
            let schema: String = row.get(0)?;
            let name: String = row.get(1)?;
            let description = row.get(2)?;
            let updated_at = row.get(3)?;
            let version = row.get::<_, Option<i64>>(7)?.zip(row.get(8)?);
            complete_history = row.get(9)?;
            let (_, table) = tables
                .entry((schema.clone(), name.clone()))
                .or_insert_with(|| {
                    (
                        version,
                        Table {
                            schema,
                            name,
                            description,
                            updated_at,
                            row_count: 0,
                            columns: vec![],
                        },
                    )
                });
            table.columns.push(Column {
                name: row.get(4)?,
                data_type: super::result::type_name(row.get(5)?),
                description: row.get(6)?,
                samples: vec![],
            });
        }
    }
    let mut catalog = Catalog {
        snapshot_id,
        tables: Vec::with_capacity(tables.len()),
    };
    tx.commit()?;
    let mut versions = HashMap::with_capacity(tables.len());
    let mut reused = 0;
    for (version, mut table) in tables.into_values() {
        let old = previous
            .filter(|_| complete_history)
            .and_then(|p| p.versions.get(&version?))
            .filter(|old| same_fields(old, &table));
        let (table, scanned) = if let Some(old) = old {
            reused += 1;
            (old.clone(), true)
        } else {
            let scanned = scan_table(&conn, &mut table, snapshot_id)
                .inspect_err(|err| {
                    tracing::warn!(
                        schema = table.schema,
                        table = table.name,
                        error = format!("{err:#}"),
                        "Cannot read a table's row count and samples for the catalog"
                    );
                })
                .is_ok();
            if !scanned {
                table.row_count = 0;
                table.columns.iter_mut().for_each(|c| c.samples.clear());
            }
            (Arc::new(table), scanned)
        };
        if let Some(version) = version.filter(|_| scanned) {
            versions.insert(version, table.clone());
        }
        catalog.tables.push(table);
    }
    metrics::counter!("mallard_context_tables_scanned_total")
        .increment(catalog.tables.len() as u64 - reused);
    metrics::counter!("mallard_context_tables_reused_total").increment(reused);
    Ok(Snapshot { catalog, versions })
}

fn same_fields(old: &Table, new: &Table) -> bool {
    old.schema == new.schema
        && old.name == new.name
        && old.description == new.description
        && old.updated_at == new.updated_at
        && old.columns.len() == new.columns.len()
        && old.columns.iter().zip(&new.columns).all(|(a, b)| {
            a.name == b.name && a.data_type == b.data_type && a.description == b.description
        })
}

fn scan_table(conn: &Connection, table: &mut Table, snapshot_id: i64) -> anyhow::Result<()> {
    let name = format!(
        "lake.{}.{} AT (VERSION => {snapshot_id})",
        ident(&table.schema),
        ident(&table.name)
    );
    let fields: Vec<_> = table
        .columns
        .iter()
        .map(|c| format!("left(TRY_CAST({} AS VARCHAR), 128)", ident(&c.name)))
        .collect();
    let mut sample = conn.prepare(&format!(
        "SELECT (SELECT count(*) FROM {name}), {} FROM {name} LIMIT 32",
        fields.join(",")
    ))?;
    let mut rows = sample.query([])?;
    while let Some(row) = rows.next()? {
        table.row_count = row.get(0)?;
        for (i, col) in table.columns.iter_mut().enumerate() {
            if col.samples.len() < 3
                && let Some(value) = row.get::<_, Option<String>>(i + 1)?
                && !col.samples.contains(&value)
            {
                col.samples.push(value);
            }
        }
    }
    Ok(())
}
