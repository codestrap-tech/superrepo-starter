WITH snapshots AS MATERIALIZED (
    SELECT snapshot_id, snapshot_time, changes
    FROM ducklake_snapshots('lake') WHERE snapshot_id <= $1
), events AS (
    SELECT snapshot_id, unnest(map_entries(changes)) AS event FROM snapshots
), writes AS (
    SELECT snapshot_id, try_cast(unnest(CASE WHEN len(event.value) > 0 THEN event.value ELSE [NULL] END) AS BIGINT) AS table_id
    FROM events WHERE event.key IN (
        'tables_inserted_into', 'tables_deleted_from', 'inlined_insert', 'inlined_delete', 'tables_altered'
    )
), history AS (
    -- Be conservative about expired snapshots and change types this server does not know.
    SELECT count(*) = $1 - $2 AND coalesce(bool_and(
        coalesce(cardinality(changes), 0) > 0 AND list_has_all([
            'schemas_created', 'tables_created', 'tables_inserted_into', 'tables_deleted_from',
            'inlined_insert', 'inlined_delete', 'tables_altered'
        ], map_keys(changes))
    ), true) AND NOT EXISTS (
        SELECT 1 FROM writes WHERE snapshot_id > $2 AND table_id IS NULL
    ) AS complete
    FROM snapshots WHERE snapshot_id > $2
), last_write AS (
    SELECT table_id, max(snapshot_id) AS snapshot_id FROM writes GROUP BY table_id
), freshness AS (
    SELECT s.schema_name, t.table_name, t.table_id, greatest(t.begin_snapshot, w.snapshot_id) AS revision,
           strftime(h.snapshot_time AT TIME ZONE 'UTC', '%Y-%m-%dT%H:%M:%S.%fZ') AS updated_at
    FROM __ducklake_metadata_lake.ducklake.ducklake_table t
    JOIN __ducklake_metadata_lake.ducklake.ducklake_schema s USING (schema_id)
    LEFT JOIN last_write w USING (table_id)
    LEFT JOIN snapshots h ON h.snapshot_id = greatest(t.begin_snapshot, w.snapshot_id)
    WHERE t.begin_snapshot <= $1 AND (t.end_snapshot IS NULL OR t.end_snapshot > $1)
      AND s.begin_snapshot <= $1 AND (s.end_snapshot IS NULL OR s.end_snapshot > $1)
)
SELECT t.schema_name, t.table_name, t.comment, f.updated_at, c.column_name, c.data_type, c.comment,
       f.table_id, f.revision, history.complete
FROM duckdb_tables() t CROSS JOIN history
JOIN duckdb_columns() c USING (database_name, schema_name, table_name)
LEFT JOIN freshness f USING (schema_name, table_name)
WHERE t.database_name = 'lake' AND NOT t.internal
ORDER BY t.schema_name, t.table_name, c.column_index
