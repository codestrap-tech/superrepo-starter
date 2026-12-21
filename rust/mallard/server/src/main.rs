use anyhow::Context;
use clap::Parser;
use mallard_server::{config, extensions, load, query, telemetry};

#[derive(Parser)]
#[command(version, about)]
enum Mode {
    #[command(about = "Read-only HTTP API, MCP and Flight SQL. Holds no cloud keys.")]
    Query,
    #[command(about = "Runs transforms, writes the lake, copies to Basin and Glue.")]
    Load,
    #[command(
        about = "Uploads the lake's Parquet files and the Postgres dumps to the backup bucket, hourly."
    )]
    Backup {
        #[arg(long, help = "The folder the nightly dumps land in.")]
        dumps: std::path::PathBuf,
    },
    #[command(
        about = "Checks bundled ICU time zones and loads each external DuckDB extension from MALLARD_DUCKDB_EXTENSION_DIRECTORY with autoloading off. The image build runs it."
    )]
    CheckExtensions,
    Validate(mallard_transforms::validate::Validate),
}

impl Mode {
    fn service_name(&self) -> &'static str {
        match self {
            Mode::Query => "mallard-query",
            Mode::Load => "mallard-load",
            Mode::Backup { .. } => "mallard-backup",
            Mode::CheckExtensions | Mode::Validate(_) => "mallard-check",
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mode = Mode::parse();
    if let Mode::Validate(options) = mode {
        return options.run().await;
    }
    if let Mode::CheckExtensions = mode {
        let dir = std::env::var_os("MALLARD_DUCKDB_EXTENSION_DIRECTORY")
            .context("MALLARD_DUCKDB_EXTENSION_DIRECTORY is not set")?;
        return extensions::check(std::path::Path::new(&dir));
    }
    let config = config::Config::from_env()?;
    let _telemetry = telemetry::init(&config, mode.service_name())?;
    match mode {
        Mode::Query => query::serve(config).await,
        Mode::Load => load::run(config).await,
        Mode::Backup { dumps } => load::backup::run(config, &dumps).await,
        Mode::CheckExtensions | Mode::Validate(_) => {
            unreachable!("handled before the config is read")
        }
    }
}
