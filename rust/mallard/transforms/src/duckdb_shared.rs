use std::path::Path;

pub fn offline_config(extension_directory: Option<&Path>) -> duckdb::Result<duckdb::Config> {
    let config = duckdb::Config::default()
        .with("autoinstall_known_extensions", "false")?
        .with("autoload_known_extensions", "false")?;
    match extension_directory {
        Some(dir) => config.with("extension_directory", dir.to_string_lossy()),
        None => Ok(config),
    }
}

pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
