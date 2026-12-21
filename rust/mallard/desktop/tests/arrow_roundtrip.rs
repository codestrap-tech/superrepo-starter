use arrow_ipc::{reader::StreamReader, writer::StreamWriter};
use duckdb::{Connection, arrow::record_batch::RecordBatch};

const CASES: &[(&str, &str)] = &[
    (
        "BIGINT",
        "SELECT * FROM (VALUES ('-9223372036854775808'::BIGINT), (9223372036854775807), (NULL)) t(v)",
    ),
    (
        "BOOLEAN",
        "SELECT * FROM (VALUES (true), (false), (NULL)) t(v)",
    ),
    (
        "DATE",
        "SELECT * FROM (VALUES ('2026-12-05'::DATE), ('0001-01-01'), (NULL)) t(v)",
    ),
    (
        "DECIMAL(20,10)",
        "SELECT * FROM (VALUES (1234567890.0123456789::DECIMAL(20,10)), (-0.0000000001), (NULL)) t(v)",
    ),
    (
        "DECIMAL(38,10)",
        "SELECT * FROM (VALUES ('9999999999999999999999999999.9999999999'::DECIMAL(38,10)), (-1.5), (NULL)) t(v)",
    ),
    (
        "DOUBLE",
        "SELECT * FROM (VALUES (1.5::DOUBLE), ('inf'::DOUBLE), ('nan'::DOUBLE), (NULL)) t(v)",
    ),
    (
        "HUGEINT",
        "SELECT * FROM (VALUES ('99999999999999999999999999999999999999'::HUGEINT), (-1), (NULL)) t(v)",
    ),
    (
        "INTEGER",
        "SELECT * FROM (VALUES ('-2147483648'::INTEGER), (7), (NULL)) t(v)",
    ),
    (
        "JSON",
        "SELECT * FROM (VALUES ('{\"a\": [1, {\"b\": null}]}'::JSON), ('[]'), (NULL)) t(v)",
    ),
    (
        "TIMESTAMP WITH TIME ZONE",
        "SELECT * FROM (VALUES ('2026-12-05 15:25:00.123456+00'::TIMESTAMPTZ), ('1970-01-01 00:00:00+00'), (NULL)) t(v)",
    ),
    (
        "VARCHAR",
        "SELECT * FROM (VALUES ('héllo ✓'), (''), (NULL)) t(v)",
    ),
    (
        "HUGEINT",
        "SELECT sum(x) AS v FROM (VALUES (9223372036854775807::BIGINT), (9223372036854775807)) t(x)",
    ),
    (
        "DECIMAL(38,10)",
        "SELECT sum(x) AS v FROM (VALUES (1.5::DECIMAL(20,10)), (2.25)) t(x)",
    ),
    (
        "VARCHAR[]",
        "SELECT * FROM (VALUES (['a', NULL, 'c']), ([]), (NULL)) t(v)",
    ),
    (
        "STRUCT(a INTEGER, b VARCHAR)",
        "SELECT * FROM (VALUES ({'a': 1, 'b': 'x'}), (NULL)) t(v)",
    ),
    (
        "STRUCT(k VARCHAR, n BIGINT)[]",
        "SELECT list({'k': k, 'n': n}) AS v FROM (VALUES ('x', 1::BIGINT), ('y', 2)) t(k, n)",
    ),
    ("MAP(VARCHAR, INTEGER)", "SELECT MAP {'a': 1, 'b': 2} AS v"),
    (
        "INTERVAL",
        "SELECT * FROM (VALUES (INTERVAL 1 DAY + INTERVAL 3 HOUR), (INTERVAL 14 MONTH), (INTERVAL '-1 microsecond'), (NULL)) t(v)",
    ),
    (
        "INTERVAL",
        "SELECT ts - '2026-01-01'::TIMESTAMPTZ AS v FROM (VALUES ('2026-12-05 15:25:00.5+00'::TIMESTAMPTZ), (NULL)) t(ts)",
    ),
    (
        "TIMESTAMP",
        "SELECT * FROM (VALUES ('2026-12-05 15:25:00.123456'::TIMESTAMP), (NULL)) t(v)",
    ),
    (
        "TIME",
        "SELECT * FROM (VALUES ('15:25:00.5'::TIME), (NULL)) t(v)",
    ),
    (
        "UUID",
        "SELECT * FROM (VALUES ('6653e00d-61ca-2030-a1b2-c3d4e5f60718'::UUID), (NULL)) t(v)",
    ),
    (
        "BLOB",
        "SELECT * FROM (VALUES ('\\xAA\\x00'::BLOB), (NULL)) t(v)",
    ),
    (
        "UBIGINT",
        "SELECT * FROM (VALUES (18446744073709551615::UBIGINT), (NULL)) t(v)",
    ),
    ("FLOAT", "SELECT * FROM (VALUES (1.25::FLOAT), (NULL)) t(v)"),
    (
        "SMALLINT",
        "SELECT * FROM (VALUES ('-32768'::SMALLINT), (NULL)) t(v)",
    ),
    (
        "TIME_NS",
        "SELECT * FROM (VALUES ('12:00:00.123456789'::TIME_NS), (NULL)) t(v)",
    ),
    (
        "TIMESTAMP_NS",
        "SELECT * FROM (VALUES ('2026-12-05 15:25:00.123456789'::TIMESTAMP_NS), (NULL)) t(v)",
    ),
    (
        "ENUM('a', 'b')",
        "SELECT * FROM (VALUES ('b'::ENUM('a', 'b')), (NULL)) t(v)",
    ),
];

