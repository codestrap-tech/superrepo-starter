use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use mallard_protocol::transforms::{Check, CreateTransform, Schedule, Severity, Source};
use serde::Deserialize;

use crate::valid_name;
use schemars::JsonSchema;

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(title = "Mallard transform")]
struct Manifest {
    #[serde(rename = "$schema")]
    _schema: Option<String>,
    #[schemars(regex(pattern = r"^[a-z_][a-z0-9_]*$"))]
    lake_schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Source")]
    source: Option<Source>,
    schedule: Schedule,
    checks: Vec<CheckFile>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CheckFile {
    #[schemars(regex(pattern = r"^[a-zA-Z0-9_-]{1,128}$"))]
    name: String,
    severity: Severity,
}

pub fn schema() -> schemars::Schema {
    use schemars::transform::{RestrictFormats, Transform};
    let mut schema = schemars::schema_for!(Manifest);
    RestrictFormats::default().transform(&mut schema);
    schema
}

fn sample_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    for path in entries(root)? {
        if path.is_dir() {
            files.extend(sample_files(&path)?);
        } else {
            ensure!(
                path.is_file(),
                "Expected a regular sample: {}",
                path.display()
            );
            files.push(path);
        }
    }
    Ok(files)
}

fn entries(path: &Path) -> Result<Vec<PathBuf>> {
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "{} must be a directory",
        path.display()
    );
    let mut paths = Vec::new();
    for entry in fs::read_dir(path)? {
        let item = entry?;
        ensure!(
            !item.file_type()?.is_symlink(),
            "Unexpected symlink: {}",
            item.path().display()
        );
        paths.push(item.path());
    }
    paths.sort();
    Ok(paths)
}

fn text(file: &Path) -> Result<String> {
    ensure!(
        file.is_file() && !file.is_symlink(),
        "Expected a regular file: {}",
        file.display()
    );
    fs::read_to_string(file).with_context(|| format!("Read {}", file.display()))
}

pub(super) fn discover(root: &Path) -> Result<Vec<PathBuf>> {
    let mut folders = Vec::new();
    for project in entries(root)? {
        if !project.is_dir() {
            continue;
        }
        for dir in entries(&project)? {
            if dir.is_dir()
                && (dir.join("transform.json").try_exists()?
                    || dir.join("transform.sql").try_exists()?)
            {
                folders.push(dir);
            }
        }
    }
    ensure!(
        !folders.is_empty(),
        "No <project>/<name>/transform.json found under {}",
        root.display()
    );
    Ok(folders)
}

pub fn load(dir: &Path) -> Result<(CreateTransform, Vec<PathBuf>)> {
    let file = dir.join("transform.json");
    let m: Manifest = serde_json::from_str(&text(&file)?).context("Invalid transform.json")?;
    let mut checks = Vec::new();
    let check_dir = dir.join("checks");
    let mut files: BTreeSet<_> = if check_dir.try_exists()? {
        entries(&check_dir)?.into_iter().collect()
    } else {
        BTreeSet::new()
    };
    for CheckFile { name, severity } in m.checks {
        ensure!(valid_name(&name), "Invalid check name");
        let path = check_dir.join(format!("{name}.sql"));
        ensure!(files.remove(&path), "Missing or duplicate check {name}");
        checks.push(Check {
            name,
            severity,
            sql: text(&path)?,
        });
    }
    ensure!(files.is_empty(), "Unlisted check files: {files:?}");
    let source = m.source;
    let sample_dir = dir.join("samples");
    let samples = if sample_dir.try_exists()? {
        sample_files(&sample_dir)?
    } else {
        vec![]
    };
    ensure!(
        source.is_some() || samples.is_empty(),
        "Only a file load takes samples"
    );
    let segment = |path: &Path| {
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned()
    };
    let spec = CreateTransform {
        project: segment(dir.parent().context("Missing project")?),
        name: segment(dir),
        lake_schema: m.lake_schema,
        schedule: m.schedule,
        source,
        checks,
        sql: text(&dir.join("transform.sql"))?,
    };
    Ok((spec, samples))
}
