# Mallard benchmarks

Compare builds with the same retained DuckLake snapshot, case file, identity and agent version. The query set measures individual reads. The question set gives an agent a question and a schema, then checks the answer and its cited journey steps.

## Run on generated data

From `rust/mallard/`, build the real server and client. Use Python 3.11+, PostgreSQL 17 tools on `PATH`, OpenSSL, and the matching DuckDB extensions described in the [server README](../server/README.md#build-and-check). Run the fixture as a normal user. It creates its own PostgreSQL cluster and listens on loopback.

~~~sh
cargo build --locked -p mallard-server -p mallard-client
python3 -m venv /tmp/mallard-bench-venv
. /tmp/mallard-bench-venv/bin/activate
pip install -r bench/requirements.txt
export PATH="$PWD/target/debug:$PATH"

fixture() { python bench/fixture.py --root /tmp/mallard-bench-lake --server target/debug/mallard-server "$@"; }
fixture init
fixture queries
fixture profile
fixture serve -- sh -c 'python bench/run.py questions --cases bench/fixture/cases.json --snapshot "$MALLARD_BENCH_SNAPSHOT"'
python -m unittest discover -s bench
~~~

Run `init` once in a new directory. It generates 120,000 tickets, eight depots and 12 small lookup tables, saves the version, then changes the answers at the head of the lake. The workloads cover a range read, a grouped join and a filtered percentile. Reuse that directory and change `--server` to compare builds. Each invocation starts and stops the fixture services. Keep both binaries on disk until both runs finish.

`fixture queries` starts a new query process for each pair of reads. Cold time starts at the first HTTPS request after normal server startup. Warm time repeats the same SQL on the same HTTPS connection. PostgreSQL and the filesystem keep their caches. Both times include reading and decoding the JSON response. Each of three rounds reports the median and nearest-rank p95 of seven pairs per query. Change `--runs` and `--samples` for a longer series.

`fixture profile` changes one row **after** the saved version. It times each catalog refresh and compares pinned reads with DuckDB's detailed planning, optimizer, scan and file I/O measurements. PostgreSQL's `pg_stat_statements` supplies catalog statement counts and execution times. The server's `mallard_encode_seconds` histogram times row encoding and final HTTP response encoding. A missing measurement is `null`. Profiler times cover different parts of a request and can overlap.

## Run against a service

Set `MALLARD_URL` to the HTTPS front door. Record the version from `mallard context` and retain it for both builds. Put the case file outside the checkout. Run against a candidate serving the same lake to measure a server change.

~~~sh
python bench/run.py queries   --cases "$PRIVATE_CASES" --snapshot "$VERSION"
python bench/run.py questions --cases "$PRIVATE_CASES" --snapshot "$VERSION"
python bench/profile_http.py       --cases "$PRIVATE_CASES" --snapshot "$VERSION"
~~~

On a running service, the cold request opens a fresh HTTPS connection with a unique SQL comment to miss the result cache. The warm request repeats the exact key. The report includes actual warm cache hits. Grants with denied schemas bypass the result cache. The service and storage caches stay live. `profile_http.py` measures fresh and reused HTTP connections, current catalog latency, and pinned JSON/Arrow reads inside a journey.

Follow [the synthetic case file](fixture/cases.json). Supply `schema`, a map of qualified base tables to column names and types, `queries` with `sql`, and `questions` with `question`, `reference` and `expected`. Every reference returns one row with one column named `answer`. Use explicit dates, deterministic ordering and tie breakers. Every physical relation must use `schema.table AS alias AT (VERSION => {snapshot})`, including both sides of a join. The server reports the transaction's current snapshot ID. The harness checks the table versions in DuckDB's parsed SQL, including subqueries and CTEs.

`questions` starts a fresh agent in an empty directory for each question: `codex exec` by default, or Claude Code's `claude --print` with `--agent claude`. The agent needs a working model login. Its only tools are `mallard mcp`'s `query`, `query_many` and `answer`, approved in advance. A fixture CA in `SSL_CERT_FILE` goes to the MCP server only, so the agent keeps its own trust store for the model API. The prompt includes the pinned schema. The live `context` tool exposes current samples and counts, so its latency is measured separately. For another installed agent use `--agent-name NAME --agent-command /path/to/adapter [args...]` last. The adapter receives the prompt on stdin and starts `$MALLARD_BENCH_BINARY mcp` with the inherited `MALLARD_URL` and `MALLARD_JOURNEY`. Return success only after it records an answer.

Total time runs from journey creation through agent exit. Lake time is the sum of the server's recorded `ms` across all steps, including overlapping reads. Verification happens outside the timer. Passing requires the known JSON answer to agree with the pinned reference, completed reads, and citations to successful pinned steps. Missing durations produce `null`. A failed question makes the runner exit nonzero. Output contains ordinal case numbers, timings, counts and outcomes. Tool transcripts, SQL, answers and journey IDs stay out of the report.

For a repeatable transport control without model inference, pass `--agent-name reference-control --agent-command python /absolute/path/to/bench/replay.py --cases /absolute/path/to/cases.json --snapshot "$VERSION"`. This SDK client executes the reference through the real stdio MCP server and cites the resulting step. Report its measurements separately from model runs.
