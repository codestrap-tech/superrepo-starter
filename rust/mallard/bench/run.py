"""Run fixed-snapshot benchmarks. Standard output contains measurements only."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import signal
import statistics
import subprocess
import tempfile
import time
from uuid import uuid4

import httpx

from pinning import Snapshot


def connection():
    url = httpx.URL(os.environ["MALLARD_URL"])
    if url.scheme != "https" or not url.host or url.userinfo or url.query or url.fragment:
        raise ValueError("Use a credential-free HTTPS MALLARD_URL")
    return httpx.Client(base_url=url, timeout=120, follow_redirects=False)


def request(client, method, path, **kwargs):
    res = client.request(method, path, **kwargs)
    if not res.is_success:
        raise RuntimeError(f"Mallard request failed with HTTP {res.status_code}")
    return res


def read(client, sql):
    started = time.perf_counter_ns()
    response = request(client, "POST", "/sql", json={"sql": sql})
    return response.json(), (time.perf_counter_ns() - started) / 1e6


def distribution(values):
    ordered = sorted(values)
    return {
        "median_ms": round(statistics.median(ordered), 2),
        "p95_ms": round(ordered[math.ceil(0.95 * len(ordered)) - 1], 2),
    }


def queries(manifest, snapshot, rounds, samples, open_pair=connection):
    cases = [snapshot.render(item["sql"]) for item in manifest["queries"]]
    expected = {}
    for run in range(1, rounds + 1):
        for index, sql in enumerate(cases, 1):
            cold, warm, hits = [], [], 0
            for _ in range(samples):
                # Same key within a pair, never reused by another pair or benchmark run.
                tagged = f"/* bench {uuid4().hex} */ {sql}"
                with open_pair() as client:
                    first, elapsed = read(client, tagged)
                    cold.append(elapsed)
                    second, elapsed = read(client, tagged)
                    warm.append(elapsed)
                hits += int(second["cached"])
                if first["cached"] or first["rows"] != second["rows"]:
                    raise ValueError("Unexpected cold hit or different rows in a matched pair")
                if expected.setdefault(index, first["rows"]) != first["rows"]:
                    raise ValueError("Pinned query results changed across samples")
            yield {
                "set": "queries",
                "case": index,
                "run": run,
                "samples": samples,
                "cold": distribution(cold),
                "warm": distribution(warm),
                "warm_cache_hits": hits,
            }


def same_value(a, b):
    # Comparing the canonical JSON also distinguishes false from 0 and arrays from objects.
    return json.dumps(a, sort_keys=True, ensure_ascii=False) == json.dumps(
        b, sort_keys=True, ensure_ascii=False
    )


def exact_number(sql_type):
    return sql_type in {"BIGINT", "UBIGINT", "HUGEINT", "UHUGEINT"} or sql_type.startswith("DECIMAL(")


def reference_matches(sql_type, value, expected):
    # Numeric reference answers may predate the exact-text wire encoding.
    if type(expected) in (int, float) and isinstance(value, str) and exact_number(sql_type):
        from decimal import Decimal

        return Decimal(value) == Decimal(str(expected))
    return same_value(value, expected)


def run_agent(command, prompt, env, cwd, timeout, capture=False):
    # A timed-out CLI may have a model adapter and a stdio MCP process below it.
    with subprocess.Popen(
        command,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE if capture else subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        text=True,
        cwd=cwd,
        env=env,
        start_new_session=True,
    ) as child:
        try:
            stdout, _ = child.communicate(prompt, timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.communicate()
            raise
        return child.returncode, stdout


# Passed to the MCP server by value. Proxy settings can hold credentials, so they stay off
# the agent's command line: Codex forwards them by name and Claude's servers inherit them.
MCP_ENV = ["MALLARD_URL", "MALLARD_JOURNEY", "SSL_CERT_FILE"]
PROXY_ENV = ["HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY", "https_proxy", "http_proxy", "no_proxy"]


def split_env(env):
    """The MCP server's variables, and the agent's environment without the fixture CA.

    A private CA in the agent's own SSL_CERT_FILE breaks its connection to the model API."""
    server = {name: env[name] for name in MCP_ENV if name in env}
    agent = {name: value for name, value in env.items() if name != "SSL_CERT_FILE"}
    return server, agent


def codex(prompt, env, cwd, mallard, timeout):
    server, env = split_env(env)
    server_env = ",".join(f"{name}={json.dumps(value)}" for name, value in server.items())
    cmd = [
        "codex",
        "exec",
        "--ephemeral",
        "--skip-git-repo-check",
        "--ignore-user-config",
        "--sandbox",
        "read-only",
        "--disable",
        "shell_tool",
        "--disable",
        "unified_exec",
        "--json",
        "-C",
        str(cwd),
        "-c",
        f"mcp_servers.mallard.command={json.dumps(mallard)}",
        "-c",
        'mcp_servers.mallard.args=["mcp"]',
        "-c",
        'mcp_servers.mallard.enabled_tools=["query","query_many","answer"]',
        "-c",
        f"mcp_servers.mallard.env={{{server_env}}}",
        "-c",
        f"mcp_servers.mallard.env_vars={json.dumps(PROXY_ENV)}",
        "-c",
        # Codex cancels MCP calls that need approval in exec mode.
        'mcp_servers.mallard.default_tools_approval_mode="approve"',
        "-",
    ]
    code, output = run_agent(cmd, prompt, env, cwd, timeout, capture=True)
    tools = set()
    for line in output.splitlines():
        try:
            item = json.loads(line).get("item", {})
        except (ValueError, AttributeError):
            continue
        if item.get("type") == "mcp_tool_call" and item.get("server") == "mallard":
            tools.add(item.get("tool"))
    return code, bool(tools & {"query", "query_many"}) and "answer" in tools


