use std::path::Path;

use anyhow::{Context, ensure};
use duckdb::Connection;

pub const EXTERNAL_EXTENSIONS: &str = include_str!("../extensions.txt");

pub fn check(directory: &Path) -> anyhow::Result<()> {
    let directory = directory
        .canonicalize()
        .with_context(|| format!("Cannot open extension directory {}. Check MALLARD_DUCKDB_EXTENSION_DIRECTORY and its permissions", directory.display()))?;
    let conn = Connection::open_in_memory_with_flags(crate::duckdb_shared::offline_config(Some(
        &directory,
    ))?)?;
    conn.execute_batch("SET TimeZone = 'America/New_York';")
        .context("The bundled ICU extension could not set a named time zone. Check the DuckDB build for ICU support")?;
    for name in EXTERNAL_EXTENSIONS.lines() {
        conn.execute_batch(&format!("LOAD {name};"))
            .with_context(|| format!("Cannot load {name} from {}. Install the signed extension for this DuckDB version", directory.display()))?;
        let path: String = conn.query_row(
            "SELECT install_path FROM duckdb_extensions() WHERE extension_name = ? AND loaded",
            [name],
            |row| row.get(0),
        )?;
        ensure!(
            Path::new(&path).starts_with(&directory),
            "Extension {name} was expected under {} but loaded from {path}. Check \
                MALLARD_DUCKDB_EXTENSION_DIRECTORY in the image.",
            directory.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_icu_handles_a_daylight_saving_transition_offline() {
        let config = duckdb::Config::default()
            .with("autoload_known_extensions", "false")
            .unwrap()
            .with("enable_external_access", "false")
            .unwrap();
        let conn = Connection::open_in_memory_with_flags(config).unwrap();
        let hours: i64 = conn
            .query_row(
                "SELECT date_diff('hour', TIMESTAMPTZ '2024-03-10 00:00:00 America/New_York',
                                          TIMESTAMPTZ '2024-03-11 00:00:00 America/New_York')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(hours, 23);
    }
}
