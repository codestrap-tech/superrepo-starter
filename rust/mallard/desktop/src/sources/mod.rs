pub mod accounts;
pub mod keychain;
pub mod source_picker;

use mallard_sources::{Location, Source, duckdb_file::DuckDbFile, foundry::Foundry, lake::Lake};

use accounts::Account;

pub(crate) fn open(location: &Location) -> Result<Source, String> {
    match location {
        Location::Lake(url) => Lake::new(url, true)
            .map(Source::Lake)
            .map_err(|e| format!("{e:#}")),
        Location::DuckDbFile(path) => Ok(Source::DuckDbFile(DuckDbFile::new(path))),
        Location::Foundry(url) => {
            let account = Account::foundry(url).map_err(|e| format!("{e:#}"))?;
            let token = account
                .secret()
                .map_err(|e| format!("{e:#}"))?
                .ok_or_else(|| "There’s no saved Foundry token for this stack.".to_owned())?;
            Foundry::new(url, token.expose())
                .map(Source::Foundry)
                .map_err(|e| format!("{e:#}"))
        }
    }
}
