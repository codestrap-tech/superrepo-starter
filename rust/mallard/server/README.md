# Mallard server

Mallard loads files from a local folder or Cloudflare R2 into DuckLake. Postgres holds the catalog, transform definitions and runs. Parquet files live on local disk. Callers query the lake over HTTP, MCP or Arrow Flight SQL. Transforms can also copy tables to Cloudflare R2 Data Catalog, which Mallard calls Basin, and to AWS Glue.

## Run and deploy

You'll need Linux or macOS with Docker and the Compose plugin. In [Tailscale DNS settings](https://login.tailscale.com/admin/dns), turn on MagicDNS and HTTPS certificates. Create a [single-use auth key](https://login.tailscale.com/admin/settings/keys) with no tags and **Ephemeral** off.

From the repository root, run the following command.

```sh
./rust/mallard/server/deploy/up
```

Enter your Tailscale login exactly as shown in your account, then paste the key. That login can edit transforms. For unattended setup, supply `MALLARD_ADMINS` (one login) and `TS_AUTHKEY` through the environment. The first build compiles DuckDB and takes several minutes.

On a computer signed in to the same tailnet, choose **Add a Mallard server** in the [desktop app](../desktop/README.md). Paste the printed HTTPS address. Try `SELECT * FROM main.sightings` to see four sample rows.

