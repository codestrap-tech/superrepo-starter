"""Create and serve a disposable benchmark lake. All server credentials are fixture-local."""

import argparse
import json
import ssl
import sys
from contextlib import contextmanager
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.parse import quote
from urllib.request import urlopen

import duckdb
import httpx

HERE = Path(__file__).resolve().parent
SERVER = HERE.parent / "server"


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def check(args, env):
    subprocess.run(args, env=env, check=True, stdout=subprocess.DEVNULL)


def literal(s):
    return "'" + str(s).replace("'", "''") + "'"


@contextmanager
def lake(catalog, data, env):
    with duckdb.connect(":memory:", config={"threads": "2"}) as writer:
        if directory := env.get("MALLARD_DUCKDB_EXTENSION_DIRECTORY"):
            writer.execute("SET extension_directory = " + literal(directory))
        writer.execute("LOAD ducklake")
        writer.execute(
            f"ATTACH {literal(catalog)} AS lake (DATA_PATH {literal(data)}, METADATA_SCHEMA 'ducklake')"
        )
        writer.execute("USE lake")
        yield writer


@contextmanager
def process(args, env, log_path):
    with log_path.open("wb") as log:
        child = subprocess.Popen(args, env=env, stdout=log, stderr=log)
        try:
            yield child
        finally:
            child.terminate()
            try:
                child.wait(10)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


def ready(child, probe):
    for _ in range(200):
        if child.poll() is not None:
            raise RuntimeError("Fixture server exited during startup")
        try:
            if probe():
                return
        except OSError:
            pass
        time.sleep(0.05)
    raise RuntimeError("Fixture server did not become ready")


