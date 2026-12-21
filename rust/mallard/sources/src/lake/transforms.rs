use anyhow::{Context as _, Result, ensure};
use mallard_protocol::{
    SqlResponse,
    transforms::{
        ApplyTransforms, CreateTransform, EditTransform, Graph, PlannedTransform, Run, RunDetail,
        RunPage, SetSchedule, SetSeverity, Transform,
    },
};
use reqwest::Method;
use uuid::Uuid;

use super::Lake;

impl Lake {
    pub async fn plan_transforms(
        &self,
        specs: &[CreateTransform],
    ) -> Result<Vec<PlannedTransform>> {
        self.json(self.request(Method::POST, "transforms/plan").json(specs))
            .await
    }

    pub async fn apply_transforms(
        &self,
        request: &ApplyTransforms,
    ) -> Result<Vec<PlannedTransform>> {
        self.json(self.request(Method::PUT, "transforms").json(request))
            .await
    }

    pub async fn transforms(&self) -> Result<Graph> {
        self.json(self.request(Method::GET, "transforms")).await
    }

    pub async fn transform(&self, id: &str) -> Result<Transform> {
        self.json(self.request(Method::GET, &path(id)?)).await
    }

    pub async fn create_transform(&self, body: &CreateTransform) -> Result<Transform> {
        segment(&body.project)?;
        segment(&body.name)?;
        self.json(self.request(Method::POST, "transforms").json(body))
            .await
    }

    pub async fn edit_transform(&self, id: &str, body: &EditTransform) -> Result<Transform> {
        self.json(self.request(Method::PATCH, &path(id)?).json(body))
            .await
    }

    pub async fn set_schedule(&self, id: &str, body: &SetSchedule) -> Result<Transform> {
        let path = format!("{}/schedule", path(id)?);
        self.json(self.request(Method::PUT, &path).json(body)).await
    }

    pub async fn set_severity(
        &self,
        id: &str,
        check: &str,
        body: &SetSeverity,
    ) -> Result<Transform> {
        let path = format!("{}/checks/{}/severity", path(id)?, segment(check)?);
        self.json(self.request(Method::PUT, &path).json(body)).await
    }

    pub async fn run_transform(&self, id: &str) -> Result<Run> {
        let path = format!("{}/runs", path(id)?);
        self.json(self.request(Method::POST, &path)).await
    }

    pub async fn transform_runs(&self, id: &str, cursor: Option<Uuid>) -> Result<RunPage> {
        let mut path = format!("{}/runs", path(id)?);
        if let Some(cursor) = cursor {
            path.push_str(&format!("?cursor={cursor}"));
        }
        self.json(self.request(Method::GET, &path)).await
    }

    pub async fn transform_run(&self, id: &str, run: Uuid) -> Result<RunDetail> {
        let path = format!("{}/runs/{run}", path(id)?);
        self.json(self.request(Method::GET, &path)).await
    }

    pub async fn preview_transform(&self, id: &str, output: &str) -> Result<SqlResponse> {
        let (schema, table) = output
            .split_once('.')
            .context("Select a schema.table output.")?;
        let path = format!(
            "{}/preview?output={}.{}",
            path(id)?,
            segment(schema)?,
            segment(table)?
        );
        self.json(self.request(Method::GET, &path)).await
    }
}

fn path(id: &str) -> Result<String> {
    let (project, name) = id
        .split_once('/')
        .context("Name the transform as project/name.")?;
    Ok(format!(
        "transforms/{}/{}",
        segment(project)?,
        segment(name)?
    ))
}

fn segment(part: &str) -> Result<&str> {
    ensure!(
        !part.is_empty()
            && part.len() <= 128
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'),
        "Transform projects, names and checks use letters, digits, _ or -, up to 128 characters."
    );
    Ok(part)
}
