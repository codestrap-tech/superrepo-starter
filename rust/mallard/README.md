<img src="desktop/icon/icon-512.png" alt="" width="96" align="right">

# Mallard

A desktop SQL client and a DuckDB lake you host yourself. The app queries Palantir Foundry, local DuckDB files and Mallard lake servers from one window. The server loads files from Cloudflare R2 or a folder into [DuckLake](https://ducklake.select/) and answers SQL for people and agents alike.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="desktop/docs/screenshots/explore-dark.png">
  <img src="desktop/docs/screenshots/explore-light.png" alt="Mallard's query workbench: a catalog on the left, a SQL editor, and a results grid.">
</picture>

## Install the app

```sh
curl -fsSL https://raw.githubusercontent.com/codestrap-tech/superrepo-starter/main/rust/mallard/install.sh | sh
```

It runs on macOS (Apple Silicon) and Linux (x86_64 or aarch64). Run the command again to update. The [install notes](desktop/README.md#install) also cover building from source.

## Connect it to your data

The app needs no server of its own. The first time it opens, it asks where your data is.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="desktop/docs/screenshots/first-launch-dark.png">
  <img src="desktop/docs/screenshots/first-launch-light.png" alt="Mallard's first launch, asking where your data is: Connect Palantir Foundry, Open a DuckDB file, or Add a Mallard server.">
</picture>

| You have | Choose | You get |
| --- | --- | --- |
| A Palantir Foundry stack | **Connect Palantir Foundry**, then your stack's URL and a personal access token | Datasets and the ontology in the catalog, queried with Spark SQL |
| A DuckDB file | **Open a DuckDB file**, then a `.duckdb` or `.db` file | The file's tables, read-only, on your machine |
| A Mallard lake | **Add a Mallard server**, then its address | The lake's tables, its transforms, and the questions people and agents have asked it |

Add more sources later from the source menu at the left of the status line. Each query tab keeps its own source, so a Foundry query and a lake query can sit side by side. The [desktop guide](desktop/README.md) covers the rest: the catalog, results, exports, tabs and shortcuts.

## Ask an agent

Ask Bill, Mallard's own agent, a question and he writes and runs the queries, then answers with the steps he took. He works on any source, using your Anthropic API key or your Foundry stack's model proxy. Claude Code, Codex and Antigravity can sit in the same panel against a lake.

Agents outside the app reach a lake through the [`mallard` command and MCP server](client/README.md). Their questions and queries show up in the app as they run.

## Run your own lake

You'll need Linux or macOS with Docker and the Compose plugin. In [Tailscale DNS settings](https://login.tailscale.com/admin/dns), turn on MagicDNS and HTTPS certificates. Create a [single-use auth key](https://login.tailscale.com/admin/settings/keys) with no tags and **Ephemeral** off.

From the repository root, run the following command.

```sh
./rust/mallard/server/deploy/up
```

Enter your Tailscale login and paste the key when prompted. The first build takes several minutes. On a computer signed in to the same tailnet, choose **Add a Mallard server** and paste the printed HTTPS address. Open `main.sightings` to see four sample rows.

Run the same command after `git pull` to update. The [server guide](server/README.md#run-and-deploy) covers loading your own files, access and backups.

The loader runs transforms to turn files into tables, Postgres stores the catalog, and the query process answers SQL. Tailscale Serve tells Mallard who's calling, so there are no separate Mallard accounts or passwords to manage.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="desktop/docs/screenshots/transforms-dark.png">
  <img src="desktop/docs/screenshots/transforms-light.png" alt="A Cloudflare R2 source feeds transforms that write DuckLake tables and copy selected outputs to Cloudflare R2 Data Catalog and AWS Glue.">
</picture>

## What's in this folder

| Folder | What it holds |
| --- | --- |
| [`desktop/`](desktop/README.md) | The GPUI desktop app: a SQL editor, catalog, results grid, history and exports. It embeds DuckDB so it can sort and summarize results locally. |
| [`server/`](server/README.md) | The loader, which pulls files from R2 or a folder into DuckLake (Parquet files on local disk, catalog in Postgres), and the query process. |
| [`client/`](client/README.md) | The `mallard` command and the four-tool stdio MCP server, with setup for Claude Code and Codex. |
| `bill/` | Bill, Mallard's own agent: the four tools shared with `/mcp` and `mallard mcp`, his system prompt, the harness assembled with them, and his conversation loop, which starts one journey per question and reports what happens as `AskEvent`s. The desktop runs him, and its ACP agents report through the same events, so any host can show a conversation without speaking ACP. |
| `harness/` | A small agent loop over the Anthropic Messages API, with our own streaming client. It knows nothing about Mallard; the caller supplies the prompt and tools. |
| `sql/` | Reads DuckDB's serialized statements for the server and desktop: the read-only policy, so the editor refuses what the server would, the tables and joins a statement reads, and its parameters. |
| `protocol/` | The HTTP types shared by the server, desktop, Bill and the CLI, including journeys and their event stream. |
| `sources/` | The clients for the places Mallard reads from: the lake server, whose one client (SQL as JSON or Arrow, the catalog, journeys and their events) the desktop, Bill and the CLI share; Palantir Foundry, through its SQL query API (execute, poll, Arrow results, cancel) and its filesystem and dataset schema APIs; and, for the desktop, a local DuckDB file. |
| [`bench/`](bench/README.md) | Fixed-snapshot benchmarks that compare query latency and agent journeys. |

See [PLAN.md](PLAN.md) for upcoming work.

## Check

```sh
pnpm install
pnpm nx run mallard:check                    # everything below, plus the comment and deploy checks
pnpm nx run mallard:check-workspace:server   # server, sql, protocol and agent client
pnpm nx run mallard:check-workspace:desktop  # desktop and sql
pnpm nx run mallard:check-dockerfile         # server/Dockerfile copies every workspace crate
```

Run Cargo from `rust/mallard/`. The Rust crates share `Cargo.lock` and `target/`. Both binaries build the same DuckDB, including ICU for offline time-zone arithmetic and Parquet for lake access and desktop exports. The first build compiles DuckDB from source and takes several minutes. Rust 1.100 or newer is required. The server tests run with `TZ=UTC`: DuckDB passes the machine's time zone to the test Postgres, whose image rejects legacy names such as `US/Central`.

Set `MALLARD_TEST_DATABASE_URL` to use a dedicated PostgreSQL test cluster. With the variable unset, each harness starts Postgres in Docker. See the [server test setup](server/README.md#build-and-check).
