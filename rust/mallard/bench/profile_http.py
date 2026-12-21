"""Separate client wall time, Mallard step time and the HTTP/journey residual."""

import argparse
import json
from pathlib import Path
import time

from pinning import Snapshot
from run import connection, request


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--cases", type=Path, required=True)
    p.add_argument("--snapshot", type=int, required=True)
    p.add_argument("--runs", type=int, default=3)
    args = p.parse_args()
    manifest = json.loads(args.cases.read_text())
    snap = Snapshot(args.snapshot, manifest["schema"])
    queries = ["SELECT 1 AS answer"] + [snap.render(q["sql"]) for q in manifest["queries"]]
    for run in range(1, args.runs + 1):
        with connection() as c:
            for operation, path in [
                ("connect", "/healthz"),
                ("keep_alive", "/healthz"),
                ("catalog", "/context"),
            ]:
                start = time.perf_counter_ns()
                request(c, "GET", path)
                print(
                    json.dumps(
                        {
                            "run": run,
                            "operation": operation,
                            "wall_ms": round((time.perf_counter_ns() - start) / 1e6, 2),
                        }
                    )
                )
            journey = request(
                c,
                "POST",
                "/journeys",
                json={"question": "Measure read latency", "agent": "mallard-bench"},
            ).json()["id"]
            wall = {}
            for index, sql in enumerate(queries):
                for fmt in ("json", "arrow"):
                    start = time.perf_counter_ns()
                    r = request(
                        c,
                        "POST",
                        "/sql",
                        json={"sql": sql, "journeyId": journey, "format": fmt, "truncate": True},
                    )
                    ms = (time.perf_counter_ns() - start) / 1e6
                    step = r.headers["mallard-step-id"] if fmt == "arrow" else r.json()["stepId"]
                    wall[step] = (index, fmt, ms)
            steps = request(c, "GET", f"/journeys/{journey}").json()["steps"]
            for step in steps:
                index, fmt, ms = wall[step["id"]]
                print(
                    json.dumps(
                        {
                            "run": run,
                            "case": index,
                            "format": fmt,
                            "wall_ms": round(ms, 2),
                            "step_ms": step["ms"],
                            "residual_ms": round(ms - step["ms"], 2),
                        }
                    )
                )
            request(
                c,
                "PUT",
                f"/journeys/{journey}/answer",
                json={"answer": "Latency measurements complete.", "stepIds": [steps[-1]["id"]]},
            )


if __name__ == "__main__":
    main()
