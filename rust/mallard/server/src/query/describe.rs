use std::{collections::HashMap, sync::Arc};

use duckdb::{
    Connection,
    arrow::datatypes::{Schema, SchemaRef},
    params_from_iter,
    types::Value as DuckValue,
};
use serde_json::Value;
use tokio::sync::OwnedSemaphorePermit;

use super::{
    Lake, ReadError, ReadLimits,
    lake::{checked_statement, describe, sql_error},
    result,
};

pub(crate) struct PreparedSchema {
    pub parameters: SchemaRef,
    pub dataset: Option<SchemaRef>,
}

impl Lake {
    pub(crate) async fn prepare_read(
        &self,
        sql: String,
        denied: Vec<String>,
        limits: ReadLimits,
        slot: OwnedSemaphorePermit,
    ) -> Result<PreparedSchema, ReadError> {
        self.on_connection(limits, slot, move |conn, _| {
            let parsed = checked_statement(conn, &sql, &denied)?;
            let statement = conn.prepare(&sql).map_err(sql_error)?;
            let names = (1..=statement.parameter_count())
                .map(|i| statement.parameter_name(i))
                .collect::<duckdb::Result<Vec<_>>>()
                .map_err(sql_error)?;
            drop(statement);
            let ast: Value = serde_json::from_str(&parsed).map_err(anyhow::Error::from)?;
            let template: String = conn
                .query_row(
                    "SELECT json_serialize_sql('SELECT NULL::VARCHAR LIMIT 0')",
                    [],
                    |r| r.get(0),
                )
                .map_err(sql_error)?;
            let mut template: Value =
                serde_json::from_str(&template).map_err(anyhow::Error::from)?;
            let limit = template["statements"][0]["node"]["modifiers"].clone();
            let (parameters, guesses) = if names.is_empty() {
                (Arc::new(Schema::empty()), Vec::new())
            } else {
                let projection = &mut template["statements"][0]["node"]["select_list"];
                let fallback = projection[0].clone();
                let mut fields = vec![None; names.len()];
                let positions = names
                    .iter()
                    .enumerate()
                    .map(|(i, name)| (name.as_str(), i))
                    .collect();
                parameter_casts(&ast, &positions, &fallback["child"], &mut fields);
                let guesses = fields
                    .iter()
                    .map(|field| {
                        if field.is_some() {
                            DuckValue::Null
                        } else {
                            DuckValue::Text(String::new())
                        }
                    })
                    .collect::<Vec<_>>();
                let fields = fields
                    .into_iter()
                    .zip(&names)
                    .map(|(cast, name)| {
                        let mut expr = cast.unwrap_or_else(|| fallback.clone());
                        expr["alias"] = Value::String(name.clone());
                        expr
                    })
                    .collect();
                *projection = Value::Array(fields);
                (empty_schema(conn, &template, &[])?, guesses)
            };
            let mut empty = ast;
            empty["statements"][0]["node"]["modifiers"] = limit;
            let mut dataset = empty_schema(conn, &empty, &guesses);
            if matches!(dataset, Err(ReadError::Sql(_)))
                && guesses.iter().any(|p| matches!(p, DuckValue::Text(_)))
            {
                dataset = empty_schema(conn, &empty, &vec![DuckValue::Null; names.len()]);
            }
            let dataset = match dataset {
                Ok(schema) => Some(schema),
                Err(ReadError::Sql(_)) if !names.is_empty() => None,
                Err(err) => return Err(err),
            };
            Ok(PreparedSchema {
                parameters,
                dataset,
            })
        })
        .await
    }
}

fn parameter_casts(
    node: &Value,
    positions: &HashMap<&str, usize>,
    null: &Value,
    fields: &mut [Option<Value>],
) {
    match node {
        Value::Object(map) => {
            if node["class"] == "CAST"
                && node["child"]["class"] == "PARAMETER"
                && let Some(i) = node["child"]["identifier"]
                    .as_str()
                    .and_then(|name| positions.get(name))
            {
                let mut cast = node.clone();
                cast["child"] = null.clone();
                fields[*i] = Some(cast);
            }
            for child in map.values() {
                parameter_casts(child, positions, null, fields);
            }
        }
        Value::Array(list) => {
            for child in list {
                parameter_casts(child, positions, null, fields);
            }
        }
        _ => {}
    }
}

fn empty_schema(
    conn: &Connection,
    ast: &Value,
    params: &[DuckValue],
) -> Result<SchemaRef, ReadError> {
    let parsed = ast.to_string();
    let sql: String = conn
        .query_row("SELECT json_deserialize_sql(?)", [&parsed], |r| r.get(0))
        .map_err(sql_error)?;
    let types = describe(conn, &parsed, params).map_err(sql_error)?;
    let mut statement = conn.prepare(&sql).map_err(sql_error)?;
    let batches = statement
        .stream_arrow(params_from_iter(params))
        .map_err(sql_error)?;
    Ok(result::schema(&batches.get_schema(), &types)?)
}
