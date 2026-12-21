mod catalog;
mod parameters;

use std::{io::Cursor, pin::Pin, sync::Arc, time::Duration};

use arrow_array::RecordBatch;
use arrow_flight::{
    Action, FlightDescriptor, FlightEndpoint, FlightInfo, HandshakeRequest, HandshakeResponse,
    Ticket,
    decode::FlightRecordBatchStream,
    encode::{DictionaryHandling, FlightDataEncoderBuilder},
    error::FlightError,
    flight_service_server::{FlightService, FlightServiceServer},
    sql::{
        server::{FlightSqlService, PeekableFlightDataStream},
        *,
    },
};
use arrow_ipc::{reader::StreamReader, writer::StreamWriter};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    middleware::{self, Next},
    response::Response as HttpResponse,
};
use futures::{Stream, TryStreamExt, stream};
use mallard_protocol::{
    CACHED_HEADER, Format, SNAPSHOT_HEADER, STEP_HEADER, STEP_ID_HEADER, SqlRequest,
    TRUNCATED_HEADER, journeys::Owner,
};
use moka::{future::Cache, policy::EvictionPolicy};
use prost::Message;
use tonic::{Request, Response, Status, Streaming};
use uuid::Uuid;

use super::{ApiError, Caller, Scope, sql};
use crate::query::{App, Rows};
use parameters::Bindings;

const INPUT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone)]
struct Flight {
    app: App,
    results: Cache<Uuid, Owned<Bytes>>,
    prepared: Cache<Uuid, Owned<Arc<Prepared>>>,
}

#[derive(Clone)]
struct Owned<T> {
    owner: Owner,
    value: T,
}

#[derive(Clone)]
struct Prepared {
    sql: Arc<str>,
    parameter_count: usize,
    journey: Option<Uuid>,
    bindings: Option<Bindings>,
}

pub(super) fn router(app: &App) -> Router<App> {
    let service = Flight {
        app: app.clone(),
        results: Cache::builder()
            .eviction_policy(EvictionPolicy::lru())
            .max_capacity(
                (app.config.read_limits.max_bytes as u64)
                    .saturating_mul(app.config.read_limits.concurrent_reads as u64 + 1)
                    .max(1 << 20),
            )
            .weigher(|_, v: &Owned<Bytes>| (v.value.len() + 256).try_into().unwrap_or(u32::MAX))
            .time_to_live(Duration::from_secs(120))
            .build(),
        prepared: Cache::builder()
            .eviction_policy(EvictionPolicy::lru())
            .max_capacity(32 << 20)
            .weigher(|_, v: &Owned<Arc<Prepared>>| {
                (256 + v.value.sql.len() + v.value.bindings.as_ref().map_or(0, |b| b.bytes))
                    .try_into()
                    .unwrap_or(u32::MAX)
            })
            .time_to_idle(Duration::from_secs(600))
            .build(),
    };
    Router::new()
        .route_service(
            "/arrow.flight.protocol.FlightService/{*rpc}",
            FlightServiceServer::new(service).max_decoding_message_size(INPUT_BYTES),
        )
        .route_layer(middleware::from_fn_with_state(app.clone(), authenticate))
}

async fn authenticate(
    State(app): State<App>,
    request: axum::extract::Request,
    next: Next,
) -> HttpResponse {
    use axum::extract::FromRequestParts;
    let (mut parts, body) = request.into_parts();
    match Caller::from_request_parts(&mut parts, &app)
        .await
        .and_then(|caller| {
            caller.require(Scope::Read)?;
            Ok(caller)
        }) {
        Ok(caller) => {
            parts.extensions.insert(caller);
            next.run(axum::http::Request::from_parts(parts, body)).await
        }
        Err(e) => status(e).into_http::<axum::body::Body>(),
    }
}

fn status(error: ApiError) -> Status {
    match error {
        ApiError::Unauthenticated(s) => Status::unauthenticated(s),
        ApiError::Forbidden(s) => Status::permission_denied(s),
        ApiError::NotFound(s) => Status::not_found(s),
        ApiError::Conflict(s) => Status::failed_precondition(s),
        ApiError::Timeout(s) => Status::deadline_exceeded(s),
        ApiError::BadRequest(s) => Status::invalid_argument(s),
        ApiError::Read(err) => match err {
            crate::query::ReadError::TooLarge(_) | crate::query::ReadError::TooManyRows(_) => {
                Status::resource_exhausted(err.to_string())
            }
            _ => Status::permission_denied(err.to_string()),
        },
        ApiError::BadSql { message, .. } => Status::invalid_argument(message),
        ApiError::Unavailable => Status::unavailable(error.to_string()),
        ApiError::Internal(e) => internal(e),
    }
}

