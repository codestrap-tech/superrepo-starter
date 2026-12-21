use std::collections::{BTreeMap, BTreeSet, HashMap};

use mallard_protocol::transforms::{Run, TransformSummary};
use mallard_sql::policy::check_table_access;
use sqlx::PgConnection;

use super::read::{self, Stored};
use crate::{
    api::{ApiError, Caller, Scope},
    transforms::{Definition, blockers, order},
};

pub struct View {
    stored: Vec<Stored>,
    hidden: BTreeSet<String>,
    blockers: BTreeMap<String, Vec<String>>,
    active: HashMap<String, Run>,
    last: HashMap<String, Run>,
}

impl View {
    pub async fn load(conn: &mut PgConnection, caller: &Caller) -> anyhow::Result<Self> {
        let stored = read::definitions(&mut *conn).await?;
        let (active, last) = if caller.require(Scope::Run).is_ok() {
            read::current_runs(conn).await?
        } else {
            Default::default()
        };
        let definitions: Vec<Definition> = stored.iter().map(|s| s.definition.0.clone()).collect();
        let failed: BTreeSet<String> = stored
            .iter()
            .filter(|s| s.failures > 0)
            .map(|s| s.definition.id())
            .collect();
        Ok(Self {
            hidden: hidden(&definitions, caller.denied_schemas())?,
            blockers: blockers(&definitions, &failed)?,
            stored,
            active,
            last,
        })
    }

    pub fn visible(&self) -> impl Iterator<Item = &Stored> {
        self.stored.iter().filter(|s| {
            s.definition
                .outputs
                .iter()
                .all(|name| !self.hidden.contains(name))
        })
    }

    pub fn find(&self, id: &str) -> Result<&Stored, ApiError> {
        self.visible()
            .find(|s| s.definition.id() == id)
            .ok_or_else(|| {
                ApiError::NotFound(format!(
                    "Transform {id} was not found. Check its project/name with GET /transforms."
                ))
            })
    }

    pub fn blocked_by(&self, id: &str) -> &[String] {
        self.blockers.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn summary(&self, stored: &Stored) -> TransformSummary {
        let definition = &stored.definition.0;
        let spec = &definition.spec;
        let id = definition.id();
        TransformSummary {
            project: spec.project.clone(),
            name: spec.name.clone(),
            version: stored.version,
            lake_schema: spec.lake_schema.clone(),
            source: spec.source.clone(),
            reads: definition.reads.clone(),
            outputs: definition.outputs.clone(),
            schedule: spec.schedule.clone(),
            next_run_at: stored.next_run_at,
            last_success_at: stored.last_success_at,
            warning: stored.warning,
            blocked_by: self.blocked_by(&id).to_vec(),
            consecutive_failures: stored.failures,
            active_run: self.active.get(&id).cloned(),
            last_run: self.last.get(&id).cloned(),
        }
    }
}

pub fn hidden(definitions: &[Definition], denied: &[String]) -> anyhow::Result<BTreeSet<String>> {
    let mut hidden = BTreeSet::new();
    if denied.is_empty() {
        return Ok(hidden);
    }
    let refused = |table: &str| {
        let (schema, name) = table.split_once('.').unwrap_or(("main", table));
        check_table_access(Some("lake"), Some(schema), name, denied).is_err()
    };
    for definition in order(definitions)? {
        if definition.outputs.iter().any(|name| refused(name))
            || definition
                .reads
                .iter()
                .any(|table| refused(table) || hidden.contains(table))
        {
            hidden.extend(definition.outputs.iter().cloned());
        }
    }
    Ok(hidden)
}
