# Mallard CLI and MCP server

## Validate transforms

Run `mallard validate` from a repository root, or pass the path to its `mallard` directory. It reads each project and transform name from the two folders above `transform.json`. For example, a repository could contain this load.

```text
mallard/demo/sightings/
  transform.json
  transform.sql
  checks/unique_ids.sql
  samples/birds.jsonl
```

Use the [JSON Schema](../transform.schema.json) for editor validation. Run `mallard schema` to print the schema generated from the manifest types. Here's the manifest for a local folder.

```json
{
  "lakeSchema": "demo",
  "schedule": { "mode": "manual" },
  "source": {
    "kind": "local",
    "connection": "input",
    "bucket": "example",
    "prefixes": ["observations/"],
    "lookbackDays": 1,
    "batchFiles": 10
  },
  "checks": [{ "name": "unique_ids", "severity": "error" }]
}
```

Put `{"id":1}` in the sample. In `transform.sql`, use the [loader's batch paths](../server/README.md#transforms).

```sql
CREATE OR REPLACE TABLE sightings AS
SELECT id FROM read_json_auto(getvariable('batch_paths'));
```

Each check returns the rows that violate its rule. In `checks/unique_ids.sql`, flag duplicate IDs.

```sql
SELECT id FROM sightings GROUP BY id HAVING count(*) > 1;
```

Use `warn` for a finding that should allow the run to continue. For a transform that reads only lake tables, omit `source` and `samples/` and include its upstream transforms in the same tree. Schedules also accept `{"mode":"after"}` for a dependent transform or `{"mode":"every","seconds":3600}` for an hourly run.

Validation runs the SQL and checks in dependency order in a temporary DuckDB lake. It needs no server or credentials. Supply small synthetic files under `samples/` for each load. Mallard preserves subdirectories so SQL can extract dates or other values from file paths. Use `mallard validate --repeat` to replay them against the same tables. A check like `unique_ids` can catch duplicates introduced on the second pass.

### Check storage access

Run `mallard validate --sources` on a trusted checkout with the [loader's source environment](../server/README.md#configuration). The server image offers the same command as `mallard-server validate`. Mallard checks the connection, storage kind and bucket before listing each prefix and reading one byte from a matching object. An empty prefix or no match among the first 1,000 entries fails validation. This tests access across all dates. SQL still runs on samples. Validation leaves the catalog and live tables unchanged.

The example uses `MALLARD_LOCAL_INPUT_BUCKET` and `MALLARD_LOCAL_INPUT_PATH`. For R2, set `kind` to `r2` and add the expected 32-character hexadecimal Cloudflare `accountId` to `source`. Mallard compares it with `MALLARD_R2_INPUT_ACCOUNT_ID`. Connection names map to uppercase environment names with hyphens replaced by underscores. Give each connection and bucket a distinct name. Keep credentials out of the repository.

## Plan and apply changes

Set `MALLARD_URL` to the HTTPS address of the lake. Use an identity with permission to edit transforms.

```sh
mallard plan --repeat
mallard apply
```

Both commands validate samples and compare the selected definitions with the catalog. They accept the same directory and options as `validate`. The server compares the expected storage connection, kind, bucket and Cloudflare account with the loader's configuration. To test actual object access too, use `--sources` in a trusted environment with the loader's storage credentials.

`plan` shows new transforms and changes to SQL, checks or schedules. `apply` makes a fresh plan and saves those changes together. If a version or binding changes while applying, the whole update fails. An unchanged transform keeps its version. Missing folders never delete transforms. Changes to a source, schema or set of output tables require a separate migration.

A manual transform still needs a run request. Scheduled transforms can run as soon as their new definitions commit.

## Connect an agent

### Streamable HTTP

On the tailnet, give your agent the URL `https://<your-serve-host>/mcp`. Replace `<your-serve-host>` with the Tailscale Serve hostname of your Mallard server. Serve supplies the agent's login or query grant. You don't need to install the Mallard CLI.

Use this command to connect Claude Code.

```sh
claude mcp add --transport http mallard "https://<your-serve-host>/mcp"
```

For other MCP clients, choose Streamable HTTP and enter the same URL. Use a client that supports session initialization so Mallard can keep queries and answers together. For clients that use `mcpServers`, add this entry.

```json
{
  "mcpServers": {
    "mallard": {
      "type": "http",
      "url": "https://<your-serve-host>/mcp"
    }
  }
}
```

### Stdio

For a client that starts a local process, [install the CLI](#use-the-cli) and set `MALLARD_URL` to the server's base URL without `/mcp`. Run the command for your agent.

```sh
claude mcp add --transport stdio --env MALLARD_URL="$MALLARD_URL" mallard -- mallard mcp
codex mcp add mallard --env MALLARD_URL="$MALLARD_URL" -- mallard mcp
```

To use an existing journey, pass `MALLARD_JOURNEY` in the process environment. To switch journeys during a conversation, set `MALLARD_JOURNEY_FILE` instead. Each tool call reads the current journey ID from that file. The desktop uses this for its ACP agents and passes `--allow-http` when you choose an HTTP server. The CLI otherwise requires HTTPS.

### Tools and journeys

Both transports and Bill use the [same four tools](../bill/src/tools.rs). Send the user's `question` on the first call to start a journey. Later calls can omit it. A different question starts another journey, and `answer` closes the current one. Open the Notebook in the desktop to see the caller's questions, queries and answers.

| Tool | Use |
| --- | --- |
| `context` | Get the visible catalog at its current snapshot, with columns, types, descriptions, row counts, table freshness and sample values. |
| `query` | Send `sql`, optional `params` and optional `maxRows`. Use the returned `stepId` to cite the read. |
| `query_many` | Send one to eight reads in `queries`. Up to four run at a time across the session. The response follows input order and preserves each read's result or error. |
| `answer` | Send `answer` and an ordered array of `stepIds` from successful reads in this journey. |

Both query tools put the server's exact JSON in the first MCP text block. They also return `structuredContent` when the SDK can round-trip every cell. Read the text block for JSON numbers outside the SDK's numeric range or precision.

The server enforces the same schema grants on tool calls as on the HTTP API. See the [server README](../server/README.md#http-api).

## Use the CLI

Install the client from the repository root. Set `MALLARD_URL` to the HTTPS address of your Mallard Tailscale Serve endpoint. Serve supplies your login or grant. The client uses the system's trusted CAs and also accepts a PEM bundle in `SSL_CERT_FILE`.

```sh
cargo install --locked --path rust/mallard/client
export MALLARD_URL=https://mallard.example.net
mallard context
export MALLARD_JOURNEY="$(mallard journey start 'How many calls did we receive?' --agent codex)"
mallard query 'SELECT count(*) AS calls FROM sample_calls'
```

Read the result and copy its `stepId` into `STEP_ID`. For a count of three, run `mallard answer 'Three calls.' --step "$STEP_ID"`. Repeat `--step` for more citations. Unset `MALLARD_JOURNEY` to run standalone reads. Use `--params '[42]'` to bind positional SQL parameters.

JSON queries and MCP results use the server's [typed response](../server/README.md). Columns carry DuckDB SQL types. Positional rows preserve duplicate names and exact values. The default is 50 rows and 64 KiB per read. Use `--max-rows N` to change the row limit. When `truncated` is true, filter or aggregate the query to see more.

Use `mallard query --arrow result.arrow 'SELECT * FROM sample_calls'` to save the original Arrow IPC stream to a new file. File exports use the server's limits. With `--max-rows` they can save a partial result. The command prints the snapshot, journey step ID when applicable, and truncation status.
