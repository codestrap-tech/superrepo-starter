use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result};
use arrow_array::{
    Array, ArrayRef, Decimal256Array, RecordBatch, StringArray, cast::AsArray, make_array,
    new_empty_array,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use duckdb::arrow::{
    compute::cast,
    datatypes::{DataType, Field, FieldRef, Schema, SchemaRef, i256},
    util::display::array_value_to_string,
};
use mallard_protocol::{ResultColumn, ResultRow, ResultRows, SQL_TYPE_KEY};
use serde::Serialize;
use serde_json::{
    Value,
    value::{RawValue, to_raw_value},
};

pub(super) fn type_name(name: String) -> String {
    if !name.contains(r#""NULL""#) {
        return name;
    }
    let mut plain = String::with_capacity(name.len());
    let mut chars = name.char_indices().peekable();
    while let Some((start, quote)) = chars.next() {
        if !matches!(quote, '\'' | '"') {
            plain.push(quote);
            continue;
        }
        while let Some((_, ch)) = chars.next() {
            if ch == quote && chars.next_if(|(_, next)| *next == quote).is_none() {
                break;
            }
        }
        let end = chars.peek().map_or(name.len(), |(at, _)| *at);
        let token = &name[start..end];
        if token == r#""NULL""# && !name[end..].starts_with(' ') {
            plain.push_str("NULL");
        } else {
            plain.push_str(token);
        }
    }
    plain
}