fn internal(error: impl std::fmt::Display) -> Status {
    tracing::error!(%error, "Flight SQL request failed");
    Status::internal(
        "Mallard could not complete this Flight SQL request. Check the query process log.",
    )
}

fn caller<T>(request: &Request<T>) -> Result<&Caller, Status> {
    request.extensions().get().ok_or_else(|| {
        Status::unauthenticated(
            "Connect through Tailscale Serve with a login or a Mallard query grant.",
        )
    })
}

fn journey<T>(request: &Request<T>) -> Result<Option<Uuid>, Status> {
    let values = request.metadata().get_all("journeyid");
    let mut ids = values.iter();
    let Some(id) = ids.next() else {
        return Ok(None);
    };
    if ids.next().is_some() {
        return Err(Status::invalid_argument("Send one journeyId header."));
    }
    id.to_str()
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Some)
        .ok_or_else(|| {
            Status::invalid_argument("Pass the UUID of the journey in the journeyId header.")
        })
}

fn autocommit(transaction: &Option<Bytes>) -> Result<(), Status> {
    if transaction.is_some() {
        return Err(Status::unimplemented(
            "Mallard reads use their own snapshot. Submit the read in autocommit mode.",
        ));
    }
    Ok(())
}

fn catalog_too_large() -> Status {
    Status::resource_exhausted(
        "The catalog result exceeds the server read limit. Narrow the catalog, schema or table filter.",
    )
}

fn missing() -> Status {
    Status::not_found(
        "This Flight handle is unavailable for this identity. Prepare or execute the query again.",
    )
}

async fn lookup<T: Clone + Send + Sync + 'static>(
    cache: &Cache<Uuid, Owned<T>>,
    handle: &[u8],
    owner: &Owner,
) -> Result<(Uuid, T), Status> {
    let key = Uuid::from_slice(handle).map_err(|_| missing())?;
    let entry = cache
        .get(&key)
        .await
        .filter(|e| &e.owner == owner)
        .ok_or_else(missing)?;
    Ok((key, entry.value))
}

impl Flight {
    async fn issue(
        &self,
        request: Request<FlightDescriptor>,
        ipc: Vec<u8>,
        count: usize,
    ) -> Result<Response<FlightInfo>, Status> {
        let owner = caller(&request)?.journey_owner().map_err(status)?;
        let schema = StreamReader::try_new(ipc.as_slice(), None)
            .map_err(internal)?
            .schema();
        let key = Uuid::new_v4();
        let ticket = TicketStatementQuery {
            statement_handle: Bytes::copy_from_slice(key.as_bytes()),
        };
        let info = FlightInfo::new()
            .try_with_schema(&schema)
            .map_err(internal)?
            .with_descriptor(request.into_inner())
            .with_total_records(count as i64)
            .with_total_bytes(ipc.len() as i64)
            .with_ordered(true)
            .with_endpoint(
                FlightEndpoint::new().with_ticket(Ticket::new(ticket.as_any().encode_to_vec())),
            );
        self.results
            .insert(
                key,
                Owned {
                    owner,
                    value: Bytes::from(ipc),
                },
            )
            .await;
        Ok(Response::new(info))
    }

    async fn metadata(
        &self,
        request: Request<FlightDescriptor>,
        batch: RecordBatch,
    ) -> Result<Response<FlightInfo>, Status> {
        let limits = self.app.config.read_limits;
        if batch.num_rows() > limits.max_rows as usize {
            return Err(catalog_too_large());
        }
        let mut ipc = Vec::new();
        let mut writer = StreamWriter::try_new(&mut ipc, batch.schema_ref()).map_err(internal)?;
        writer.write(&batch).map_err(internal)?;
        writer.finish().map_err(internal)?;
        drop(writer);
        if ipc.len() > limits.max_bytes {
            return Err(catalog_too_large());
        }
        self.issue(request, ipc, batch.num_rows()).await
    }

