use duckdb::Connection;
pub use mallard_transforms::duckdb_shared::{ident, offline_config, quote};

pub type SnapshotId = i64;

pub fn current_snapshot(conn: &Connection) -> duckdb::Result<SnapshotId> {
    conn.query_row(
        "SELECT id FROM ducklake_current_snapshot('lake')",
        [],
        |row| row.get(0),
    )
}