pub(super) fn schema(source: &Schema, types: &[String]) -> Result<SchemaRef> {
    anyhow::ensure!(
        source.fields().len() == types.len(),
        "DuckDB returned inconsistent result columns"
    );
    let fields = source
        .fields()
        .iter()
        .zip(types)
        .map(|(field, ty)| {
            let (field, _) = portable(field, &new_empty_array(field.data_type()))?;
            let mut field = field.as_ref().clone();
            field.metadata_mut().insert(SQL_TYPE_KEY, ty.clone());
            Ok(field)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Arc::new(Schema::new_with_metadata(
        fields,
        source.metadata().clone(),
    )))
}

pub(super) fn batch(source: RecordBatch, schema: &SchemaRef) -> Result<RecordBatch> {
    let cols = source
        .schema()
        .fields()
        .iter()
        .zip(source.columns())
        .map(|(field, array)| Ok(portable(field, array)?.1))
        .collect::<Result<_>>()?;
    Ok(RecordBatch::try_new(schema.clone(), cols)?)
}

fn portable(field: &FieldRef, array: &ArrayRef) -> Result<(FieldRef, ArrayRef)> {
    use DataType as T;
    let ext = field.extension_type_name();
    let mut logical_type = None;
    let replacement: Option<ArrayRef> = match ext {
        Some("arrow.bool8") => Some(cast(array, &T::Boolean)?),
        Some("arrow.uuid") => {
            let bytes = array.as_fixed_size_binary();
            Some(Arc::new(StringArray::from_iter(bytes.iter().map(|v| {
                v.map(|b| {
                    uuid::Uuid::from_bytes(b.try_into().expect("UUID has 16 bytes")).to_string()
                })
            }))))
        }
        Some("arrow.opaque") => {
            let meta: Value =
                serde_json::from_str(field.extension_type_metadata().unwrap_or("{}"))?;
            match (meta["vendor_name"].as_str(), meta["type_name"].as_str()) {
                (Some("DuckDB"), Some(kind @ ("hugeint" | "uhugeint"))) => {
                    logical_type = Some(if kind == "hugeint" {
                        "HUGEINT"
                    } else {
                        "UHUGEINT"
                    });
                    let values = array.as_fixed_size_binary().iter().map(|v| {
                        v.map(|bytes| {
                            let bits = bytes.try_into().expect("128-bit integer has 16 bytes");
                            if kind == "hugeint" {
                                i256::from_i128(i128::from_le_bytes(bits))
                            } else {
                                i256::from_parts(u128::from_le_bytes(bits), 0)
                            }
                        })
                    });
                    Some(Arc::new(
                        Decimal256Array::from_iter(values).with_precision_and_scale(39, 0)?,
                    ))
                }
                (Some("DuckDB"), Some("time_tz")) => {
                    logical_type = Some("TIME WITH TIME ZONE");
                    Some(Arc::new(StringArray::from_iter(
                        array
                            .as_fixed_size_binary()
                            .iter()
                            .map(|v| v.map(time_with_offset)),
                    )))
                }
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(array) = replacement {
        let mut field = field
            .as_ref()
            .clone()
            .with_data_type(array.data_type().clone());
        if let Some(ty) = logical_type {
            field.metadata_mut().insert(SQL_TYPE_KEY, ty);
        }
        field.metadata_mut().remove("ARROW:extension:name");
        field.metadata_mut().remove("ARROW:extension:metadata");
        return Ok((Arc::new(field), array));
    }
    let mut children = Vec::new();
    let data = array.to_data();
    let mut child = |field: &FieldRef| -> Result<FieldRef> {
        let child_data = data.child_data()[children.len()].clone();
        let (field, array) = portable(field, &make_array(child_data))?;
        children.push(array.to_data());
        Ok(field)
    };
    let ty = match field.data_type() {
        T::List(f) => T::List(child(f)?),
        T::FixedSizeList(f, n) => T::FixedSizeList(child(f)?, *n),
        T::LargeList(f) => T::LargeList(child(f)?),
        T::Map(f, sorted) => T::Map(child(f)?, *sorted),
        T::Struct(fs) => T::Struct(fs.iter().map(&mut child).collect::<Result<_>>()?),
        T::Union(fs, mode) => T::Union(
            fs.iter()
                .map(|(id, f)| Ok((id, child(f)?)))
                .collect::<Result<_>>()?,
            *mode,
        ),
        _ => return Ok((field.clone(), array.clone())),
    };
    if &ty == field.data_type() {
        return Ok((field.clone(), array.clone()));
    }
    let array = make_array(
        data.into_builder()
            .data_type(ty.clone())
            .child_data(children)
            .build()?,
    );
    Ok((Arc::new(field.as_ref().clone().with_data_type(ty)), array))
}

fn time_with_offset(bytes: &[u8]) -> String {
    let bits = u64::from_le_bytes(bytes.try_into().expect("DuckDB TIME_TZ has 8 bytes"));
    let parts = unsafe { duckdb::ffi::duckdb_from_time_tz(duckdb::ffi::duckdb_time_tz { bits }) };
    let t = parts.time;
    let seconds = i64::from(t.hour) * 3600 + i64::from(t.min) * 60 + i64::from(t.sec);
    let mut text = iso_time(seconds, t.micros as u32 * 1000);
    let offset = parts.offset.unsigned_abs();
    let sign = if parts.offset < 0 { '-' } else { '+' };
    text.push_str(&format!(
        "{sign}{:02}:{:02}",
        offset / 3600,
        offset / 60 % 60
    ));
    if !offset.is_multiple_of(60) {
        text.push_str(&format!(":{:02}", offset % 60));
    }
    text
}

fn iso_time(seconds: i64, nanos: u32) -> String {
    let mut text = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    if nanos != 0 {
        text.push_str(format!(".{nanos:09}").trim_end_matches('0'));
    }
    text
}

fn iso_date(days: i32) -> String {
    let parts = unsafe { duckdb::ffi::duckdb_from_date(duckdb::ffi::duckdb_date { days }) };
    let year = match parts.year {
        year if year < 0 => format!("-{:04}", year.unsigned_abs()),
        year if year > 9999 => format!("+{year}"),
        year => format!("{year:04}"),
    };
    format!("{year}-{:02}-{:02}", parts.month, parts.day)
}

fn timestamp(value: i64, ticks_per_second: i64, zoned: bool) -> Result<String> {
    if value == i64::MAX {
        return Ok("infinity".into());
    }
    if value == -i64::MAX {
        return Ok("-infinity".into());
    }
    let seconds = value.div_euclid(ticks_per_second);
    let days = i32::try_from(seconds.div_euclid(86400))?;
    let nanos = value.rem_euclid(ticks_per_second) * (1_000_000_000 / ticks_per_second);
    Ok(format!(
        "{}T{}{}",
        iso_date(days),
        iso_time(seconds.rem_euclid(86400), nanos as u32),
        if zoned { "Z" } else { "" }
    ))
}

pub(super) fn row(batch: &RecordBatch, index: usize) -> Result<ResultRow> {
    batch
        .schema()
        .fields()
        .iter()
        .zip(batch.columns())
        .map(|(f, a)| cell(f, a, index))
        .collect()
}

fn cell(field: &Field, array: &ArrayRef, i: usize) -> Result<Box<RawValue>> {
    use duckdb::arrow::datatypes::*;
    if array.is_null(i) {
        return Ok(RawValue::NULL.to_owned());
    }
    let text = || array_value_to_string(array, i);
    let scalar = match field.data_type() {
        DataType::Null => Value::Null,
        DataType::Boolean => array.as_boolean().value(i).into(),
        DataType::Int8 => array.as_primitive::<Int8Type>().value(i).into(),
        DataType::Int16 => array.as_primitive::<Int16Type>().value(i).into(),
        DataType::Int32 => array.as_primitive::<Int32Type>().value(i).into(),
        DataType::Int64 => array
            .as_primitive::<Int64Type>()
            .value(i)
            .to_string()
            .into(),
        DataType::UInt64 => array
            .as_primitive::<UInt64Type>()
            .value(i)
            .to_string()
            .into(),
        DataType::UInt8 => array.as_primitive::<UInt8Type>().value(i).into(),
        DataType::UInt16 => array.as_primitive::<UInt16Type>().value(i).into(),
        DataType::UInt32 => array.as_primitive::<UInt32Type>().value(i).into(),
        DataType::Float32 => float(array.as_primitive::<Float32Type>().value(i)),
        DataType::Float64 => float(array.as_primitive::<Float64Type>().value(i)),
        DataType::Date32 => {
            let days = array.as_primitive::<Date32Type>().value(i);
            Value::String(if days == i32::MAX {
                "infinity".into()
            } else if days == -i32::MAX {
                "-infinity".into()
            } else {
                iso_date(days)
            })
        }
        DataType::Time64(unit) => {
            let (n, ticks) = match unit {
                TimeUnit::Microsecond => (
                    array.as_primitive::<Time64MicrosecondType>().value(i),
                    1_000_000,
                ),
                TimeUnit::Nanosecond => (
                    array.as_primitive::<Time64NanosecondType>().value(i),
                    1_000_000_000,
                ),
                _ => anyhow::bail!("unexpected Arrow time unit {unit:?}"),
            };
            iso_time(n / ticks, (n % ticks * (1_000_000_000 / ticks)) as u32).into()
        }
        DataType::Timestamp(unit, zone) => {
            let (n, ticks) = match unit {
                TimeUnit::Second => (array.as_primitive::<TimestampSecondType>().value(i), 1),
                TimeUnit::Millisecond => (
                    array.as_primitive::<TimestampMillisecondType>().value(i),
                    1000,
                ),
                TimeUnit::Microsecond => (
                    array.as_primitive::<TimestampMicrosecondType>().value(i),
                    1_000_000,
                ),
                TimeUnit::Nanosecond => (
                    array.as_primitive::<TimestampNanosecondType>().value(i),
                    1_000_000_000,
                ),
            };
            timestamp(n, ticks, zone.is_some())?.into()
        }
        DataType::Utf8 if field.extension_type_name() == Some("arrow.json") => {
            return Ok(RawValue::from_string(
                array.as_string::<i32>().value(i).to_owned(),
            )?);
        }
        DataType::Utf8 => Value::String(array.as_string::<i32>().value(i).into()),
        DataType::Binary => STANDARD.encode(array.as_binary::<i32>().value(i)).into(),
        DataType::List(f) => return list(f, &array.as_list::<i32>().value(i)),
        DataType::LargeList(f) => return list(f, &array.as_list::<i64>().value(i)),
        DataType::FixedSizeList(f, _) => return list(f, &array.as_fixed_size_list().value(i)),
        DataType::Struct(fs) => {
            let members = fs
                .iter()
                .zip(array.as_struct().columns())
                .map(|(f, c)| Ok((f.name(), cell(f, c, i)?)))
                .collect::<Result<BTreeMap<_, _>>>()?;
            return Ok(to_raw_value(&members)?);
        }
        DataType::Map(entries, _) => {
            #[derive(Serialize)]
            struct Entry {
                key: Box<RawValue>,
                value: Box<RawValue>,
            }
            let a = array.as_map();
            let DataType::Struct(fields) = entries.data_type() else {
                anyhow::bail!("invalid Arrow map entries")
            };
            let range = &a.value_offsets()[i..=i + 1];
            let entries = (range[0]..range[1])
                .map(|j| {
                    Ok(Entry {
                        key: cell(&fields[0], a.keys(), j as usize)?,
                        value: cell(&fields[1], a.values(), j as usize)?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            return Ok(to_raw_value(&entries)?);
        }
        DataType::Union(fields, _) => {
            let a = array.as_union();
            let id = a.type_id(i);
            let (_, f) = fields
                .iter()
                .find(|(key, _)| *key == id)
                .context("unknown union tag")?;
            return cell(f, a.child(id), a.value_offset(i));
        }
        _ => Value::String(text()?),
    };
    Ok(to_raw_value(&scalar)?)
}

fn list(field: &Field, values: &ArrayRef) -> Result<Box<RawValue>> {
    let elements = (0..values.len())
        .map(|i| cell(field, values, i))
        .collect::<Result<ResultRow>>()?;
    Ok(to_raw_value(&elements)?)
}

fn float(n: impl Into<f64> + Into<Value> + Copy) -> Value {
    let value: f64 = n.into();
    if value.is_finite() {
        return n.into();
    }
    Value::String(
        if value.is_nan() {
            "NaN"
        } else if value.is_sign_positive() {
            "Infinity"
        } else {
            "-Infinity"
        }
        .into(),
    )
}

pub(super) const PREVIEW_ROWS: usize = 10;
pub(super) const PREVIEW_BYTES: usize = 16 * 1024;

impl super::lake::Rows {
    pub fn first_rows(&self) -> Result<ResultRows> {
        let mut rows = Vec::new();
        let mut scratch = [0; PREVIEW_BYTES];
        let mut remaining = PREVIEW_BYTES - 2;
        let mut add = |row: std::borrow::Cow<'_, [Box<RawValue>]>| -> Result<bool> {
            let Some(space) = remaining.checked_sub(usize::from(!rows.is_empty())) else {
                return Ok(false);
            };
            let mut free = &mut scratch[..space];
            if let Err(err) = serde_json::to_writer(&mut free, row.as_ref()) {
                if err.io_error_kind() == Some(std::io::ErrorKind::WriteZero) {
                    return Ok(false);
                }
                return Err(err.into());
            }
            remaining = free.len();
            rows.push(row.into_owned());
            Ok(rows.len() < PREVIEW_ROWS)
        };
        let columns = match self {
            Self::Json(result) => {
                for row in &result.rows {
                    if !add(std::borrow::Cow::Borrowed(row))? {
                        break;
                    }
                }
                result.columns.clone()
            }
            Self::Arrow(ipc) => {
                let reader = arrow_ipc::reader::StreamReader::try_new(ipc.as_slice(), None)?;
                let columns = reader
                    .schema()
                    .fields()
                    .iter()
                    .map(|f| {
                        Ok(ResultColumn {
                            name: f.name().clone(),
                            data_type: Some(
                                f.metadata()
                                    .get(SQL_TYPE_KEY)
                                    .context("missing DuckDB field type")?
                                    .clone(),
                            ),
                        })
                    })
                    .collect::<Result<_>>()?;
                'batches: for batch in reader {
                    let batch = batch?;
                    for i in 0..batch.num_rows() {
                        if !add(std::borrow::Cow::Owned(row(&batch, i)?))? {
                            break 'batches;
                        }
                    }
                }
                columns
            }
        };
        Ok(ResultRows { columns, rows })
    }
}
