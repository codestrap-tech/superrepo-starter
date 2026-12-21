"""Read the synthetic bench fixture through two authenticated, TLS-verified front doors."""
import json
import ssl
import sys
from urllib.request import Request, urlopen
from pathlib import Path

from adbc_driver_flightsql import DatabaseOptions, dbapi


def connect(uri, ca, journey=None):
    options = {DatabaseOptions.TLS_ROOT_CERTS.value: ca}
    if journey:
        options[DatabaseOptions.RPC_CALL_HEADER_PREFIX.value + "journeyid"] = journey
    return dbapi.connect(uri, db_kwargs=options, autocommit=True)


def http(uri, path, ca, payload=None):
    url = uri.replace("grpc+tls://", "https://", 1) + path
    request = Request(url, data=json.dumps(payload).encode() if payload else None,
                      headers={"Content-Type": "application/json"})
    with urlopen(request, context=ssl.create_default_context(cadata=ca), timeout=15) as response:
        return json.load(response)


def refused(cursor, sql, reason):
    try:
        cursor.execute(sql)
        cursor.fetchall()
    except dbapi.Error as err:
        assert reason in str(err), err
    else:
        raise AssertionError(f"Expected refusal of {sql}")


def main():
    login, restricted, ca_file = sys.argv[1:]
    ca = Path(ca_file).read_text()
    journey = http(login, "/journeys", ca, {"question": "Which depots are in the fixture?"})["id"]
    with connect(login, ca, journey) as connection, connection.cursor() as cursor:
        cursor.execute("SELECT id, name FROM depots ORDER BY id LIMIT 2")
        frame = cursor.fetch_arrow_table().to_pandas()
        assert list(frame.itertuples(index=False, name=None)) == [(0, "Depot 0"), (1, "Depot 1")]
        cursor.execute("SELECT name FROM depots WHERE id = CAST(? AS BIGINT)", [3])
        assert cursor.fetchall() == [("Depot 3",)]
        cursor.execute("SELECT ? AS label", ["parcel"])
        assert cursor.fetchall() == [("parcel",)]
        refused(cursor, "DELETE FROM depots", "read-only")
        refused(cursor, "SELECT * FROM tickets", "the result has more than")
    steps = http(login, "/journeys/" + journey, ca)["steps"]
    successful = [step for step in steps if not step["error"]]
    assert [step["rowCount"] for step in successful] == [2, 1, 1]
    assert [step["params"] for step in successful] == [[], [3], ["parcel"]]
    assert successful[0]["firstRows"]["rows"][0] == ["0", "Depot 0"]
    with connect(restricted, ca) as connection, connection.cursor() as cursor:
        objects = connection.adbc_get_objects(depth="tables").read_all().to_pylist()
        assert all(s["db_schema_name"] != "main" for obj in objects for s in obj["catalog_db_schemas"])
        refused(cursor, "SELECT * FROM main.depots", "main")
    print("ADBC and pandas: typed rows, prepared parameter, journey, filtered catalog, and three refusals passed")


if __name__ == "__main__":
    main()