    async fn query(
        &self,
        req: Request<FlightDescriptor>,
        sql_text: &str,
        bindings: Option<&Bindings>,
        previous_journey: Option<Uuid>,
    ) -> Result<Response<FlightInfo>, Status> {
        let who = caller(&req)?.clone();
        let request = SqlRequest {
            sql: sql_text.into(),
            params: bindings.map(|b| b.log.clone()).unwrap_or_default(),
            label: None,
            max_rows: None,
            max_bytes: None,
            format: Format::Arrow,
            truncate: false,
            journey_id: journey(&req)?.or(previous_journey),
        };
        let completed = sql::execute(
            self.app.clone(),
            who,
            request,
            bindings.map(|b| b.values.clone()),
        )
        .await
        .map_err(status)?;
        let cached = completed.cached;
        let truncated = completed.result.truncated;
        let Rows::Arrow(bytes) = completed.result.rows else {
            return Err(internal("expected Arrow result"));
        };
        let mut reply = self.issue(req, bytes, completed.result.row_count).await?;
        let headers = reply.metadata_mut();
        headers.insert(
            CACHED_HEADER,
            if cached { "true" } else { "false" }
                .parse()
                .map_err(internal)?,
        );
        headers.insert(
            TRUNCATED_HEADER,
            if truncated { "true" } else { "false" }
                .parse()
                .map_err(internal)?,
        );
        headers.insert(SNAPSHOT_HEADER, completed.result.snapshot_id.into());
        if let (Some(id), Some(n)) = (completed.step_id, completed.step) {
            headers.insert(STEP_ID_HEADER, id.to_string().parse().map_err(internal)?);
            headers.insert(STEP_HEADER, n.into());
        }
        Ok(reply)
    }

    async fn save_prepared(&self, owner: Owner, value: Prepared) -> Bytes {
        let key = Uuid::new_v4();
        self.prepared
            .insert(
                key,
                Owned {
                    owner,
                    value: Arc::new(value),
                },
            )
            .await;
        Bytes::copy_from_slice(key.as_bytes())
    }
}

#[tonic::async_trait]
impl FlightSqlService for Flight {
    type FlightService = Self;

    async fn do_handshake(
        &self,
        _: Request<Streaming<HandshakeRequest>>,
    ) -> Result<
        Response<Pin<Box<dyn Stream<Item = Result<HandshakeResponse, Status>> + Send>>>,
        Status,
    > {
        Ok(Response::new(Box::pin(stream::iter([Ok(
            HandshakeResponse::default(),
        )]))))
    }

    async fn get_flight_info_statement(
        &self,
        cmd: CommandStatementQuery,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        autocommit(&cmd.transaction_id)?;
        self.query(req, &cmd.query, None, None).await
    }

    async fn do_get_statement(
        &self,
        cmd: TicketStatementQuery,
        req: Request<Ticket>,
    ) -> Result<Response<<Self as FlightService>::DoGetStream>, Status> {
        let owner = caller(&req)?.journey_owner().map_err(status)?;
        let (_, bytes) = lookup(&self.results, &cmd.statement_handle, &owner).await?;
        let reader = StreamReader::try_new(Cursor::new(bytes), None).map_err(internal)?;
        let output = FlightDataEncoderBuilder::new()
            .with_schema(reader.schema())
            .with_dictionary_handling(DictionaryHandling::Resend)
            .build(stream::iter(
                reader.map(|batch| batch.map_err(FlightError::from)),
            ))
            .map_err(Status::from);
        Ok(Response::new(Box::pin(output)))
    }

    async fn do_action_create_prepared_statement(
        &self,
        cmd: ActionCreatePreparedStatementRequest,
        req: Request<Action>,
    ) -> Result<ActionCreatePreparedStatementResult, Status> {
        autocommit(&cmd.transaction_id)?;
        let who = caller(&req)?;
        let owner = who.journey_owner().map_err(status)?;
        let schema = self
            .app
            .lake
            .prepare_read(
                cmd.query.clone(),
                who.denied_schemas().to_vec(),
                self.app.limits.for_request(None, None),
                self.app.limits.slot().await,
            )
            .await
            .map_err(sql::bad_request)
            .map_err(status)?;
        let handle = self
            .save_prepared(
                owner,
                Prepared {
                    sql: cmd.query.into(),
                    parameter_count: schema.parameters.fields().len(),
                    journey: journey(&req)?,
                    bindings: None,
                },
            )
            .await;
        Ok(ActionCreatePreparedStatementResult {
            prepared_statement_handle: handle,
            dataset_schema: schema
                .dataset
                .map(|s| FlightInfo::new().try_with_schema(&s).map(|i| i.schema))
                .transpose()
                .map_err(internal)?
                .unwrap_or_default(),
            parameter_schema: FlightInfo::new()
                .try_with_schema(&schema.parameters)
                .map_err(internal)?
                .schema,
        })
    }

    async fn do_action_close_prepared_statement(
        &self,
        cmd: ActionClosePreparedStatementRequest,
        req: Request<Action>,
    ) -> Result<(), Status> {
        let (key, _) = lookup(
            &self.prepared,
            &cmd.prepared_statement_handle,
            &caller(&req)?.journey_owner().map_err(status)?,
        )
        .await?;
        self.prepared.invalidate(&key).await;
        Ok(())
    }

