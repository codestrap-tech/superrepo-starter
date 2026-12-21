# Mallard operations

## Tailnet listener

Run the query process and Tailscale Serve in a dedicated network namespace. Serve forwards HTTPS on port 443 to `http://127.0.0.1:8480` for REST, MCP and Flight SQL. Enable the Mallard app capability for tagged clients. Leave Flight credentials empty.

Keep these ports off the host network. Mallard trusts identity headers from Serve, so every process sharing that loopback network must be trusted. Run the Cloudflare connector in its own namespace. Give it a dedicated network shared only with Mallard. Set `MALLARD_CLOUDFLARE_ADDR` to Mallard’s private IPv4 address on that network and a port. Point the connector at that address and port. Leave the database and tailnet listener on loopback.

The Cloudflare listener also accepts loopback for local tests. It must always use a different address and port combination from `MALLARD_HTTP_ADDR`.

## Back up and restore

The production stack keeps Postgres under `/srv/mallard/postgres` and mounts `/srv/mallard/lake` as `/lake`. The `dump` service writes `/backups/lake-YYYY-MM-DD.dump` on the `backups` volume at 03:30 UTC and keeps eight days locally.

Run `mallard-server backup --dumps /backups` with the common configuration and read access to the lake and dump volumes. Set `MALLARD_BACKUP_{ACCOUNT_ID,BUCKET,ACCESS_KEY_ID,SECRET_ACCESS_KEY}` for its private R2 bucket.

Each hourly pass uploads data files under `lake/` and completed `.dump` files under `postgres/`, preserving relative paths. It waits until files are ten minutes old, skips objects already stored at the same size and leaves older objects in place.

**Restore onto a fresh stack.**

1. Start only Postgres. Let [postgres-init.sql](../deploy/postgres-init.sql) create the roles, grants and empty `lake` database. In production Postgres listens on `127.0.0.1:5433`.
2. Download the latest completed `postgres/lake-YYYY-MM-DD.dump`. Connect as the database administrator to the **new** stack and run the command below with that file. The clean step replaces objects created by initialization.

   ```sh
   pg_restore --exit-on-error --clean --if-exists -h 127.0.0.1 -p 5433 -U postgres -d lake lake-YYYY-MM-DD.dump
   ```

3. Copy the contents of the backup's `lake/` prefix into `/srv/mallard/lake`. Keep the relative paths, the original in-container `MALLARD_DATA_PATH` and the loader's write access. The catalog names these files.
4. Start the loader, then the query process. Read a known table through `POST /sql` and inspect restored runs through `GET /transforms/{project}/{name}/runs` before resuming scheduled loads. A health response alone only confirms the listener is up.

If the Parquet backup is lost, recover copied tables from Basin or Glue and reload surviving inputs from R2. Check each source's retention window. The Postgres dump holds the catalog and job history.

## Check a running server

Scrape `/metrics` on the host's Tailscale address. Production uses port 9480 for query, 9481 for load and 9482 for backup. Each process writes JSON logs to stdout. See the [query and loader metrics](../src/telemetry.rs) and the [backup metrics](../src/load/backup.rs).

| Operator question | Where to look |
| --- | --- |
| Is the load current? | Check lastSuccessAt, consecutiveFailures and blockedBy in `GET /transforms`. An empty scan clears source listing errors. Load and check failures still block copies and downstream work until a successful load. |
| Is work stuck? | Inspect `mallard_transform_oldest_queued_seconds` and `mallard_transform_last_failure_timestamp_seconds`. Open the run for its failing step. |
| Did a copy fail? | Check copy steps in the run detail. Correct the target and let the loader retry. |
| Is the backup current? | Check `mallard_backup_last_success_timestamp_seconds` and confirm that both R2 prefixes have the expected files. A successful pass can upload zero files. |
| Which read or load was slow? | Pass a W3C `traceparent`. Use the run ID to inspect loader steps. Search for `mallard-query`, `mallard-load` or `mallard-backup`. `query_log` records successful `/sql` reads, their labels, snapshot and trace ID. `RUST_LOG` filters logs independently of trace export. |

Production gives query and load up to eight CPUs each. Their container memory limits are 8 GiB and 4 GiB, with DuckDB set to `7GB` and `3GB` respectively. Only the loader spills to disk. New Parquet row groups use an 8 MB target. Existing files keep their row groups until rewritten.

For an access token the Cloudflare listener refuses, check its RS256 signature, issuer, subject, expiration, `nbf` when present, and any configured audience. Clock leeway is 30 seconds. Signing keys are fresh for ten minutes. If a fetch fails, cached keys can still verify known tokens for up to 24 hours from the last successful fetch.

## Upgrading transform sources

Keep the loader's bucket names and connection settings unchanged for the first start. The loader binds each saved file source to that connection and, for R2, to the configured Cloudflare account. A missing bucket stops the upgrade. Restore its configuration and restart the loader. Check the saved bindings with [`mallard plan`](../../client/README.md#plan-and-apply-changes) before making any changes.

A catalog that still has unimported pipeline bundles must first complete the import with the previous release. Keep the old pipeline writer off once the catalog uses transforms. The current loader uses the transform file ledger and copy progress.
