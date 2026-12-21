mod folder;
pub use folder::{load, schema};

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use duckdb::Connection;
use mallard_protocol::transforms::Severity;
use time::OffsetDateTime;

use crate::{
    Definition, check_failed,
    duckdb_shared::{ident, offline_config, quote},
    load::{Sources, r2_source::SourceFile, source_batch},
    order,
};

#[derive(clap::Args)]
#[command(about = "Validate transform folders and run sample data in an isolated DuckDB lake.")]
pub struct Validate {
    #[arg(default_value = "mallard", value_name = "DIRECTORY")]
    directory: PathBuf,
    #[arg(
        long,
        help = "Also list each configured prefix and test a bounded read with loader credentials."
    )]
    sources: bool,
    #[arg(
        long,
        help = "Run the same samples and assertions a second time without resetting tables."
    )]
    repeat: bool,
}

impl Validate {
    pub async fn run(self) -> Result<()> {
        self.validate().await.map(|_| ())
    }

    pub async fn validate(&self) -> Result<Vec<Definition>> {
        let dirs = folder::discover(&self.directory)?;
        let mut defs = Vec::new();
        let mut inputs = BTreeMap::new();
        let staging = tempfile::tempdir()?;
        let root = staging.path().canonicalize()?;
        let lake = Connection::open_in_memory_with_flags(offline_config(None)?)?;
        lake.execute_batch(&format!(
            "ATTACH ':memory:' AS lake;
             SET allowed_directories = [{}];
             SET enable_external_access = false;
             SET allow_community_extensions = false;
             SET lock_configuration = true;",
            quote(&format!("{}/", root.display()))
        ))?;
        for dir in dirs {
            let (spec, samples) = folder::load(&dir).with_context(|| dir.display().to_string())?;
            let def = Definition::build(&lake, spec).with_context(|| dir.display().to_string())?;
            if def.spec.source.is_some() {
                ensure!(
                    !samples.is_empty(),
                    "{}: add at least one file under samples/ to test the load",
                    def.id()
                );
                let files = stage(&root.join(def.id()), &dir.join("samples"), &samples)?;
                inputs.insert(def.id(), files);
            }
            defs.push(def);
        }
        let ordered = order(defs.iter())?;
        for pass in 1..=if self.repeat { 2 } else { 1 } {
            for def in &ordered {
                let id = def.id();
                let files = inputs.get(&id).map_or(&[][..], |files| files.as_slice());
                replay(&lake, def, files).with_context(|| format!("{id} pass {pass}"))?;
                println!(
                    "{id} pass {pass}: SQL ran on {} sample file(s), {} check(s)",
                    files.len(),
                    def.spec.checks.len()
                );
            }
        }
        if !inputs.is_empty() {
            if self.sources {
                let sources = Sources::from_env()?;
                for def in &ordered {
                    if let Some(source) = &def.spec.source {
                        let id = def.id();
                        let count = sources
                            .validate_source(source)
                            .await
                            .with_context(|| format!("{id} source"))?;
                        println!("{id}: listed and read from {count} prefix(es)");
                    }
                }
            } else {
                println!("Live access not tested. Use --sources with the loader configuration.");
            }
        }
        Ok(ordered.into_iter().cloned().collect())
    }
}

fn stage(dir: &Path, source: &Path, samples: &[PathBuf]) -> Result<Vec<SourceFile>> {
    fs::create_dir_all(dir)?;
    samples
        .iter()
        .map(|path| {
            let key = path
                .strip_prefix(source)?
                .to_str()
                .context("Invalid sample name")?;
            let copy = dir.join(key);
            fs::create_dir_all(copy.parent().context("Invalid sample directory")?)?;
            let bytes = fs::copy(path, &copy)?;
            Ok(SourceFile {
                uri: copy.display().to_string(),
                key: key.into(),
                etag: blake3::Hasher::new()
                    .update_reader(fs::File::open(&copy)?)?
                    .finalize()
                    .to_hex()
                    .to_string(),
                bytes,
                modified_at: OffsetDateTime::from(fs::metadata(path)?.modified()?),
            })
        })
        .collect()
}

fn replay(lake: &Connection, def: &Definition, files: &[SourceFile]) -> Result<()> {
    let session = lake.try_clone()?;
    let schema = ident(&def.spec.lake_schema);
    session.execute_batch(&format!(
        "CREATE SCHEMA IF NOT EXISTS lake.{schema}; USE lake.{schema};"
    ))?;
    let size = def.spec.source.as_ref().map_or(1, |s| s.batch_files);
    if files.is_empty() {
        run_batch(&session, def, &[])?;
    } else {
        for batch in files.chunks(size) {
            run_batch(&session, def, batch)?;
        }
    }
    Ok(())
}

fn run_batch(conn: &Connection, def: &Definition, files: &[SourceFile]) -> Result<()> {
    if !files.is_empty() {
        source_batch::fill(conn, files)?;
    }
    conn.execute_batch("BEGIN")?;
    conn.execute_batch(&def.spec.sql)?;
    for check in &def.spec.checks {
        if check_failed(conn, check)? {
            match check.severity {
                Severity::Error => anyhow::bail!("Check {} returned rows", check.name),
                Severity::Warn => {
                    eprintln!("Warning: {} check {} returned rows", def.id(), check.name)
                }
            }
        }
    }
    for output in &def.outputs {
        let (_, table) = output.split_once('.').context("Unqualified output")?;
        conn.prepare(&format!(
            "SELECT * FROM lake.{}.{} LIMIT 0",
            ident(&def.spec.lake_schema),
            ident(table)
        ))
        .with_context(|| format!("Missing output {output}"))?;
    }
    conn.execute_batch("COMMIT")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_sample_project_replays_without_duplicate_ids() {
        let defs = Validate {
            directory: Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-support/mallard"),
            repeat: true,
            sources: false,
        }
        .validate()
        .await
        .unwrap();
        assert_eq!(defs[0].outputs, ["main.receipts", "main.sample_calls"]);
    }
}
