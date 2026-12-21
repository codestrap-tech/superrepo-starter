use std::sync::Arc;

use anyhow::{Context as _, bail};
use duckdb::{
    Connection,
    arrow::{
        array::{
            Array, ArrayRef, AsArray as _, Int32Array, Int64Array, StructArray, new_null_array,
        },
        compute::cast,
        datatypes::{
            DataType, Field, Fields, IntervalMonthDayNanoType, IntervalUnit, Schema, TimeUnit,
        },
        record_batch::RecordBatch,
    },
};

const INTERVAL: DataType = DataType::Interval(IntervalUnit::MonthDayNano);
const TIME_NS: DataType = DataType::Time64(TimeUnit::Nanosecond);

pub fn column(ix: usize) -> String {
    format!("c{ix}")
}

#[derive(Clone, PartialEq)]
enum Form {
    AsIs,
    IntervalParts,
    Nanoseconds,
    Cast { storage: DataType, sql: String },
}

impl Form {
    fn of(field: &Field) -> anyhow::Result<Self> {
        let t = field.data_type();
        if let Some((storage, sql)) = portable_storage(field)? {
            return Ok(Self::Cast { storage, sql });
        }
        Ok(match t {
            t if *t == INTERVAL => Form::IntervalParts,
            t if *t == TIME_NS => Form::Nanoseconds,
            _ => Form::AsIs,
        })
    }

    fn staged_type(&self, local: &str) -> anyhow::Result<String> {
        Ok(match self {
            Form::AsIs => local.to_owned(),
            Form::IntervalParts => "STRUCT(months INTEGER, days INTEGER, micros BIGINT)".into(),
            Form::Nanoseconds => "BIGINT".into(),
            Form::Cast { storage, .. } => duck_type(storage)?,
        })
    }

    fn rebuild(&self, c: &str) -> String {
        match self {
            Form::AsIs => c.to_owned(),
            Form::Cast { sql, .. } => format!("CAST({c} AS {sql}) AS {c}"),
            Form::IntervalParts => format!(
                "CASE WHEN {c} IS NULL THEN NULL ELSE to_months({c}.months) + to_days({c}.days) \
                 + to_microseconds({c}.micros) END AS {c}"
            ),
            Form::Nanoseconds => format!("make_timestamp_ns({c})::TIME_NS AS {c}"),
        }
    }
}

fn portable_storage(field: &Field) -> anyhow::Result<Option<(DataType, String)>> {
    let t = field.data_type();
    let logical = field
        .metadata()
        .get(mallard_protocol::SQL_TYPE_KEY)
        .map(String::as_str);
    match (t, logical) {
        (DataType::Decimal256(39, 0), Some("HUGEINT" | "UHUGEINT"))
        | (DataType::Utf8, Some("TIME WITH TIME ZONE")) => {
            return Ok(Some((DataType::Utf8, logical.unwrap().to_owned())));
        }
        _ => {}
    }
    let mut changed = false;
    let mut child = |f: &Arc<Field>| -> anyhow::Result<(Arc<Field>, String)> {
        match portable_storage(f)? {
            Some((storage, sql)) => {
                changed = true;
                Ok((Arc::new(f.as_ref().clone().with_data_type(storage)), sql))
            }
            None => Ok((f.clone(), duck_type(f.data_type())?)),
        }
    };
    let (storage, sql) = match t {
        DataType::List(f) => {
            let (f, ty) = child(f)?;
            (DataType::List(f), format!("{ty}[]"))
        }
        DataType::FixedSizeList(f, n) => {
            let (f, ty) = child(f)?;
            (DataType::FixedSizeList(f, *n), format!("{ty}[{n}]"))
        }
        DataType::Struct(fields) => {
            let mut members = Vec::new();
            let mut storage = Vec::new();
            for f in fields {
                let (new, ty) = child(f)?;
                members.push(format!("{} {ty}", ident(f.name())));
                storage.push(new);
            }
            (
                DataType::Struct(storage.into()),
                format!("STRUCT({})", members.join(", ")),
            )
        }
        DataType::Map(f, sorted) => {
            let DataType::Struct(kv) = f.data_type() else {
                anyhow::bail!("invalid map entries")
            };
            let (key, kt) = child(&kv[0])?;
            let (value, vt) = child(&kv[1])?;
            let entries = f
                .as_ref()
                .clone()
                .with_data_type(DataType::Struct(vec![key, value].into()));
            (
                DataType::Map(Arc::new(entries), *sorted),
                format!("MAP({kt}, {vt})"),
            )
        }
        _ => return Ok(None),
    };
    Ok(changed.then_some((storage, sql)))
}

