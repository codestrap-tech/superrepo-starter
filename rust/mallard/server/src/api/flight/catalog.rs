use super::{Caller, Flight, internal, sql, status};
use crate::duckdb_shared::ident;
use arrow_array::{RecordBatch, cast::AsArray};
use arrow_flight::sql::{
    CommandGetDbSchemas, CommandGetTables, SqlInfo,
    metadata::{SqlInfoData, SqlInfoDataBuilder},
};
use duckdb::arrow::datatypes::{DataType, Field, Schema};
use std::{
    collections::BTreeSet,
    sync::{Arc, LazyLock},
};
use tonic::Status;

pub(super) static INFO: LazyLock<SqlInfoData> = LazyLock::new(|| {
    let mut b = SqlInfoDataBuilder::new();
    b.append(SqlInfo::FlightSqlServerName, "Mallard");
    b.append(SqlInfo::FlightSqlServerVersion, env!("CARGO_PKG_VERSION"));
    b.append(SqlInfo::FlightSqlServerArrowVersion, "1.3");
    b.append(SqlInfo::FlightSqlServerReadOnly, true);
    b.append(SqlInfo::FlightSqlServerSql, true);
    b.append(SqlInfo::FlightSqlServerSubstrait, false);
    b.append(SqlInfo::FlightSqlServerTransaction, 0i32);
    b.append(SqlInfo::SqlIdentifierQuoteChar, "\"");
    b.append(SqlInfo::SqlSearchStringEscape, "\\");
    b.append(SqlInfo::SqlCatalogAtStart, true);
    b.append(SqlInfo::SqlCatalogTerm, "catalog");
    b.append(SqlInfo::SqlSchemaTerm, "schema");
    b.build().expect("static Flight SQL information")
});

pub(super) fn primary_keys() -> RecordBatch {
    use DataType::{Int32, Utf8};
    RecordBatch::new_empty(Arc::new(Schema::new(vec![
        Field::new("catalog_name", Utf8, true),
        Field::new("db_schema_name", Utf8, true),
        Field::new("table_name", Utf8, false),
        Field::new("column_name", Utf8, false),
        Field::new("key_name", Utf8, true),
        Field::new("key_sequence", Int32, false),
    ])))
}

pub(super) fn foreign_keys() -> RecordBatch {
    use DataType::{Int32, UInt8, Utf8};
    RecordBatch::new_empty(Arc::new(Schema::new(vec![
        Field::new("pk_catalog_name", Utf8, true),
        Field::new("pk_db_schema_name", Utf8, true),
        Field::new("pk_table_name", Utf8, false),
        Field::new("pk_column_name", Utf8, false),
        Field::new("fk_catalog_name", Utf8, true),
        Field::new("fk_db_schema_name", Utf8, true),
        Field::new("fk_table_name", Utf8, false),
        Field::new("fk_column_name", Utf8, false),
        Field::new("key_sequence", Int32, false),
        Field::new("fk_key_name", Utf8, true),
        Field::new("pk_key_name", Utf8, true),
        Field::new("update_rule", UInt8, false),
        Field::new("delete_rule", UInt8, false),
    ])))
}

impl Flight {
    async fn visible(&self, caller: &Caller) -> Result<Arc<mallard_protocol::Catalog>, Status> {
        let view = tokio::time::timeout(
            self.app.config.read_limits.timeout,
            self.app.catalog.view(&self.app.lake, caller.denied_schemas()),
        ).await.map_err(|_| Status::deadline_exceeded("The lake catalog did not respond before the read timeout. Retry the catalog request."))?.map_err(internal)?;
        Ok(view.catalog)
    }

    pub(super) async fn schemas(
        &self,
        cmd: CommandGetDbSchemas,
        caller: &Caller,
    ) -> Result<RecordBatch, Status> {
        let catalog = self.visible(caller).await?;
        let mut b = cmd.into_builder();
        for schema in catalog
            .tables
            .iter()
            .map(|t| &t.schema)
            .collect::<BTreeSet<_>>()
        {
            b.append("lake", schema);
        }
        b.build().map_err(internal)
    }

    pub(super) async fn tables(
        &self,
        cmd: CommandGetTables,
        caller: &Caller,
    ) -> Result<RecordBatch, Status> {
        let catalog = self.visible(caller).await?;
        let mut names = CommandGetTables {
            include_schema: false,
            ..cmd.clone()
        }
        .into_builder();
        let empty = Schema::empty();
        for t in &catalog.tables {
            names
                .append("lake", &t.schema, &t.name, "TABLE", &empty)
                .map_err(internal)?;
        }
        let names = names.build().map_err(internal)?;
        if names.num_rows() > self.app.config.read_limits.max_rows as usize {
            return Err(super::catalog_too_large());
        }
        if !cmd.include_schema {
            return Ok(names);
        }
        let schemas = names.column(1).as_string::<i32>();
        let tables = names.column(2).as_string::<i32>();
        let mut b = cmd.into_builder();
        let limits = self.app.limits.for_request(None, None);
        tokio::time::timeout(limits.timeout, async {
            for i in 0..names.num_rows() {
                let (schema, table) = (schemas.value(i), tables.value(i));
                let sql = format!(
                    "SELECT * FROM lake.{}.{} AT (VERSION => {})",
                    ident(schema),
                    ident(table),
                    catalog.snapshot_id
                );
                let description = self
                    .app
                    .lake
                    .prepare_read(
                        sql,
                        caller.denied_schemas().to_vec(),
                        limits,
                        self.app.limits.slot().await,
                    )
                    .await
                    .map_err(sql::bad_request)
                    .map_err(status)?;
                let fields = description
                    .dataset
                    .ok_or_else(|| internal("missing table schema"))?;
                b.append("lake", schema, table, "TABLE", &fields)
                    .map_err(internal)?;
            }
            b.build().map_err(internal)
        })
        .await
        .map_err(|_| {
            Status::deadline_exceeded(
                "Describing the catalog timed out. Narrow the table or schema filter.",
            )
        })?
    }
}
