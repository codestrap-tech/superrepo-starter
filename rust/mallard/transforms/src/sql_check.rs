use std::ffi::{CStr, CString, c_char};

use anyhow::{Context, bail, ensure};
use duckdb::ffi;

const ALLOWED: &[(ffi::duckdb_statement_type, &str)] = &[
    (
        ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_SELECT,
        "SELECT",
    ),
    (
        ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_INSERT,
        "INSERT",
    ),
    (
        ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_UPDATE,
        "UPDATE",
    ),
    (
        ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_DELETE,
        "DELETE",
    ),
    (
        ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_CREATE,
        "CREATE",
    ),
    (
        ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_ALTER,
        "ALTER",
    ),
    (
        ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_DROP,
        "DROP",
    ),
];

pub struct SqlCheck {
    db: ffi::duckdb_database,
    con: ffi::duckdb_connection,
    folder: std::path::PathBuf,
}

impl SqlCheck {
    pub fn open() -> anyhow::Result<Self> {
        let folder =
            std::env::temp_dir().join(format!("mallard-sql-check-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder)?;
        let folder = folder.canonicalize()?;
        std::fs::write(folder.join("batch.json"), "")?;
        let mut check = Self {
            db: std::ptr::null_mut(),
            con: std::ptr::null_mut(),
            folder,
        };
        // SAFETY: each handle is checked after it is made and closed in `drop`.
        unsafe {
            ensure!(
                ffi::duckdb_open(std::ptr::null(), &mut check.db) == ffi::DuckDBSuccess,
                "Mallard could not open DuckDB to validate the SQL. Ask the operator to check the SQL validator"
            );
            ensure!(
                ffi::duckdb_connect(check.db, &mut check.con) == ffi::DuckDBSuccess,
                "Mallard could not connect to the SQL validator. Ask the operator to check DuckDB"
            );
        }
        let folder = check.folder.display().to_string().replace('\'', "''");
        check.query(&format!(
            "SET autoinstall_known_extensions = false;
             SET autoload_known_extensions = false;
             ATTACH ':memory:' AS lake;
             USE lake;
             SET VARIABLE batch_paths = ['{folder}/batch.json'];
             SET allowed_directories = ['{folder}/'];
             SET enable_external_access = false;
             SET lock_configuration = true;"
        ))?;
        Ok(check)
    }

    pub fn script(&self, name: &str, sql: &str) -> anyhow::Result<()> {
        let statements = self.statements(name, sql)?;
        ensure!(
            statements.len() == mallard_sql::lineage::split(sql).len(),
            "Cannot account for every SQL statement"
        );
        for (index, statement) in statements.iter().enumerate() {
            if let Err(err) = statement {
                let execute = err.starts_with("Binder Error: Prepared statement");
                ensure!(
                    !execute
                        && (err.starts_with("Binder Error") || err.starts_with("Catalog Error")),
                    "{name}, statement {}: {err}",
                    index + 1
                );
            }
        }
        Ok(())
    }

    pub fn select(&self, name: &str, sql: &str) -> anyhow::Result<()> {
        let statements = self.statements(name, sql)?;
        ensure!(
            statements.len() == 1,
            "Check {name} contains {} statements. Put exactly one SELECT in each check file.",
            statements.len()
        );
        let serialized = self.query_text(&format!(
            "SELECT json_serialize_sql('{}')",
            sql.replace('\'', "''")
        ))?;
        let serialized: serde_json::Value = serde_json::from_str(&serialized)?;
        ensure!(
            serialized["error"] == false,
            "{name} must be one SELECT: {}",
            serialized["error_message"]
        );
        Ok(())
    }

    fn statements(&self, name: &str, sql: &str) -> anyhow::Result<Vec<Result<(), String>>> {
        let text = CString::new(sql).with_context(|| {
            format!("SQL file {name} contains a NUL byte. Remove it and try again")
        })?;
        let mut extracted: ffi::duckdb_extracted_statements = std::ptr::null_mut();
        // SAFETY: `extracted` and each prepared statement are destroyed before returning.
        unsafe {
            let count = ffi::duckdb_extract_statements(self.con, text.as_ptr(), &mut extracted);
            let outcome = (|| {
                if count == 0 {
                    let err = ffi::duckdb_extract_statements_error(extracted);
                    if err.is_null() {
                        bail!(
                            "SQL file {name} contains no statements. Add the intended SQL or \
                                remove the file from the manifest."
                        );
                    }
                    bail!("{name}: {}", CStr::from_ptr(err).to_string_lossy());
                }
                let mut statements = Vec::new();
                for index in 0..count {
                    let mut prepared: ffi::duckdb_prepared_statement = std::ptr::null_mut();
                    let state = ffi::duckdb_prepare_extracted_statement(
                        self.con,
                        extracted,
                        index,
                        &mut prepared,
                    );
                    let outcome = if state == ffi::DuckDBSuccess {
                        let kind = ffi::duckdb_prepared_statement_type(prepared);
                        ALLOWED
                            .iter()
                            .any(|(allowed, _)| *allowed == kind)
                            .then_some(())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "{name}, statement {}: a {} statement; transforms may hold only {}",
                                    index + 1,
                                    kind_name(kind),
                                    ALLOWED
                                        .iter()
                                        .map(|(_, n)| *n)
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            })
                            .map(Ok)
                    } else {
                        let err = ffi::duckdb_prepare_error(prepared);
                        Ok(Err(if err.is_null() {
                            "DuckDB could not prepare the statement and returned no diagnostic. \
                                Check its syntax and referenced names."
                                .to_owned()
                        } else {
                            CStr::from_ptr(err).to_string_lossy().into_owned()
                        }))
                    };
                    ffi::duckdb_destroy_prepare(&mut prepared);
                    statements.push(outcome?);
                }
                Ok(statements)
            })();
            ffi::duckdb_destroy_extracted(&mut extracted);
            outcome
        }
    }