    async fn do_put_prepared_statement_query(
        &self,
        cmd: CommandPreparedStatementQuery,
        req: Request<PeekableFlightDataStream>,
    ) -> Result<DoPutPreparedStatementResult, Status> {
        let owner = caller(&req)?.journey_owner().map_err(status)?;
        let (_, statement) = lookup(&self.prepared, &cmd.prepared_statement_handle, &owner).await?;
        let mut wire_bytes = 0usize;
        let stream = req
            .into_inner()
            .map_err(FlightError::from)
            .and_then(move |data| {
                wire_bytes = wire_bytes.saturating_add(data.encoded_len() + 1);
                futures::future::ready(if wire_bytes <= INPUT_BYTES {
                    Ok(data)
                } else {
                    Err(FlightError::Tonic(Box::new(Status::resource_exhausted(
                        "Parameters exceed 2 MiB. Bind fewer or smaller values.",
                    ))))
                })
            });
        let batches = FlightRecordBatchStream::new_from_flight_data(stream);
        let bindings = tokio::time::timeout(
            self.app.config.read_limits.timeout,
            parameters::decode(batches, statement.parameter_count),
        )
        .await
        .map_err(|_| {
            Status::deadline_exceeded(
                "Binding parameters timed out. Send one complete parameter row and retry.",
            )
        })??;
        let new = Prepared {
            bindings: Some(bindings),
            ..statement.as_ref().clone()
        };
        Ok(DoPutPreparedStatementResult {
            prepared_statement_handle: Some(self.save_prepared(owner, new).await),
        })
    }

    async fn get_flight_info_prepared_statement(
        &self,
        cmd: CommandPreparedStatementQuery,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        let (_, statement) = lookup(
            &self.prepared,
            &cmd.prepared_statement_handle,
            &caller(&req)?.journey_owner().map_err(status)?,
        )
        .await?;
        if statement.parameter_count > 0 && statement.bindings.is_none() {
            return Err(Status::invalid_argument(
                "Bind one row of positional parameters before executing the prepared read.",
            ));
        }
        self.query(
            req,
            &statement.sql,
            statement.bindings.as_ref(),
            statement.journey,
        )
        .await
    }

    async fn get_flight_info_catalogs(
        &self,
        cmd: CommandGetCatalogs,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        let mut builder = cmd.into_builder();
        builder.append("lake");
        self.metadata(req, builder.build().map_err(internal)?).await
    }
    async fn get_flight_info_schemas(
        &self,
        cmd: CommandGetDbSchemas,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        let batch = self.schemas(cmd, caller(&req)?).await?;
        self.metadata(req, batch).await
    }
    async fn get_flight_info_tables(
        &self,
        cmd: CommandGetTables,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        let batch = self.tables(cmd, caller(&req)?).await?;
        self.metadata(req, batch).await
    }
    async fn get_flight_info_table_types(
        &self,
        cmd: CommandGetTableTypes,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        let mut builder = cmd.into_builder();
        builder.append("TABLE");
        self.metadata(req, builder.build().map_err(internal)?).await
    }
    async fn get_flight_info_sql_info(
        &self,
        cmd: CommandGetSqlInfo,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        self.metadata(
            req,
            cmd.into_builder(&catalog::INFO).build().map_err(internal)?,
        )
        .await
    }

    async fn get_flight_info_primary_keys(
        &self,
        _: CommandGetPrimaryKeys,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        self.metadata(req, catalog::primary_keys()).await
    }

    async fn get_flight_info_exported_keys(
        &self,
        _: CommandGetExportedKeys,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        self.metadata(req, catalog::foreign_keys()).await
    }

    async fn get_flight_info_imported_keys(
        &self,
        _: CommandGetImportedKeys,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        self.metadata(req, catalog::foreign_keys()).await
    }

    async fn get_flight_info_cross_reference(
        &self,
        _: CommandGetCrossReference,
        req: Request<FlightDescriptor>,
    ) -> Result<Response<FlightInfo>, Status> {
        self.metadata(req, catalog::foreign_keys()).await
    }

    async fn do_put_statement_update(
        &self,
        _: CommandStatementUpdate,
        _: Request<PeekableFlightDataStream>,
    ) -> Result<i64, Status> {
        Err(read_only())
    }
    async fn do_put_prepared_statement_update(
        &self,
        _: CommandPreparedStatementUpdate,
        _: Request<PeekableFlightDataStream>,
    ) -> Result<i64, Status> {
        Err(read_only())
    }
}

fn read_only() -> Status {
    Status::permission_denied(
        "Mallard accepts one read-only SELECT. Submit a query on a published lake table.",
    )
}