Anyone on your tailnet who can reach the server as a signed-in user can read the lake and run transforms. Check who has access before adding private data. [Tailscale Serve](https://tailscale.com/kb/1312/serve) supplies the caller's login. The [Compose stack](deploy/compose.yaml) keeps Postgres and Mallard on loopback inside the Tailscale container’s network. Docker publishes no ports on the host.

### Load your own files

Add one source to `~/.config/mallard/server/load.env` on the server, then run the setup command again.

- For a folder, put files in `~/.config/mallard/server/files/observations/`. Give the loader (UID 10101) permission to open the folders and read the files. Set `MALLARD_LOCAL_INPUT_BUCKET=input` and `MALLARD_LOCAL_INPUT_PATH=/files` on separate lines.
- For R2, set `MALLARD_R2_INPUT_BUCKET`, `MALLARD_R2_INPUT_ACCOUNT_ID`, `MALLARD_R2_INPUT_ACCESS_KEY_ID` and `MALLARD_R2_INPUT_SECRET_ACCESS_KEY` on separate lines. Use credentials that can list and read objects in that bucket.

On your signed-in computer, set `MALLARD_URL` to the printed HTTPS address and copy the [sample transform](deploy/sample/transform.json) to `input.json`. Edit the copy before sending it.

1. Set `project` to `mine` and `name` to `observations`. In `sql`, replace every occurrence of `sightings` with `observations` to write to a new table.
2. Set `source.connection` to `input`. For local files set `source.bucket` to `input`. For R2 set `source.kind` to `r2`, `source.bucket` to the bucket name and `source.accountId` to its Cloudflare account ID. The example expects [newline-delimited JSON](deploy/sample/observations/birds.jsonl) under `observations/`. Adjust `source.prefixes` and the SQL for your files.
3. Create the transform and start its first run.

```sh
curl -fsS --json @input.json "$MALLARD_URL/transforms"
curl -fsS -X POST "$MALLARD_URL/transforms/mine/observations/runs"
```

### Stop, update or recover

From the repository root, run `docker compose -f rust/mallard/server/deploy/compose.yaml down` to stop. Run `./rust/mallard/server/deploy/up` to start again. To update, run `git pull` first. The command builds before stopping the old containers. Queries resume once the loader finishes migrating the lake.

If the Tailscale container restarts on its own, run the same command. It reconnects all containers to the new network. There is no background recovery task.

### Back up or remove the lake

The Docker volumes `mallard-lake_postgres` and `mallard-lake_lake` hold the catalog, transforms, run history and data files. `mallard-lake_node` holds the Tailscale identity. `mallard-lake_spill` holds temporary files. Database passwords, admin logins and source settings live in `~/.config/mallard/server/`. Setup writes the passwords to mode-600 files and deletes the temporary auth key after enrollment. To change admins, edit `MALLARD_ADMINS` in `query.env` and rerun setup.

Backups are manual. Stop the lake first so the catalog and data files agree. Run this on the server, then start the lake again.

```sh
umask 077
docker run --rm --network none \
  -v mallard-lake_postgres:/backup/postgres:ro -v mallard-lake_lake:/backup/lake:ro \
  -v mallard-lake_node:/backup/node:ro -v "$HOME/.config/mallard/server:/backup/config:ro" \
  --entrypoint tar postgres:18 -C /backup -czf - . > "$HOME/mallard-$(date +%Y%m%d-%H%M%S).tar.gz"
```

Keep the archive private and copy it off the machine. Restore the three volumes and configuration together with the lake stopped. Never run two copies of the same Tailscale identity.

To **delete the lake**, run `docker compose -f rust/mallard/server/deploy/compose.yaml down --volumes --rmi local` and remove `~/.config/mallard/server/`, including any local input files you placed there. Remove the device from [Tailscale Machines](https://login.tailscale.com/admin/machines). Backups and R2 objects remain.

## Front doors

Both HTTP listeners serve the REST API. Flight SQL and MCP use only the Tailscale listener. Keep the Tailscale listener on loopback. Run the tunnel connector in a [separate network namespace](docs/operations.md#tailnet-listener) and bind the Cloudflare listener to the private IPv4 address on their shared network.

| How callers connect | Identity and access |
| --- | --- |
| Tailscale Serve, HTTPS 443 → `MALLARD_HTTP_ADDR` (default `127.0.0.1:8480`) | Serve sets `Tailscale-User-Login`. A signed-in user can read and run transforms. Logins in `MALLARD_ADMINS` can also edit transforms. |
| Private Cloudflare tunnel → `MALLARD_CLOUDFLARE_ADDR` (loopback or RFC 1918 IPv4 with a port, off by default) | For a service of your own that reaches Mallard through the tunnel. Its callers can read and run transforms. It ignores Tailscale identity headers. Editing requires the tailnet listener. |

A tagged node, such as a machine that runs an agent, has no login for Serve to send. To let one query, write it a [grant](https://tailscale.com/docs/features/access-control/grants/grants-app-capabilities) in your tailnet policy under the name `codestrap.me/cap/mallard`, for example `{"caller":"agent","scopes":["query"],"denySchemas":["restricted"]}`. Then enable `--accept-app-caps=codestrap.me/cap/mallard` in Serve, which sends that one grant as `Tailscale-App-Capabilities`. The name is a label and nothing contacts that domain. The server records this caller as `grant:agent`. A login takes precedence and is recorded as `tailnet:<login>`.

For grants with denied schemas, the server blocks direct reads of their data, file paths and the internal DuckLake catalog, and bypasses the shared cache. The catalog omits tables in denied schemas. Keep views exposed to these callers within their permitted schemas.

That service can forward a signed-in user's access token as `Authorization: Bearer <token>`. Mallard verifies it against `MALLARD_TOKEN_ISSUERS` and records its `sub` on reads, runs and traces. Calls without a token are attributed to `mallard-api` with no user. The private network path grants access, so the service must authorize its own users. An invalid token gets 401. Unavailable signing keys can give 503.

## Arrow Flight SQL

Use the hostname from `MALLARD_URL` and port 443. Tailscale Serve terminates TLS, resolves the calling peer, and forwards native gRPC over HTTP/2 to the same loopback `MALLARD_HTTP_ADDR`. Keep Serve's HTTPS reverse proxy pointed at `http://127.0.0.1:8480` (or your configured port). Clients leave the username and password empty. Tagged nodes need the same query grant as HTTP.

| Client | Connection |
| --- | --- |
| Python ADBC and pandas | `from adbc_driver_flightsql import dbapi`, then `dbapi.connect("grpc+tls://<tailnet-host>:443", autocommit=True)`. Run SQL with a cursor and call `cursor.fetch_arrow_table().to_pandas()`. |
| Apache Arrow Flight SQL JDBC | `jdbc:arrow-flight-sql://<tailnet-host>:443/?useEncryption=true` with driver `org.apache.arrow.driver.jdbc.ArrowFlightJdbcDriver`. Java 17+ needs `--add-opens=java.base/java.nio=ALL-UNNAMED`. |
| DBeaver | Choose **Apache Arrow Flight SQL**, enter the same JDBC URL and connect. Browse the connection in Database Navigator. [Catalog and columns](docs/flight-sql/dbeaver-catalog.jpg) · [Result grid](docs/flight-sql/dbeaver-result.jpg) |

Statements and prepared reads use the HTTP query policy, limits, timeout, query log and Arrow field types. Bind one row of positional parameters per execution, up to 2 MiB. For a timestamp with an offset or submicrosecond precision, bind ISO text and cast it to the corresponding DuckDB type. Cast a placeholder to specify its SQL type, for example `CAST(? AS BIGINT)`. A query that exceeds a limit returns a gRPC error. Catalog browsing shows the tables visible to that caller, as `/context` does. Reads use autocommit.

To record a journey step, send the journey UUID in gRPC metadata named `journeyid`. ADBC accepts the database option `adbc.flight.sql.rpc.call_header.journeyid`. The `GetFlightInfo` response carries `mallard-step-id`, `mallard-step` and `mallard-snapshot-id`. Fetching the ticket again reads the same result. Tickets expire after two minutes and prepared handles after ten idle minutes. A caller whose handle has expired can execute or prepare the read again.

## HTTP API

| Request | What it returns |
| --- | --- |
| `POST /mcp`, `GET /mcp`, `DELETE /mcp` | [Streamable HTTP for agents](../client/README.md#connect-an-agent) on the tailnet only. The four tools use the caller’s SQL permissions and record journeys in the Notebook. |
| `GET /activity` | For tailnet logins only: when the process started, reads per minute over the last hour and their p95 time, and for the last 24 hours each caller's reads per hour, top five labels and ten newest reads, plus the 20 newest reads overall. Reads that ran a journey step include the first 200 characters of its SQL. Failed reads aren't logged, so they don't appear. |
| `GET /context` | The current catalog for this caller. Includes lake tables, column names and types, descriptions, exact row counts, last-change times and sample values. |
| `GET /healthz` | `200 ok` while the HTTP process is serving. |
| `POST /sql` | One read-only SELECT. Send JSON such as `{"sql":"SELECT $1::INTEGER AS n","params":[42]}`. Only `sql` is required. |
| `GET /transforms` | Graph with file sources, copy targets, schedules, current runs, warnings and blockers. Join each output to the transforms that read it. |
| `POST /transforms` | Save project, name, lakeSchema, sql, checks, schedule and an optional load source. |
| `POST /transforms/plan` | Compare an array of definitions with the current catalog. Returns versions, changes and blockers. |
| `PUT /transforms` | Send `transforms` and the returned `plan` to apply changes atomically. A stale or blocked plan returns 409. |
| `GET /transforms/{project}/{name}` | Definition with version, SQL and checks. The following routes use this path as T. |
| `PATCH T` | Send version and changed sql or checks. Reload on 409. |
| `PUT T/schedule` | Send version and schedule. Use `{"mode":"after"}`, `{"mode":"every","seconds":600}` or `{"mode":"manual"}`. |
| `PUT T/checks/{name}/severity` | Send version and severity (`error` or `warn`). |
| `POST T/runs` | Queue a manual run or return the active run. A failed ancestor gives 409. |
| `GET T/runs` | Most recent 20 runs. Pass nextCursor as cursor to continue. |
| `GET T/runs/{id}` | Run and steps, including any errors. |
| `GET T/preview?output=main.daily` | Up to 100 committed rows from the selected output in the SQL response format. |

SQL and transform requests accept up to 2 MiB of JSON. A larger body returns 413. For SQL, `params` binds positional parameters, `label` identifies the read in traces, and `maxRows` and `maxBytes` can lower the server limits. For an exact decimal or a JSON document with long number literals, pass a string parameter and cast it with `$1::DECIMAL(p,s)` or `$1::JSON`.

Oversized results return 400. Set `truncate` to `true` for the rows that fit. A read timeout returns 504. SQL errors carry `error`, `traceId` and, when available, the parser's byte `position`.

JSON returns `snapshotId`, `columns`, `rows`, `cached` and `truncated` on every read. Each column has a name and its DuckDB SQL type, as in `/context`. Rows are arrays in SELECT order. Duplicate names keep their positions. An empty result still describes every column.

```json
{"snapshotId":7,"columns":[{"name":"calls","type":"BIGINT"}],"rows":[["1000"]],"cached":false,"truncated":false}
```

| DuckDB type | JSON value |
| --- | --- |
| SQL NULL, of any type | `null`. A bare `SELECT NULL` reports the type name `NULL`. |
| BOOLEAN | `true` or `false` |
| TINYINT, SMALLINT, INTEGER and their unsigned forms | Number |
| BIGINT, UBIGINT, HUGEINT, UHUGEINT | Exact base-ten integer text |
| DECIMAL | Exact base-ten text with the declared scale, including trailing zeros |
| FLOAT, DOUBLE | Number when finite. Otherwise `"NaN"`, `"Infinity"` or `"-Infinity"` |
| VARCHAR, ENUM | Text or enum label |
| DATE, TIME, TIME_NS, TIMESTAMP at any precision | ISO 8601 text with the available fractional seconds. Infinite dates and timestamps use `"infinity"` or `"-infinity"` |
| TIME WITH TIME ZONE, TIMESTAMP WITH TIME ZONE, TIMESTAMPTZ_NS | ISO 8601 text with the stored time offset, or the UTC instant for a timestamp |
| JSON | The embedded JSON value, including objects, arrays and scalars. Numeric literals retain their original digits and exponent |
| LIST, fixed-size ARRAY | Array of cells encoded by their element type |
| STRUCT | Object with its field names and typed values, including null fields |
| MAP | Array of `{"key":…, "value":…}` entries in map order. Each side uses its own type |
| BLOB | Standard padded base64 text |
| UUID | Hyphenated UUID text |
| INTERVAL | Text with its month, day and subday components |

Set `format` to `"arrow"` for an Arrow IPC stream. Each column's `mallard:sql_type` field metadata contains the same SQL type string as JSON. Arrow uses a 39-digit decimal for 128-bit integers and text for offset times, preserving their full range and offset. Response headers carry `Mallard-Snapshot-Id`, `Mallard-Cached` and `Mallard-Truncated`. The byte limit covers the encoded schema and rows.

The cache holds whole JSON results by SQL, parameters and the snapshot read. Arrow requests and requests with `truncate` enabled bypass it.

The query process prepares the catalog at startup and checks for new snapshots every five seconds. A request also checks the snapshot and waits for a refresh if needed. Unchanged tables reuse their counts and samples when the snapshot history is complete. Unknown changes or gaps trigger a full scan. The counters `mallard_context_builds_total`, `mallard_context_tables_scanned_total` and `mallard_context_tables_reused_total` track this work. Cached responses are separate for each effective set of denied schemas. Only tables the read policy lets that caller name are included. Each base table supplies up to three distinct, non-null sample values per column from its first 32 rows, displayed as up to 128 characters.

The [Mallard client](../client/README.md) exposes this API through the CLI and four MCP tools.

### Journeys

Start with `POST /journeys` and `{"question":"Which channel earns the most?","agent":"codex"}`. The question allows 4,096 characters. The optional agent name allows 128. Send the returned `id` as `journeyId` on each `POST /sql`. JSON adds `stepId` and the one-based `step`. Arrow uses `Mallard-Step-Id` and `Mallard-Step`. Parallel reads get distinct numbers when they start.

Use `PUT /journeys/{id}/answer` with `{"answer":"…","stepIds":["…"]}` to close the journey. The answer allows 16,384 characters and can cite successful steps from that journey. List newest first with `GET /journeys?limit=50&offset=0` (maximum 100 per page). `GET /journeys/{id}` includes SQL, parameters and steps in order. Each successful step keeps its returned row count and a `firstRows` preview with the same `columns` and positional `rows` in either format. The preview keeps up to ten whole rows within 16 KiB of row values. Historical previews keep their stored names and values, with `null` for unknown column types.

Logins can view every journey. Grants see their own under the same schema restrictions. Calls through the Cloudflare listener need an access token and see journeys for its verified issuer and subject. Only the starter can add steps or answer. Subscribe to `GET /journeys/events` for the same view live. Events are `journey-started`, `step-started`, `step-finished` and `answer-recorded`. On reconnect or a `resync` event, keep the stream open and fetch the list and details again.

## Transforms

Use [`mallard validate`](../client/README.md#validate-transforms) to run transforms against sample files and check storage access before submitting them.

A transform owns one or more output tables. Each table has one writer. Mallard resolves unqualified names in its lakeSchema and derives dependencies from SQL. Use `CREATE OR REPLACE TABLE … AS SELECT …` for a rebuild. A load can create its tables with `CREATE TABLE IF NOT EXISTS`, stage temporary rows and use DELETE and INSERT. Land raw files before joining them to other tables. An after schedule runs when any input changes. A failed run blocks descendants until recovery.

Independent transforms can run together. A transform waits for any running ancestor or descendant to finish, even when you choose Run now. Edits leave the active run’s dependencies in effect until it finishes. The loader shares its DuckDB memory and thread limits across runs.

Each file load records the expected storage kind, connection and bucket. R2 also requires the expected Cloudflare account ID. The loader publishes the configured bindings without credentials. The server checks them on save, and the loader checks them again before opening a source. The summary shows the saved source and the qualified tables in `reads` and `outputs`.

Each entry in the graph’s `copies` array has a `destination` and the qualified `tables` it receives from visible transforms. The destination specifies an `r2DataCatalog` namespace and optional target or a `glue` database. Groups with no visible tables are omitted.

Select an output to preview up to 100 committed rows with `GET /transforms/{project}/{name}/preview?output=main.daily`. Edits keep the same set of outputs.

A file source also specifies prefixes, lookbackDays and batchFiles. Prefixes may contain `{yyyy}`, `{mm}` and `{dd}`. The first load scans all dates. Later loads scan back to the earlier of the last successful listing and the lookback date in UTC. New URIs and changed ETags populate `batch_files(source_uri, etag, source_bytes, object_modified_at)` and `getvariable('batch_paths')`. Raise `error('source:<reason>')` to isolate a malformed file. R2 reads need the system CA bundle.

All outputs and checks share one transaction per SQL run or file batch. Checks have a name, SQL and severity. A passing SELECT returns zero rows. An error rolls back that transaction. A warning commits all outputs and marks them as warning. Earlier batches stay visible after a later failure.

Downstream work and copies wait for the source scan and all its batches to succeed. A successful scan with no new files clears errors from listing the source. It preserves warnings and leaves SQL, load and check failures in place until a batch succeeds.

Mallard checks each SELECT against the [SQL policy](../sql/src/policy.rs). The query process locks DuckDB settings and disables external access and extension loading after startup. Keep spilling off on this process.

Imported copy groups use one source snapshot and retain table order, destination and keys. Basin commits the group together. Glue commits each table separately. A failed copy leaves the lake data in place and retries independently.

Copies create missing tables and store JSON columns as text. New Glue tables use `s3://<bucket>/<namespace>/<table>`, with the Basin namespace or, for Glue alone, the Glue database. NULL keys or missing target columns stop the copy. When adding columns, update existing target tables too.

## Configuration

The setup generates `MALLARD_DATABASE_URL` for the service tables and `MALLARD_CATALOG` for DuckLake. [Postgres initialization](deploy/postgres-init.sql) gives the loader the writer login. The query process uses `analytics_api` for service tables and `lake_reader` for the catalog. Each process supplies its catalog password through `PGPASSWORD`.

These are the binary's defaults. Durations take a positive whole number and `ms`, `s`, `m` or `h`.

| Setting | Default or use |
| --- | --- |
| `MALLARD_DATA_PATH` | `/lake`. The directory must exist. |
| `MALLARD_DUCKDB_EXTENSION_DIRECTORY` | DuckDB's default outside the image. The image installs the [signed extensions](extensions.txt) under `/usr/local/lib/duckdb/extensions` and runs `mallard-server check-extensions`. |
| `MALLARD_DUCKDB_THREADS`, `MALLARD_DUCKDB_MEMORY_LIMIT` | 4 threads and `4GB` per process. |
| `MALLARD_DUCKDB_TEMP_DIRECTORY` | Spilling is off when unset. Production mounts `/spill` on the loader. |
| `MALLARD_READ_TIMEOUT`, `MALLARD_READ_MAX_ROWS`, `MALLARD_READ_MAX_BYTES` | 30s, 100,000 rows, 64 MiB. |
| `MALLARD_CONCURRENT_READS` | 4 concurrent reads by default, configurable from 1 to 64. Additional reads wait for a slot. |
| `MALLARD_CACHE_BYTES` | 512 MiB for SQL results. |
| `MALLARD_ADMINS` | Comma-separated tailnet logins. Empty by default. |
| `MALLARD_TOKEN_ISSUERS` | Required for the Cloudflare listener. JSON list of objects with `issuer`, `jwks` and optional `audiences`. Use an HTTPS signing-key URL. |
| `MALLARD_JWKS_REFETCH_AFTER` | Minimum interval between signing-key fetches for an unknown key, 1s–10s, default 10s. |
| `MALLARD_TRANSFORM_CONCURRENCY` | Maximum simultaneous transforms, from 1 to 64. Defaults to 2. Set to 1 for serial execution. |
| `MALLARD_METRICS_ADDR`, `MALLARD_QUEUE_METRICS_EVERY` | Prometheus on `127.0.0.1:9480` by default. Give each process its own loopback or Tailscale address and port. The loader reports queue age and last success and failure per transform. |
| `MALLARD_OTLP_TRACES_URL`, `MALLARD_ENVIRONMENT`, `RUST_LOG` | Optional OTLP/HTTP traces endpoint, deployment name (default `prod`) and log filter (default `info`). |

Set one `MALLARD_R2_<NAME>_{BUCKET,ACCOUNT_ID,ACCESS_KEY_ID,SECRET_ACCESS_KEY}` group per source bucket. For a local source use `MALLARD_LOCAL_<NAME>_{BUCKET,PATH}`. Configure copies with `MALLARD_BASIN_{ACCOUNT_ID,BUCKET,TOKEN}`, one `MALLARD_BASIN_<NAME>_{ACCOUNT_ID,BUCKET,TOKEN}` group per named Basin target (`<NAME>` is the target in upper case with `-` as `_`), or `MALLARD_GLUE_{ACCOUNT_ID,REGION,BUCKET,ACCESS_KEY_ID,SECRET_ACCESS_KEY}`. Omit a whole target group to skip that copy. A named target never falls back to the default group. A partial group prevents startup.

## Operations

The [self-hosted backup](#back-up-or-remove-the-lake) takes the lake offline. For scheduled Postgres dumps and hourly R2 copies, see the [operations guide](docs/operations.md). Those services require separate setup.

## Build and check

Run these at the repository root. The first build compiles DuckDB from source.

```sh
pnpm install
pnpm nx run mallard:check-workspace:server
pnpm nx run mallard:check
```

Cargo reads the whole workspace even when it builds only the server. The [Dockerfile](Dockerfile) copies every member's `Cargo.toml` and creates a stub `src/` for each. When you add a crate, add it there too. `mallard:check-dockerfile` fails until you do.

The gate checks Bash syntax and the Serve config. It runs ShellCheck and renders the Compose file when those tools are installed. To build the image and test first startup, sample queries and restart recovery, run `./rust/mallard/server/deploy/check` with Docker Compose and jq. The check uses disposable volumes and a local stand-in for Tailscale.

The server and policy tests run with `TZ=UTC`. They start Postgres in Docker by default. To use a **dedicated test cluster**, set `MALLARD_TEST_DATABASE_URL` to a superuser URL for its maintenance database and put `psql` and `dropdb` on `PATH`. The suite uses fixed test roles and creates and drops databases.

The CLI integration test uses Python 3 and OpenSSL to run a local HTTPS front door, then drives the real binary with the Rust MCP client.

Change [HTTP handlers](src/api/) or the [loader](src/load/) alongside their [integration tests](tests/integration/). Upcoming work is in the [Mallard plan](../PLAN.md).