    fn query(&self, sql: &str) -> anyhow::Result<()> {
        self.query_text(sql).map(|_| ())
    }

    fn query_text(&self, sql: &str) -> anyhow::Result<String> {
        let text = CString::new(sql)?;
        // SAFETY: the result is destroyed before returning.
        unsafe {
            let mut result: ffi::duckdb_result = std::mem::zeroed();
            let state = ffi::duckdb_query(self.con, text.as_ptr(), &mut result);
            let outcome = if state == ffi::DuckDBSuccess {
                let value: *mut c_char = if ffi::duckdb_row_count(&mut result) > 0 {
                    ffi::duckdb_value_varchar(&mut result, 0, 0)
                } else {
                    std::ptr::null_mut()
                };
                let text = if value.is_null() {
                    String::new()
                } else {
                    let text = CStr::from_ptr(value).to_string_lossy().into_owned();
                    ffi::duckdb_free(value.cast());
                    text
                };
                Ok(text)
            } else {
                Err(anyhow::anyhow!(
                    "{}",
                    CStr::from_ptr(ffi::duckdb_result_error(&mut result)).to_string_lossy()
                ))
            };
            ffi::duckdb_destroy_result(&mut result);
            outcome
        }
    }
}

impl Drop for SqlCheck {
    fn drop(&mut self) {
        // SAFETY: both handles came from `open`; DuckDB ignores null ones.
        unsafe {
            ffi::duckdb_disconnect(&mut self.con);
            ffi::duckdb_close(&mut self.db);
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn kind_name(kind: ffi::duckdb_statement_type) -> String {
    let names = [
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_TRANSACTION,
            "TRANSACTION",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_PREPARE,
            "PREPARE",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_EXECUTE,
            "EXECUTE",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_ATTACH,
            "ATTACH",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_DETACH,
            "DETACH",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_LOAD,
            "LOAD",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_EXTENSION,
            "EXTENSION",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_EXPORT,
            "EXPORT",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_COPY,
            "COPY",
        ),
        (ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_SET, "SET"),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_VARIABLE_SET,
            "SET VARIABLE",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_CALL,
            "CALL",
        ),
        (
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_PRAGMA,
            "PRAGMA",
        ),
    ];
    names
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or_else(|| format!("kind {kind}"), |(_, n)| (*n).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(check: &SqlCheck, sql: &str) -> String {
        match check.script("steps", sql) {
            Ok(()) => panic!("accepted {sql:?}"),
            Err(err) => format!("{err:#}"),
        }
    }

    #[test]
    fn a_commit_after_a_carriage_return_is_refused() {
        let check = SqlCheck::open().unwrap();
        let err = refused(&check, "INSERT INTO invoices SELECT 1 -- note\r; COMMIT;");
        assert!(
            err.contains("statement 2: a TRANSACTION statement"),
            "{err}"
        );
        let err = refused(&check, "INSERT INTO invoices SELECT 1 -- note\r; ROLLBACK;");
        assert!(err.contains("TRANSACTION"), "{err}");
    }

    #[test]
    fn prepare_and_execute_are_refused() {
        let check = SqlCheck::open().unwrap();
        for (sql, why) in [
            (
                "PREPARE p AS COMMIT; EXECUTE p;",
                "TRANSACTION_STATEMENT is not a preparable statement",
            ),
            ("PREPARE p AS SELECT 1; EXECUTE p;", "a PREPARE statement"),
            ("EXECUTE p;", "Prepared statement \"p\" does not exist"),
        ] {
            let err = refused(&check, sql);
            assert!(err.contains(why), "{sql}: {err}");
        }
    }

    #[test]
    fn only_transform_statements_are_allowed() {
        let check = SqlCheck::open().unwrap();
        for (sql, why) in [
            ("BEGIN", "TRANSACTION"),
            ("START TRANSACTION", "TRANSACTION"),
            ("/* note */ COMMIT", "TRANSACTION"),
            ("COMMIT WORK", "TRANSACTION"),
            ("END WORK", "TRANSACTION"),
            ("ROLLBACK", "TRANSACTION"),
            ("ABORT", "TRANSACTION"),
            ("ATTACH ':memory:' AS other", "ATTACH"),
            ("DETACH lake", "DETACH"),
            ("LOAD httpfs", "LOAD"),
            ("INSTALL httpfs", "LOAD"),
            ("EXPORT DATABASE '/tmp/mallard-export'", "Permission Error"),
            ("COPY FROM DATABASE lake TO memory", "PRAGMA"),
            (
                "COPY (SELECT 1) TO '/tmp/mallard-copy.csv'",
                "Permission Error",
            ),
            ("SET threads = 1", "SET"),
            ("SET VARIABLE x = 1", "SET"),
            ("PRAGMA enable_progress_bar", "SET"),
            ("CALL pragma_version()", "CALL"),
            ("BEGIN nonsense", "Parser Error"),
            ("SELECT 1; /* unterminated", "Parser Error"),
        ] {
            let err = refused(&check, sql);
            assert!(err.contains(why), "{sql}: {err}");
        }
        check
            .script(
                "steps",
                "CREATE OR REPLACE TEMP TABLE staged AS SELECT * FROM batch_files;
                 DELETE FROM invoices WHERE source_uri IN (SELECT source_uri FROM staged);
                 INSERT INTO invoices SELECT * FROM staged;
                 CREATE OR REPLACE TEMP MACRO id_of(x) AS x.id;",
            )
            .unwrap();
    }

    #[test]
    fn a_check_is_one_select() {
        let check = SqlCheck::open().unwrap();
        check
            .select("c", "SELECT id FROM invoices WHERE id IS NULL")
            .unwrap();
        for sql in [
            "SELECT 1; SELECT 2",
            "SELECT 1 -- note\r; SELECT 2",
            "DELETE FROM invoices",
            "COMMIT",
        ] {
            assert!(check.select("c", sql).is_err(), "{sql:?}");
        }
    }
}
