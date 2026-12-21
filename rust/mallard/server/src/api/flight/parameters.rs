use arrow_array::{Array, ArrayRef, RecordBatch, cast::AsArray, types::*};
use arrow_flight::decode::FlightRecordBatchStream;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use duckdb::{
    arrow::{
        datatypes::{DataType, TimeUnit},
        util::display::array_value_to_string,
    },
    types::{Decimal, TimeUnit as DuckUnit, Value as D},
};
use futures::TryStreamExt;
use serde_json::Value;
use tonic::Status;

#[derive(Clone, Default)]
pub(super) struct Bindings {
    pub values: Vec<D>,
    pub log: Vec<Value>,
    pub bytes: usize,
}

pub(super) async fn decode(
    mut stream: FlightRecordBatchStream,
    count: usize,
) -> Result<Bindings, Status> {
    let mut row = None;
    while let Some(batch) = stream.try_next().await.map_err(|e| match e {
        arrow_flight::error::FlightError::Tonic(status) => *status,
        _ => Status::invalid_argument(format!("Invalid Arrow parameter stream: {e}")),
    })? {
        if batch.num_columns() != count {
            return Err(Status::invalid_argument(format!(
                "The statement expects {count} parameters. Bind one column per placeholder."
            )));
        }
        if batch.num_rows() == 0 {
            continue;
        }
        if batch.num_rows() != 1 || row.is_some() {
            return Err(Status::invalid_argument(
                "Bind one parameter row per SELECT execution.",
            ));
        }
        row = Some(bind(&batch)?);
    }
    match row {
        Some(row) => Ok(row),
        None if count == 0 => Ok(Bindings::default()),
        None => Err(Status::invalid_argument(
            "No parameter row was sent. Bind one row before executing.",
        )),
    }
}

fn bind(batch: &RecordBatch) -> Result<Bindings, Status> {
    let bytes = batch.get_array_memory_size();
    if bytes > super::INPUT_BYTES {
        return Err(Status::resource_exhausted(
            "Decoded parameters exceed 2 MiB. Bind fewer or smaller values.",
        ));
    }
    let mut values = Vec::with_capacity(batch.num_columns());
    let mut log = Vec::with_capacity(batch.num_columns());
    for a in batch.columns() {
        let (native, recorded) = scalar(a)?;
        values.push(native);
        log.push(recorded);
    }
    Ok(Bindings { values, log, bytes })
}

