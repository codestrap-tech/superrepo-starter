mod mcp;

use std::{env, io::Write, path::PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use mallard_bill::tools::{self, DEFAULT_ROWS, LABEL, PARTIAL};
use mallard_protocol::SqlRequest;
use mallard_sources::lake::Lake;
use serde_json::Value;
use uuid::Uuid;

#[derive(Parser)]
#[command(name = "mallard", about = "Query the Mallard lake over HTTPS")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Validate(mallard_transforms::validate::Validate),
    #[command(about = "Validate samples and compare transform folders with the live catalog.")]
    Plan(mallard_transforms::validate::Validate),
    #[command(about = "Plan and atomically apply version-checked transform changes.")]
    Apply(mallard_transforms::validate::Validate),
    #[command(about = "Print the JSON Schema for transform.json.")]
    Schema,
    #[command(about = "Print typed JSON rows, or save an Arrow IPC stream.")]
    Query {
        #[arg(long, value_name = "FILE")]
        arrow: Option<PathBuf>,
        #[arg(long, value_parser=clap::value_parser!(u32).range(1..))]
        max_rows: Option<u32>,
        #[arg(long, default_value="[]", value_parser=parse_params, help = "Positional SQL parameters as one JSON array.")]
        params: Params,
        sql: String,
    },
    #[command(about = "Print the current catalog visible to this caller.")]
    Context,
    #[command(about = "Record the answer on MALLARD_JOURNEY with the successful steps it cites.")]
    Answer {
        answer: String,
        #[arg(long = "step", value_name = "ID")]
        steps: Vec<Uuid>,
    },
    Journey {
        #[command(subcommand)]
        action: JourneyCommand,
    },
    #[command(about = "Serve context, query, query_many and answer over MCP stdio.")]
    Mcp {
        #[arg(
            long,
            help = "Connect to an explicitly chosen HTTP server (for example a local Mallard instance)."
        )]
        allow_http: bool,
    },
}

#[derive(Clone)]
struct Params(Vec<Value>);
fn parse_params(s: &str) -> Result<Params, String> {
    serde_json::from_str(s)
        .map(Params)
        .map_err(|e| format!("expected a JSON array: {e}"))
}

#[derive(Subcommand)]
enum JourneyCommand {
    #[command(about = "Print the new journey ID for use as MALLARD_JOURNEY.")]
    Start {
        question: String,
        #[arg(long)]
        agent: Option<String>,
    },
}

fn journey() -> Result<Option<Uuid>> {
    env::var_os("MALLARD_JOURNEY")
        .map(|id| {
            id.to_string_lossy()
                .parse()
                .context("Set MALLARD_JOURNEY to the ID printed by mallard journey start")
        })
        .transpose()
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Command::Validate(options) = cli.command {
        return options.run().await;
    }
    if let Command::Schema = cli.command {
        println!(
            "{}",
            serde_json::to_string_pretty(&mallard_transforms::validate::schema())?
        );
        return Ok(());
    }
    let api = Lake::from_env(matches!(cli.command, Command::Mcp { allow_http: true }))?;
    match cli.command {
        Command::Plan(options) => deploy(&api, options, false).await?,
        Command::Apply(options) => deploy(&api, options, true).await?,
        Command::Schema | Command::Validate(_) => unreachable!("handled before connecting"),
        Command::Journey {
            action: JourneyCommand::Start { question, agent },
        } => println!("{}", api.start_journey(question, agent).await?.id),
        Command::Context => println!("{}", serde_json::to_string(&api.context().await?)?),
        Command::Answer { answer, steps } => {
            let id = journey()?.context("Export MALLARD_JOURNEY before recording an answer")?;
            println!(
                "{}",
                serde_json::to_string(&api.answer(id, answer, steps).await?)?
            );
        }
        Command::Query {
            sql,
            params,
            max_rows,
            arrow: None,
        } => {
            let result = api
                .query(tools::request(
                    sql,
                    params.0,
                    journey()?,
                    max_rows.unwrap_or(DEFAULT_ROWS),
                )?)
                .await?;
            println!("{}", serde_json::to_string(&result)?);
            if result.truncated {
                eprintln!("{PARTIAL}");
            }
        }
        Command::Query {
            sql,
            params,
            max_rows,
            arrow: Some(path),
        } => {
            let dir = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            anyhow::ensure!(
                !path.try_exists()?,
                "The output file already exists. Choose a new path"
            );
            let mut out = tempfile::NamedTempFile::new_in(dir)?;
            let (meta, mut response) = api
                .arrow_stream(SqlRequest {
                    sql,
                    params: params.0,
                    journey_id: journey()?,
                    label: Some(LABEL.into()),
                    max_rows,
                    truncate: max_rows.is_some(),
                    ..SqlRequest::default()
                })
                .await?;
            while let Some(chunk) = response.chunk().await? {
                out.write_all(&chunk)?;
            }
            out.flush()?;
            out.persist_noclobber(&path)
                .context("Cannot save the Arrow result")?;
            println!("{}", serde_json::to_string(&meta)?);
            if meta.truncated {
                eprintln!("Partial Arrow result. The server reached a row or byte limit.");
            }
        }
        Command::Mcp { .. } => {
            let file = env::var_os("MALLARD_JOURNEY_FILE").map(Into::into);
            mcp::serve(api, journey()?, file).await?
        }
    }
    Ok(())
}

async fn deploy(
    api: &Lake,
    options: mallard_transforms::validate::Validate,
    apply: bool,
) -> Result<()> {
    let transforms: Vec<_> = options
        .validate()
        .await?
        .into_iter()
        .map(|d| d.spec)
        .collect();
    let plan = api.plan_transforms(&transforms).await?;
    let mut changes = 0;
    for item in &plan {
        let version = item.version.map_or("new".into(), |v| format!("v{v}"));
        if !item.blocked.is_empty() {
            println!(
                "{} {version}: blocked ({})",
                item.id,
                item.blocked.join(", ")
            );
        } else if item.changes.is_empty() {
            println!("{} {version}: unchanged", item.id);
        } else {
            println!("{} {version}: {}", item.id, item.changes.join(", "));
            changes += 1;
        }
    }
    anyhow::ensure!(
        plan.iter().all(|item| item.blocked.is_empty()),
        "Resolve blocked changes before applying."
    );
    if apply && changes > 0 {
        api.apply_transforms(&mallard_protocol::transforms::ApplyTransforms { transforms, plan })
            .await?;
        println!("Applied {changes} transform(s).");
    }
    Ok(())
}