@contextmanager
def front_door(base):
    with (
        tempfile.TemporaryDirectory() as tls,
        subprocess.Popen(
            [sys.executable, SERVER / "tests/integration/support/tailnet_https.py", tls, base],
            stdout=subprocess.PIPE,
            text=True,
        ) as front,
    ):
        try:
            address = front.stdout.readline().strip()
            if not address.startswith("https://127.0.0.1:"):
                raise RuntimeError("The fixture HTTPS front door did not start")
            yield address, str(Path(tls) / "ca.pem")
        finally:
            front.terminate()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--server", type=Path, required=True)
    subs = parser.add_subparsers(dest="action", required=True)
    subs.add_parser("init")
    profile = subs.add_parser("profile")
    profile.add_argument("--cases", type=Path, default=HERE / "fixture/cases.json")
    profile.add_argument("--runs", type=int, default=3)
    cold = subs.add_parser("queries", help="Start a fresh query process for every cold/warm pair")
    cold.add_argument("--cases", type=Path, default=HERE / "fixture/cases.json")
    cold.add_argument("--runs", type=int, default=3)
    cold.add_argument("--samples", type=int, default=7)
    serve = subs.add_parser("serve")
    serve.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if min(getattr(args, "runs", 1), getattr(args, "samples", 1)) < 1:
        parser.error("runs and samples must be positive")
    root, server = args.root.resolve(), args.server.resolve()
    env = {
        k: os.environ[k]
        for k in (
            "PATH",
            "HOME",
            "LD_LIBRARY_PATH",
            "TMPDIR",
            "LANG",
            "MALLARD_DUCKDB_EXTENSION_DIRECTORY",
        )
        if k in os.environ
    }
    env.update(
        TZ="UTC",
        TOKIO_WORKER_THREADS="2",
        MALLARD_DUCKDB_THREADS="2",
        PGPASSWORD="fixture",
        MALLARD_WRITER_PASSWORD="fixture",
        MALLARD_READER_PASSWORD="fixture",
        MALLARD_API_PASSWORD="fixture",
    )
    data, pg = root / "data", root / "pg"
    if args.action == "init":
        root.mkdir(mode=0o700, parents=True, exist_ok=False)
        data.mkdir()
        check(
            ["initdb", "-D", pg, "-U", "postgres", "-A", "trust", "--no-locale", "--encoding=UTF8"],
            env,
        )
    with tempfile.TemporaryDirectory(prefix="mallard-pg-", dir="/tmp") as sock:
        pg_port = port()
        env.update(PGHOST=sock, PGPORT=str(pg_port), PGUSER="postgres")
        stats = (
            " -c shared_preload_libraries=pg_stat_statements" if args.action == "profile" else ""
        )
        check(
            [
                "pg_ctl",
                "-D",
                pg,
                "-l",
                root / "postgres.log",
                "-o",
                f"-c listen_addresses='' -k '{sock}' -p {pg_port}{stats}",
                "-w",
                "start",
            ],
            env,
        )
        try:
            role = "lake_writer" if args.action == "init" else "lake_reader"
            api_role = role if args.action == "init" else "analytics_api"
            catalog = f"ducklake:postgres:host={sock} port={pg_port} dbname=lake user={role}"
            http = port()
            server_env = dict(
                env,
                MALLARD_CATALOG=catalog,
                MALLARD_DATA_PATH=str(data),
                MALLARD_DATABASE_URL=f"postgresql://{api_role}@localhost/lake?host={quote(sock, safe='')}&port={pg_port}",
                MALLARD_HTTP_ADDR=f"127.0.0.1:{http}",
                MALLARD_METRICS_ADDR=f"127.0.0.1:{port()}",
            )
            if args.action == "init":
                check(
                    ["psql", "-X", "-d", "postgres", "-f", SERVER / "deploy/postgres-init.sql"], env
                )
                with process([server, "load"], server_env, root / "load.log") as loader:

                    def initialized():
                        sql = "SELECT to_regclass('journeys') IS NOT NULL AND to_regclass('ducklake.ducklake_snapshot') IS NOT NULL"
                        return (
                            subprocess.check_output(
                                ["psql", "-XAt", "-d", "lake", "-c", sql], env=env
                            ).strip()
                            == b"t"
                        )

                    ready(loader, initialized)
                with lake(catalog, data, env) as writer:
                    writer.execute((HERE / "fixture/seed.sql").read_text())
                    # Stable reference tables make the cost of refreshing an unchanged catalog measurable.
                    for i in range(12):
                        writer.execute(
                            f"CREATE TABLE dim_{i} AS SELECT i AS id, i % 13 AS band FROM range(2048) t(i)"
                        )
                    version = writer.execute(
                        "SELECT id FROM ducklake_current_snapshot('lake')"
                    ).fetchone()[0]
                    (root / "snapshot").write_text(str(version))
                    writer.execute("INSERT INTO tickets VALUES (120000, 7, 1000000, true)")
                return
            base = f"http://127.0.0.1:{http}"
            version = int((root / "snapshot").read_text())

            @contextmanager
            def query_process():
                with process([server, "query"], server_env, root / "query.log") as query:
                    ready(query, lambda: urlopen(base + "/healthz", timeout=2).read() == b"ok")
                    yield

            if args.action == "queries":
                from pinning import Snapshot
                from run import queries

                manifest = json.loads(args.cases.read_text())
                snapshot = Snapshot(version, manifest["schema"])
                with front_door(base) as (address, ca):
                    tls = ssl.create_default_context(cafile=ca)

                    @contextmanager
                    def open_pair():
                        with (
                            query_process(),
                            httpx.Client(
                                base_url=address, verify=tls, trust_env=False, timeout=120
                            ) as client,
                        ):
                            yield client

                    for row in queries(manifest, snapshot, args.runs, args.samples, open_pair):
                        print(json.dumps(row), flush=True)
                return
            with query_process():
                if args.action == "profile":
                    from engine import profile

                    check(
                        [
                            "psql",
                            "-Xw",
                            "-d",
                            "lake",
                            "-v",
                            "ON_ERROR_STOP=1",
                            "-c",
                            "CREATE EXTENSION IF NOT EXISTS pg_stat_statements",
                        ],
                        env,
                    )
                    with lake(
                        catalog.replace("user=lake_reader", "user=lake_writer"), data, env
                    ) as writer:
                        metrics = "http://" + server_env["MALLARD_METRICS_ADDR"] + "/metrics"
                        profile(
                            writer,
                            base,
                            metrics,
                            env,
                            version,
                            args.cases,
                            args.runs,
                        )
                    return
                command = args.command[1:] if args.command[:1] == ["--"] else args.command
                if not command:
                    parser.error("Pass a benchmark command after serve --")
                with front_door(base) as (address, ca):
                    client = dict(
                        os.environ,
                        MALLARD_URL=address,
                        SSL_CERT_FILE=ca,
                        NO_PROXY="127.0.0.1",
                        no_proxy="127.0.0.1",
                        MALLARD_BENCH_SNAPSHOT=str(version),
                    )
                    subprocess.run(command, env=client, check=True)
        finally:
            check(["pg_ctl", "-D", pg, "-m", "fast", "-w", "stop"], env)


if __name__ == "__main__":
    main()
