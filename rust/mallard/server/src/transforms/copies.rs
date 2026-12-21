use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub struct CopyGroup {
    pub schema: String,
    pub target: CopyTarget,
    pub keys: BTreeMap<String, Vec<String>>,
    pub location: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "to", rename_all = "lowercase", deny_unknown_fields)]
pub enum CopyTarget {
    Basin {
        #[serde(default)]
        target: Option<String>,
        namespace: String,
        tables: Vec<String>,
    },
    Glue {
        database: String,
        tables: Vec<String>,
    },
}

impl CopyTarget {
    pub fn name(&self) -> String {
        match self {
            CopyTarget::Basin {
                target: None,
                namespace,
                ..
            } => format!("basin:{namespace}"),
            CopyTarget::Basin {
                target: Some(target),
                namespace,
                ..
            } => format!("basin:{target}:{namespace}"),
            CopyTarget::Glue { database, .. } => format!("glue:{database}"),
        }
    }

    pub fn tables(&self) -> &[String] {
        match self {
            CopyTarget::Basin { tables, .. } | CopyTarget::Glue { tables, .. } => tables,
        }
    }
}
