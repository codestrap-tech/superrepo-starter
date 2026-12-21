#[cfg(feature = "duckdb-file")]
pub mod duckdb_file;
pub mod foundry;
pub mod lake;
mod rows;

pub use rows::{Limited, sql_type};

use std::{fmt, path::PathBuf};

use anyhow::Result;
use arrow_array::RecordBatch;
use arrow_schema::SchemaRef;
use mallard_protocol::SqlRequest;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(feature = "duckdb-file")]
use duckdb_file::DuckDbFile;
use foundry::Foundry;
use lake::Lake;

pub(crate) const ARROW_LIMIT: usize = 80 << 20;

#[derive(Clone)]
pub enum Source {
    Lake(Lake),
    #[cfg(feature = "duckdb-file")]
    DuckDbFile(DuckDbFile),
    Foundry(Foundry),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Location {
    Lake(String),
    DuckDbFile(PathBuf),
    Foundry(String),
}

impl Location {
    pub fn name(&self) -> String {
        match self {
            Self::Lake(url) => lake::name_for(url),
            Self::DuckDbFile(path) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            Self::Foundry(_) => "Foundry".into(),
        }
    }

    pub fn address(&self) -> String {
        match self {
            Self::Lake(url) | Self::Foundry(url) => url.clone(),
            Self::DuckDbFile(path) => path.display().to_string(),
        }
    }

    pub fn is_lake(&self) -> bool {
        matches!(self, Self::Lake(_))
    }
}

impl Source {
    pub fn location(&self) -> Location {
        match self {
            Self::Lake(lake) => Location::Lake(lake.base().to_owned()),
            #[cfg(feature = "duckdb-file")]
            Self::DuckDbFile(file) => Location::DuckDbFile(file.path().to_owned()),
            Self::Foundry(foundry) => Location::Foundry(foundry.base().to_owned()),
        }
    }

    pub fn database(&self) -> Result<String> {
        match self {
            Self::Lake(_) => Ok("lake".into()),
            #[cfg(feature = "duckdb-file")]
            Self::DuckDbFile(file) => file.database(),
            Self::Foundry(_) => Ok("foundry".into()),
        }
    }

    pub async fn check(&self) -> Result<()> {
        match self {
            Self::Lake(lake) => lake.check().await,
            #[cfg(feature = "duckdb-file")]
            Self::DuckDbFile(file) => file.check().await,
            Self::Foundry(foundry) => foundry.check().await,
        }
    }

    pub async fn query(&self, request: SqlRequest) -> Result<Reply> {
        match self {
            Self::Lake(lake) => lake.arrow(request).await,
            #[cfg(feature = "duckdb-file")]
            Self::DuckDbFile(file) => file.query(request).await,
            Self::Foundry(foundry) => foundry.query(request).await,
        }
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_id: Option<Uuid>,
    pub cached: bool,
    pub truncated: bool,
}

pub struct Reply {
    pub meta: ReadMeta,
    pub schema: SchemaRef,
    pub batches: Vec<RecordBatch>,
}

#[derive(Debug, Clone)]
pub struct Refused {
    pub status: u16,
    pub message: String,
    pub position: Option<usize>,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}
