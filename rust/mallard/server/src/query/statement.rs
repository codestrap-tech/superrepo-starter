pub use mallard_sql::policy::{Refusal, check, check_schemas};

pub(super) fn refusal_message(refusal: &Refusal) -> String {
    match refusal {
        Refusal::Syntax { message, .. } => message.clone(),
        Refusal::NotOneSelect => {
            "The query endpoint accepts one read-only SELECT. Send each SELECT separately.".into()
        }
        Refusal::Statement(kind) => format!(
            "The query contains a {kind} statement. Remove it and submit one read-only SELECT."
        ),
        Refusal::Qualified(name) => format!(
            "The query qualifies function {name} with a catalog or schema. Call an allowed function \
            by its unqualified name."
        ),
        Refusal::Function(name) => {
            if matches!(
                name.as_str(),
                "ducklake_table_changes" | "ducklake_table_insertions" | "ducklake_table_deletions"
            ) {
                return format!(
                    "The call to {name} was refused. Use it in FROM and supply a permitted schema as \
                    a string literal in the second argument."
                );
            }
            if mallard_sql::policy::TABLE_FUNCTIONS.contains(&name.as_str()) {
                return format!(
                    "{name} is a table function. Call it in the FROM clause of a SELECT."
                );
            }
            let advice = match name.as_str() {
                "query" | "query_table" => "Name the lake table directly in the FROM clause.",
                "getenv" => {
                    "Environment variables are private to the server. For DuckDB settings, query duckdb_settings()."
                }
                name if name.starts_with("ducklake_") => {
                    "For snapshot history, query ducklake_snapshots('lake')."
                }
                _ => "Read a published lake table. Use duckdb_tables() to find its name.",
            };
            format!("Function {name} is unavailable in read-only queries. {advice}")
        }
        Refusal::Schema(name) => format!(
            "This identity cannot read schema {name}. Choose a permitted schema or ask the tailnet \
            admin to review the grant."
        ),
        Refusal::FilePath(name) => format!(
            "This identity cannot read file path {name}. Use a table name in a permitted lake schema."
        ),
        Refusal::Unreadable => {
            "Mallard could not verify that the query is read-only. Simplify it to one SELECT over \
            named lake tables."
                .into()
        }
    }
}