fn export(server: &Connection, sql: &str) -> Vec<u8> {
    let mut stmt = server.prepare(sql).unwrap();
    let arrow = stmt.query_arrow([]).unwrap();
    let schema = arrow.get_schema();
    let mut out = vec![];
    let mut writer = StreamWriter::try_new(&mut out, &schema).unwrap();
    for batch in arrow {
        writer.write(&batch).unwrap();
    }
    writer.finish().unwrap();
    drop(writer);
    out
}

fn import(app: &Connection, table: &str, ipc: &[u8]) -> Result<(), String> {
    let reader = StreamReader::try_new(ipc, None).map_err(|e| e.to_string())?;
    let schema = reader.schema();
    let batches: Vec<RecordBatch> = reader
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    mallard_desktop::workbench::load::load(app, table, &schema, &batches)
        .map_err(|e| format!("{e:#}"))
}

fn local_type(ty: &str) -> &str {
    match ty {
        "HUGEINT" => "DECIMAL(38,0)",
        "JSON" | "UUID" => "VARCHAR",
        t if t.starts_with("ENUM") => "VARCHAR",
        other => other,
    }
}

fn describe(conn: &Connection, sql: &str) -> Vec<(String, String)> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT column_name, column_type FROM (DESCRIBE {sql})"
        ))
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn texts(conn: &Connection, sql: &str, column: &str) -> Vec<Option<String>> {
    let mut stmt = conn
        .prepare(&format!("SELECT {column}::VARCHAR FROM ({sql})"))
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn every_type_round_trips_through_arrow_ipc() {
    let server = Connection::open_in_memory().unwrap();
    let app = Connection::open_in_memory().unwrap();
    let mut failures = vec![];
    for (i, (ty, sql)) in CASES.iter().enumerate() {
        let columns = describe(&server, sql);
        assert_eq!(columns[0].1, *ty, "{sql}");
        let ipc = export(&server, sql);
        let schema = StreamReader::try_new(&ipc[..], None).unwrap().schema();
        let arrow_type = format!("{:?}", schema.field(0).data_type());
        let table = format!("t{i}");
        let result = import(&app, &table, &ipc).and_then(|()| {
            let landed = describe(&app, &format!("SELECT * FROM {table}"))[0]
                .1
                .clone();
            let (want, got) = (
                texts(&server, sql, "v"),
                texts(&app, &format!("SELECT * FROM {table}"), "c0"),
            );
            if landed != local_type(ty) {
                Err(format!("landed as {landed}"))
            } else if want != got {
                Err(format!("values differ: sent {want:?}, got {got:?}"))
            } else {
                Ok(())
            }
        });
        println!(
            "{ty:<32} arrow {arrow_type:<60} {}",
            match &result {
                Ok(()) => "ok".into(),
                Err(e) => e.clone(),
            }
        );
        if let Err(e) = result {
            failures.push(format!("{ty}: {e}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_multi_batch_result_with_intervals_round_trips() {
    let server = Connection::open_in_memory().unwrap();
    let app = Connection::open_in_memory().unwrap();
    let sql = "SELECT i, CASE WHEN i % 7 = 0 THEN NULL ELSE to_days(i::INTEGER) + to_microseconds(i) END AS d, \
               CASE WHEN i % 5 = 0 THEN NULL ELSE 'r' || i END AS s FROM range(10000) t(i)";
    import(&app, "r", &export(&server, sql)).unwrap();
    let count = |sql: String| -> i64 { app.query_row(&sql, [], |r| r.get(0)).unwrap() };
    let landed = "SELECT c0 AS i, c1 AS d, c2 AS s FROM r";
    let diff = count(format!(
        "SELECT count(*) FROM ({landed} EXCEPT ALL ({sql}))"
    )) + count(format!(
        "SELECT count(*) FROM (({sql}) EXCEPT ALL {landed})"
    ));
    let nulls = count("SELECT count(*) FROM r WHERE c1 IS NULL".into());
    assert_eq!((diff, nulls), (0, 1429));
}

#[test]
fn what_cannot_round_trip_is_refused() {
    let server = Connection::open_in_memory().unwrap();
    let app = Connection::open_in_memory().unwrap();
    let sql = "SELECT '170141183460469231731687303715884105727'::HUGEINT AS v";
    let e = import(&app, "h", &export(&server, sql)).unwrap_err();
    assert!(e.contains("exceeding width 38"), "{e}");
    let sql = "SELECT [INTERVAL 1 DAY, NULL] AS v";
    let e = import(&app, "n", &export(&server, sql)).unwrap_err();
    assert!(e.contains("cast it to VARCHAR"), "{e}");
    let tables: i64 = app
        .query_row("SELECT count(*) FROM duckdb_tables()", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tables, 0);
}

#[test]
fn an_untyped_null_column_loads() {
    let server = Connection::open_in_memory().unwrap();
    let app = Connection::open_in_memory().unwrap();
    import(&app, "z", &export(&server, "SELECT NULL AS v, 1 AS w")).unwrap();
    let row: (Option<i32>, i32) = app
        .query_row("SELECT c0, c1 FROM z", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(row, (None, 1));
}

#[test]
fn typed_wide_integers_and_offset_times_load_locally() {
    use duckdb::arrow::{
        array::{Array, Decimal256Array, ListArray, StringArray},
        buffer::OffsetBuffer,
        datatypes::{DataType, Field, Schema, i256},
    };
    use std::sync::Arc;
    let field = |name: &str, ty: DataType, sql: &str| {
        let mut f = Field::new(name, ty, true);
        f.metadata_mut().insert(mallard_protocol::SQL_TYPE_KEY, sql);
        Arc::new(f)
    };
    let wide = Decimal256Array::from(vec![Some(i256::from_parts(u128::MAX, 0)), None])
        .with_precision_and_scale(39, 0)
        .unwrap();
    let list = ListArray::new(
        field("item", wide.data_type().clone(), "UHUGEINT"),
        OffsetBuffer::from_lengths([2]),
        Arc::new(wide),
        None,
    );
    let schema = Arc::new(Schema::new(vec![
        field("n", list.data_type().clone(), "UHUGEINT[]"),
        field("t", DataType::Utf8, "TIME WITH TIME ZONE"),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(list),
            Arc::new(StringArray::from(vec!["12:30:00-05:30"])),
        ],
    )
    .unwrap();
    let app = Connection::open_in_memory().unwrap();
    mallard_desktop::workbench::load::load(&app, "typed", &schema, &[batch]).unwrap();
    let (ty, n, missing, clock): (String, String, bool, String) = app
        .query_row(
            "SELECT typeof(c0), c0[1]::VARCHAR, c0[2] IS NULL, c1::VARCHAR FROM typed",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(ty, "UHUGEINT[]");
    assert_eq!(n, u128::MAX.to_string());
    assert!(missing);
    assert_eq!(clock, "12:30:00-05:30");
}
