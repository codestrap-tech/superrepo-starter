"""Profile the disposable server, its PostgreSQL catalog, and the same pinned SQL in DuckDB."""

import json
from pathlib import Path
import re
import subprocess
import tempfile
import time

import httpx

from pinning import Snapshot


def metadata(env):
    sql = """SELECT coalesce(sum(calls), 0), coalesce(sum(total_exec_time), 0)
             FROM pg_stat_statements WHERE userid = 'lake_reader'::regrole
             AND dbid = (SELECT oid FROM pg_database WHERE datname = current_database())"""
    line = subprocess.check_output(["psql", "-XAtw", "-d", "lake", "-c", sql], env=env, text=True)
    count, ms = line.strip().split("|")
    return int(count), float(ms)


def encoding(client, url):
    response = client.get(url)
    response.raise_for_status()
    sums = re.findall(r'^mallard_encode_seconds_sum\{stage="[^"]+"\} (\S+)$', response.text, re.M)
    return sum(map(float, sums)) * 1000 if sums else None


def measured(client, metrics, env, method, path, **kwargs):
    count, ms = metadata(env)
    first = encoding(client, metrics)
    start = time.perf_counter_ns()
    response = client.request(method, path, **kwargs)
    elapsed = (time.perf_counter_ns() - start) / 1e6
    response.raise_for_status()
    end_count, end_ms = metadata(env)
    last = encoding(client, metrics)
    return response, {
        "wall_ms": round(elapsed, 2),
        "metadata_calls": end_count - count,
        "metadata_ms": round(end_ms - ms, 3),
        "encode_ms": round(last - (first or 0), 3) if last is not None else None,
    }


def scan_cpu(node):
    own = node.get("timing", 0) if node.get("type") == "TABLE_SCAN" else 0
    return own + sum(scan_cpu(child) for child in node.get("children", []))


def profile(writer, url, metrics, env, version, cases, runs):
    manifest = json.loads(Path(cases).read_text())
    snapshot = Snapshot(version, manifest["schema"])
    queries = [snapshot.render(case["sql"]) for case in manifest["queries"]]
    with httpx.Client(
        base_url=url, headers={"Tailscale-User-Login": "benchmark@example.invalid"}
    ) as client:
        client.get("/context").raise_for_status()
        for run in range(1, runs + 1):
            writer.execute("UPDATE tickets SET minutes=minutes+1 WHERE id=120000")
            response, times = measured(client, metrics, env, "GET", "/context")
            catalog = response.json()
            if (
                catalog["snapshotId"]
                != writer.execute("SELECT id FROM ducklake_current_snapshot('lake')").fetchone()[0]
            ):
                raise ValueError("Catalog refresh did not observe the new snapshot")
            print(
                json.dumps(
                    {"run": run, "operation": "refresh", **times, "tables": len(catalog["tables"])}
                )
            )
            for index, sql in enumerate(queries, 1):
                for fmt in ("json", "arrow"):
                    _, times = measured(
                        client,
                        metrics,
                        env,
                        "POST",
                        "/sql",
                        json={"sql": sql, "format": fmt, "truncate": True},
                    )
                    print(
                        json.dumps(
                            {"run": run, "operation": "read", "case": index, "format": fmt, **times}
                        )
                    )
    with tempfile.TemporaryDirectory() as tmp:
        report = Path(tmp) / "profile.json"
        writer.execute("SET profiling_mode='detailed'")
        writer.execute("SET enable_profiling='json'")
        writer.execute("SET profiling_output=?", [str(report)])
        for run in range(1, runs + 1):
            for index, sql in enumerate(queries, 1):
                writer.execute(sql).fetchall()
                tree = json.loads(report.read_text())
                print(
                    json.dumps(
                        {
                            "run": run,
                            "case": index,
                            "planner_ms": round(1000 * tree["planner"]["total_time"], 3),
                            "optimizer_ms": round(1000 * tree["optimizer"]["total_time"], 3),
                            "scan_cpu_ms": round(
                                1000 * sum(scan_cpu(x) for x in tree["operator"]), 3
                            ),
                            "engine_ms": round(1000 * tree["query"]["total_time"], 3),
                            "io_ms": round(1000 * tree["io"]["total_read_time"], 3),
                            "bytes_read": tree["io"]["total_bytes_read"],
                        }
                    )
                )