pub(crate) fn display_type(field: &Field) -> String {
    field
        .metadata()
        .get(mallard_protocol::SQL_TYPE_KEY)
        .cloned()
        .unwrap_or_else(|| {
            duck_type(field.data_type()).unwrap_or_else(|_| field.data_type().to_string())
        })
}

pub fn load(
    conn: &Connection,
    table: &str,
    schema: &Schema,
    batches: &[RecordBatch],
) -> anyhow::Result<()> {
    let mut defs = vec![];
    let mut forms = vec![];
    for (i, field) in schema.fields().iter().enumerate() {
        let form = Form::of(field)?;
        if !matches!(form, Form::IntervalParts | Form::Nanoseconds)
            && holds(field.data_type(), &|t| *t == INTERVAL || *t == TIME_NS)
        {
            bail!(
                "column {} holds intervals or nanosecond times inside a list, struct or map, which \
                 can't be loaded locally; cast it to VARCHAR",
                field.name()
            );
        }
        let local =
            duck_type(field.data_type()).with_context(|| format!("column {}", field.name()))?;
        defs.push(format!("{} {}", column(i), form.staged_type(&local)?));
        forms.push(form);
    }
    let staged = format!("{table}__staged");
    let loaded = stage(conn, table, &staged, &defs, &forms, batches);
    if loaded.is_err() {
        _ = conn.execute_batch(&format!("DROP TABLE IF EXISTS {}", ident(&staged)));
    }
    loaded
}

fn stage(
    conn: &Connection,
    table: &str,
    staged: &str,
    defs: &[String],
    forms: &[Form],
    batches: &[RecordBatch],
) -> anyhow::Result<()> {
    conn.execute_batch(&format!(
        "CREATE TABLE {} ({})",
        ident(staged),
        defs.join(", ")
    ))?;
    {
        let mut appender = conn.appender(staged)?;
        for batch in batches {
            appender
                .append_record_batch(prepare(batch, forms)?)
                .context("load the result locally")?;
        }
        appender.flush()?;
    }
    if forms.iter().all(|f| *f == Form::AsIs) {
        conn.execute_batch(&format!(
            "ALTER TABLE {} RENAME TO {}",
            ident(staged),
            ident(table)
        ))?;
        return Ok(());
    }
    let select: Vec<String> = forms
        .iter()
        .enumerate()
        .map(|(i, f)| f.rebuild(&column(i)))
        .collect();
    conn.execute_batch(&format!(
        "CREATE TABLE {} AS SELECT {} FROM {s}; DROP TABLE {s};",
        ident(table),
        select.join(", "),
        s = ident(staged)
    ))?;
    Ok(())
}