def claude(prompt, env, cwd, mallard, timeout):
    server_env, env = split_env(env)
    server = {"command": mallard, "args": ["mcp"], "env": server_env}
    tools = ["query", "query_many", "answer"]
    cmd = [
        "claude",
        "--print",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--setting-sources",
        "project",
        "--tools",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        json.dumps({"mcpServers": {"mallard": server}}),
        "--allowedTools",
        ",".join(f"mcp__mallard__{tool}" for tool in tools),
    ]
    code, output = run_agent(cmd, prompt, env, cwd, timeout, capture=True)
    used = set()
    for line in output.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if not isinstance(event, dict) or event.get("type") != "assistant":
            continue
        for block in event.get("message", {}).get("content", []):
            if isinstance(block, dict) and block.get("type") == "tool_use":
                used.add(block.get("name", "").removeprefix("mcp__mallard__"))
    return code, bool(used & {"query", "query_many"}) and "answer" in used


def grade(detail, snapshot, expected, from_agent):
    steps = detail["steps"]
    valid, sources = True, set()
    for step in steps:
        try:
            if snapshot.check(step["sql"]) and not step["error"]:
                sources.add(step["id"])
        except ValueError:
            valid = False
    try:
        matched = same_value(json.loads(detail["answer"]), expected)
    except (TypeError, ValueError):
        matched = False
    citations = detail["stepIds"]
    durations = [s["ms"] for s in steps]
    lake_ms = sum(durations) if steps and all(v is not None for v in durations) else None
    passed = bool(
        from_agent
        and valid
        and matched
        and citations
        and set(citations) <= sources
        and lake_ms is not None
    )
    return lake_ms, len(steps), passed


def questions(manifest, snapshot, rounds, args):
    mallard = shutil.which(args.mallard)
    if not mallard:
        raise ValueError("Build mallard or pass its binary with --mallard")
    mallard = str(Path(mallard).resolve())
    with connection() as client:
        for item in manifest["questions"]:
            ref, _ = read(client, snapshot.render(item["reference"]))
            if (
                len(ref["rows"]) != 1
                or [column["name"] for column in ref["columns"]] != ["answer"]
                or not reference_matches(ref["columns"][0]["type"], ref["rows"][0][0], item["expected"])
            ):
                raise ValueError("The pinned reference disagrees with the known answer")
        for run in range(1, rounds + 1):
            for index, item in enumerate(manifest["questions"], 1):
                question = item["question"]
                start = time.perf_counter_ns()
                journey = request(
                    client,
                    "POST",
                    "/journeys",
                    json={"question": question, "agent": args.agent_name},
                ).json()["id"]
                env = dict(os.environ, MALLARD_JOURNEY=journey, MALLARD_BENCH_BINARY=mallard)
                prompt = (
                    f"{question}\nUse only the mallard MCP tools to gather evidence and record your answer. "
                    f"Every physical table must be schema-qualified and followed by AT (VERSION => {snapshot.version}). "
                    "Put aliases before AT, as in schema.table AS t AT (VERSION => N). Available tables and columns at that version follow.\n"
                    + json.dumps(manifest["schema"])
                    + "\nUse query or query_many, then call answer and cite the successful step IDs. "
                    "Its answer argument must be the requested JSON value as text, with no prose. "
                    "Use the SQL data for the answer. Run no shell commands."
                )
                with tempfile.TemporaryDirectory(prefix="mallard-question-") as folder:
                    try:
                        if args.agent_command:
                            # Custom runners use the prompt on stdin and the Mallard stdio binary in env.
                            code, _ = run_agent(
                                args.agent_command, prompt, env, folder, args.timeout
                            )
                            evidence = code == 0
                        else:
                            agent = claude if args.agent == "claude" else codex
                            code, evidence = agent(prompt, env, Path(folder), mallard, args.timeout)
                    except subprocess.TimeoutExpired:
                        code, evidence = 124, False
                    total = (time.perf_counter_ns() - start) / 1e6
                detail = request(client, "GET", f"/journeys/{journey}").json()
                lake_ms, count, passed = grade(
                    detail, snapshot, item["expected"], code == 0 and evidence
                )
                yield {
                    "set": "questions",
                    "case": index,
                    "run": run,
                    "total_ms": round(total, 2),
                    "lake_ms": lake_ms,
                    "queries": count,
                    "passed": passed,
                    "agent_exit": code,
                }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("set", choices=("queries", "questions"))
    parser.add_argument("--cases", type=Path, required=True)
    parser.add_argument("--snapshot", type=int, required=True)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--samples", type=int, default=7)
    parser.add_argument("--mallard", default="mallard")
    parser.add_argument("--timeout", type=int, default=180)
    parser.add_argument("--agent", choices=("codex", "claude"), default="codex")
    parser.add_argument("--agent-name", help="Journey agent name; defaults to --agent")
    parser.add_argument(
        "--agent-command",
        nargs=argparse.REMAINDER,
        help="Alternative MCP agent adapter and arguments",
    )
    args = parser.parse_args()
    if min(args.runs, args.samples, args.timeout) < 1:
        parser.error("runs, samples and timeout must be positive")
    args.agent_name = args.agent_name or args.agent
    manifest = json.loads(args.cases.read_text())
    snapshot = Snapshot(args.snapshot, manifest["schema"])
    rows = (
        queries(manifest, snapshot, args.runs, args.samples)
        if args.set == "queries"
        else questions(manifest, snapshot, args.runs, args)
    )
    passed = True
    for row in rows:
        print(json.dumps(row, separators=(",", ":")), flush=True)
        passed &= row.get("passed", True)
    return int(not passed)


if __name__ == "__main__":
    raise SystemExit(main())
