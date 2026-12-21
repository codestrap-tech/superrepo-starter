use std::path::PathBuf;

use anyhow::Result;
use mallard_bill::{mcp::Server, place::Place};
use mallard_sources::lake::Lake;
use rmcp::ServiceExt;
use uuid::Uuid;

pub async fn serve(api: Lake, existing: Option<Uuid>, journey_file: Option<PathBuf>) -> Result<()> {
    Server::stdio(Place::Lake(api), existing, journey_file)
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