pub fn duck_type(t: &DataType) -> anyhow::Result<String> {
    Ok(match t {
        DataType::Null => "INTEGER".into(),
        DataType::Boolean => "BOOLEAN".into(),
        DataType::Int8 => "TINYINT".into(),
        DataType::Int16 => "SMALLINT".into(),
        DataType::Int32 => "INTEGER".into(),
        DataType::Int64 => "BIGINT".into(),
        DataType::UInt8 => "UTINYINT".into(),
        DataType::UInt16 => "USMALLINT".into(),
        DataType::UInt32 => "UINTEGER".into(),
        DataType::UInt64 => "UBIGINT".into(),
        DataType::Float16 | DataType::Float32 => "FLOAT".into(),
        DataType::Float64 => "DOUBLE".into(),
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => "VARCHAR".into(),
        DataType::Binary
        | DataType::LargeBinary
        | DataType::BinaryView
        | DataType::FixedSizeBinary(_) => "BLOB".into(),
        DataType::Date32 | DataType::Date64 => "DATE".into(),
        DataType::Time64(TimeUnit::Nanosecond) => "TIME_NS".into(),
        DataType::Time32(_) | DataType::Time64(_) => "TIME".into(),
        DataType::Timestamp(_, Some(_)) => "TIMESTAMPTZ".into(),
        DataType::Timestamp(unit, None) => match unit {
            TimeUnit::Second => "TIMESTAMP_S",
            TimeUnit::Millisecond => "TIMESTAMP_MS",
            TimeUnit::Microsecond => "TIMESTAMP",
            TimeUnit::Nanosecond => "TIMESTAMP_NS",
        }
        .into(),
        DataType::Decimal128(p, s) | DataType::Decimal256(p, s) => format!("DECIMAL({p},{s})"),
        DataType::Interval(_) => "INTERVAL".into(),
        DataType::List(f)
        | DataType::LargeList(f)
        | DataType::ListView(f)
        | DataType::LargeListView(f) => {
            format!("{}[]", duck_type(f.data_type())?)
        }
        DataType::FixedSizeList(f, n) => format!("{}[{n}]", duck_type(f.data_type())?),
        DataType::Struct(fields) => {
            let parts: anyhow::Result<Vec<String>> = fields
                .iter()
                .map(|f| Ok(format!("{} {}", ident(f.name()), duck_type(f.data_type())?)))
                .collect();
            format!("STRUCT({})", parts?.join(", "))
        }
        DataType::Map(entries, _) => match entries.data_type() {
            DataType::Struct(kv) if kv.len() == 2 => {
                format!(
                    "MAP({}, {})",
                    duck_type(kv[0].data_type())?,
                    duck_type(kv[1].data_type())?
                )
            }
            other => bail!("unexpected map entries {other}"),
        },
        DataType::Dictionary(_, values) => duck_type(values)?,
        other => bail!("can't load {other} locally"),
    })
}

fn holds(t: &DataType, is: &dyn Fn(&DataType) -> bool) -> bool {
    is(t)
        || match t {
            DataType::List(f)
            | DataType::LargeList(f)
            | DataType::ListView(f)
            | DataType::LargeListView(f)
            | DataType::FixedSizeList(f, _)
            | DataType::Map(f, _) => holds(f.data_type(), is),
            DataType::Struct(fields) => fields.iter().any(|f| holds(f.data_type(), is)),
            _ => false,
        }
}

fn prepare(batch: &RecordBatch, forms: &[Form]) -> anyhow::Result<RecordBatch> {
    let rejected = |t: &DataType| matches!(t, DataType::Null | DataType::Dictionary(..));
    let schema = batch.schema();
    if forms.iter().all(|f| *f == Form::AsIs)
        && !schema.fields().iter().any(|f| rejected(f.data_type()))
    {
        return Ok(batch.clone());
    }
    let parts = Fields::from(vec![
        Field::new("months", DataType::Int32, true),
        Field::new("days", DataType::Int32, true),
        Field::new("micros", DataType::Int64, true),
    ]);
    let mut fields = vec![];
    let mut arrays: Vec<ArrayRef> = vec![];
    for ((field, array), form) in schema.fields().iter().zip(batch.columns()).zip(forms) {
        let (t, array): (DataType, ArrayRef) = match (form, field.data_type()) {
            (Form::Cast { storage, .. }, _) => (storage.clone(), cast(array, storage)?),
            (Form::IntervalParts, _) => {
                let values = array.as_primitive::<IntervalMonthDayNanoType>();
                let months = Int32Array::from_iter_values(values.values().iter().map(|v| v.months));
                let days = Int32Array::from_iter_values(values.values().iter().map(|v| v.days));
                let micros = Int64Array::from_iter_values(
                    values.values().iter().map(|v| v.nanoseconds / 1000),
                );
                let parts_array = StructArray::try_new(
                    parts.clone(),
                    vec![Arc::new(months), Arc::new(days), Arc::new(micros)],
                    values.nulls().cloned(),
                )?;
                (DataType::Struct(parts.clone()), Arc::new(parts_array))
            }
            (Form::Nanoseconds, _) => (DataType::Int64, cast(array, &DataType::Int64)?),
            (Form::AsIs, DataType::Null) => (
                DataType::Int32,
                new_null_array(&DataType::Int32, array.len()),
            ),
            (Form::AsIs, DataType::Dictionary(_, values)) => {
                (values.as_ref().clone(), cast(array, values)?)
            }
            (Form::AsIs, t) => (t.clone(), array.clone()),
        };
        fields.push(Field::new(field.name(), t, true));
        arrays.push(array);
    }
    Ok(RecordBatch::try_new(Arc::new(Schema::new(fields)), arrays)?)
}

pub fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
