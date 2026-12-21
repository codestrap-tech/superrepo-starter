# Mallard plan

The goal is one lake that people and agents use together. An agent answering a question runs its queries through the same server the desktop app uses. The app shows each query live as the agent runs it, and every number in the answer links to the query that produced it. It works with any agent, and the lake is fast enough that the agent's own thinking is the only wait.

Work through the tasks in order. Within a task, split the work into PRs that each stand alone.

## 1. Rename to Mallard

Completed. The server, desktop app, packages, releases and telemetry use the Mallard name. The desktop moves its saved state to `mallard/state.json` on first launch. The existing Postgres roles keep their ownership and grants.

## 2. Stand alone

- **Test database:** the server tests take Postgres from `MALLARD_TEST_DATABASE_URL` when it's set, and start one with Docker only when it isn't. Cloud agent containers can't run Docker.
- [x] **One Cargo workspace** — `rust/mallard/Cargo.toml` and `rust/mallard/Cargo.lock` cover the server, desktop app and policy. Both binaries include ICU, JSON and Parquet. The image checks bundled time zones and the external extensions it ships.

## 3. Polish the desktop app

Make it cleaner, faster and more ergonomic, and cut what doesn't earn its place: dead code, overlapping tests, needless state. Ideas to weigh, not a checklist:

- A command palette, and a keyboard path for every action.
- Catalog search.
- A grid that stays smooth at 100,000 rows.
- Clearer errors, and fewer clicks for common flows.

Check visuals with `cargo run --release --example shots -- <dir>`, which drives the real window offscreen; look at the PNGs. Software rendering won't match the Mac exactly, so don't pixel-diff them.

## 4. Polish the server

The same for the server:

- [x] Run the server and policy tests in under 30 seconds on a warm build with a dedicated test Postgres. Read-only tests share a seeded lake, and writers get an isolated fixture.
- [x] One result shape across JSON and Arrow.
- [x] Clearer errors.
- [x] A shorter README.
- [x] Remove the one-time MotherDuck importer.

## 5. Agents

### Journeys

A journey is one question and the queries run to answer it, by a person or an agent. The server stores journeys in Postgres beside the existing `query_log`, which gains two columns. The rows below are samples.

`journeys` (new)

| id | question | started_by | agent | started_at | finished_at | answer |
| --- | --- | --- | --- | --- | --- | --- |
| j_7f3 | Which channel earned most last week? | tailnet:alice | claude-code | 14:02:11 | 14:02:19 | Web, $41.20 [q_92] |
| j_7f4 | Why did loads slow down on Friday? | tailnet:alice | codex | 15:10:02 | | |

`query_log` (existing, two new columns)

| id | journey_id | step | sql | ms | rows | snapshot |
| --- | --- | --- | --- | --- | --- | --- |
| q_91 | j_7f3 | 1 | `select … from information_schema.tables` | 12 | 41 | 1641 |
| q_92 | j_7f3 | 2 | `select channel, sum(amount) … group by 1` | 180 | 12 | 1641 |

The server streams journey events over server-sent events: a journey starts, a step starts, a step finishes with its first rows, an answer arrives.

### One set of tools for every agent

A `mallard` CLI queries the server, and `mallard mcp` serves four MCP tools:

| Tool | Does |
| --- | --- |
| `context` | The whole catalog in one call: tables, columns, types, descriptions, row counts, freshness, sample values. Computed after each load, so it returns at once. |
| `query` | Runs one statement and returns rows and a step ID |
| `query_many` | Runs several statements in parallel |
| `answer` | Records the answer and the step IDs it cites |

Agents without MCP use the CLI (`mallard query "…"`). An MCP session, or a CLI run with `MALLARD_JOURNEY` set, records its steps under one journey. Add the `protocol/` and `client/` crates these need when you build them, not before.

### In the desktop app

- **A journeys view:** live and past journeys from any source, filling in step by step. Each number in the answer links to its step, and clicking a step opens its query and result in a tab.
- **An Ask panel:** it hosts any agent that speaks ACP (Agent Client Protocol), such as Claude Code through its adapter, Codex through codex-acp, or Antigravity's `agy`. The user picks the agent. The app starts it with `mallard mcp` as its tool server and shows its journey alongside.

## 6. Speed

`bench/` holds two sets, run against a fixed snapshot:

- **Queries:** real workloads, timed per query.
- **Questions:** plain-language questions with reference SQL and known answers. Run each through several agents, and record the total time, the time spent in the lake, the number of queries and whether the answer was right.

The target: on a typical question the lake takes under a second in total, so the model is the only wait. Record a baseline first, then work the numbers down.