fn scalar(a: &ArrayRef) -> Result<(D, Value), Status> {
    use DataType as T;
    if a.is_null(0) {
        return Ok((D::Null, Value::Null));
    }
    macro_rules! number {
        ($ty:ty, $kind:ident) => {{
            let n = a.as_primitive::<$ty>().value(0);
            (D::$kind(n), Value::from(n))
        }};
    }
    let text = || {
        array_value_to_string(a, 0)
            .map_err(|e| Status::invalid_argument(format!("Cannot read the Arrow parameter: {e}")))
    };
    let decimal = |p: u8, s: i8, n: i128| -> Result<(D, Value), Status> {
        let scale = u8::try_from(s).ok();
        let d = scale.and_then(|scale| Decimal::new(p, scale, n).ok()).ok_or_else(|| {
            Status::invalid_argument("The decimal parameter exceeds DuckDB's precision or scale. Bind a DECIMAL with at most 38 digits.")
        })?;
        Ok((D::Decimal(d), Value::String(text()?)))
    };
    Ok(match a.data_type() {
        T::Null => (D::Null, Value::Null),
        T::Boolean => {
            let b = a.as_boolean().value(0);
            (D::Boolean(b), b.into())
        }
        T::Int8 => number!(Int8Type, TinyInt),
        T::Int16 => number!(Int16Type, SmallInt),
        T::Int32 => number!(Int32Type, Int),
        T::Int64 => number!(Int64Type, BigInt),
        T::UInt8 => number!(UInt8Type, UTinyInt),
        T::UInt16 => number!(UInt16Type, USmallInt),
        T::UInt32 => number!(UInt32Type, UInt),
        T::UInt64 => number!(UInt64Type, UBigInt),
        T::Float32 | T::Float64 => {
            let (native, n) = if a.data_type() == &T::Float32 {
                let n = a.as_primitive::<Float32Type>().value(0);
                (D::Float(n), f64::from(n))
            } else {
                let n = a.as_primitive::<Float64Type>().value(0);
                (D::Double(n), n)
            };
            (
                native,
                if n.is_finite() {
                    n.into()
                } else {
                    Value::String(text()?)
                },
            )
        }
        T::Decimal32(p, s) => {
            return decimal(*p, *s, a.as_primitive::<Decimal32Type>().value(0).into());
        }
        T::Decimal64(p, s) => {
            return decimal(*p, *s, a.as_primitive::<Decimal64Type>().value(0).into());
        }
        T::Decimal128(p, s) => return decimal(*p, *s, a.as_primitive::<Decimal128Type>().value(0)),
        T::Utf8 | T::LargeUtf8 | T::Utf8View => {
            let s = text()?;
            (D::Text(s.clone()), s.into())
        }
        T::Binary | T::LargeBinary | T::BinaryView | T::FixedSizeBinary(_) => {
            let bytes = match a.data_type() {
                T::Binary => a.as_binary::<i32>().value(0),
                T::LargeBinary => a.as_binary::<i64>().value(0),
                T::BinaryView => a.as_binary_view().value(0),
                _ => a.as_fixed_size_binary().value(0),
            };
            (D::Blob(bytes.to_vec()), STANDARD.encode(bytes).into())
        }
        T::Date32 => (
            D::Date32(a.as_primitive::<Date32Type>().value(0)),
            text()?.into(),
        ),
        T::Timestamp(_, Some(_)) => {
            return Err(Status::invalid_argument(
                "Bind a timestamp with an offset as ISO text and cast the parameter to TIMESTAMPTZ.",
            ));
        }
        T::Time32(_) | T::Time64(_) | T::Timestamp(_, None) => {
            let (n, unit) = match a.data_type() {
                T::Time32(TimeUnit::Second) => (
                    i64::from(a.as_primitive::<Time32SecondType>().value(0)),
                    TimeUnit::Second,
                ),
                T::Time32(TimeUnit::Millisecond) => (
                    i64::from(a.as_primitive::<Time32MillisecondType>().value(0)),
                    TimeUnit::Millisecond,
                ),
                T::Time64(TimeUnit::Microsecond) => (
                    a.as_primitive::<Time64MicrosecondType>().value(0),
                    TimeUnit::Microsecond,
                ),
                T::Time64(TimeUnit::Nanosecond) => (
                    a.as_primitive::<Time64NanosecondType>().value(0),
                    TimeUnit::Nanosecond,
                ),
                T::Timestamp(TimeUnit::Second, _) => (
                    a.as_primitive::<TimestampSecondType>().value(0),
                    TimeUnit::Second,
                ),
                T::Timestamp(TimeUnit::Millisecond, _) => (
                    a.as_primitive::<TimestampMillisecondType>().value(0),
                    TimeUnit::Millisecond,
                ),
                T::Timestamp(TimeUnit::Microsecond, _) => (
                    a.as_primitive::<TimestampMicrosecondType>().value(0),
                    TimeUnit::Microsecond,
                ),
                T::Timestamp(TimeUnit::Nanosecond, _) => (
                    a.as_primitive::<TimestampNanosecondType>().value(0),
                    TimeUnit::Nanosecond,
                ),
                _ => return Err(Status::invalid_argument("Unsupported Arrow clock unit.")),
            };
            let micros = match unit {
                TimeUnit::Second => n.checked_mul(1_000_000),
                TimeUnit::Millisecond => n.checked_mul(1_000),
                TimeUnit::Microsecond => Some(n),
                TimeUnit::Nanosecond => (n % 1_000 == 0).then_some(n / 1_000),
            }.ok_or_else(|| {
                Status::invalid_argument("This clock value cannot be bound exactly in microseconds. Bind ISO text and cast it to the required SQL type.")
            })?;
            let native = if matches!(a.data_type(), T::Timestamp(_, _)) {
                D::Timestamp(DuckUnit::Microsecond, micros)
            } else {
                D::Time64(DuckUnit::Microsecond, micros)
            };
            (native, text()?.into())
        }
        other => {
            return Err(Status::invalid_argument(format!(
                "Cannot bind Arrow {other}. Bind a scalar or pass text and cast it to the required SQL type."
            )));
        }
    })
}
