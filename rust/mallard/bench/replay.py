"""Deterministic reference control for exercising the MCP benchmark without a model."""

import argparse
import asyncio
import os
from pathlib import Path
import sys

import simplejson as json
from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client

from run import exact_number


async def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--cases", required=True, type=Path)
    p.add_argument("--snapshot", required=True, type=int)
    args = p.parse_args()
    prompt = sys.stdin.read()
    entry = next(
        q
        for q in json.loads(args.cases.read_text())["questions"]
        if prompt.startswith(q["question"] + "\n")
    )
    params = StdioServerParameters(
        command=os.environ["MALLARD_BENCH_BINARY"],
        args=["mcp"],
        env={
            k: v
            for k, v in os.environ.items()
            if k
            in (
                "PATH",
                "MALLARD_JOURNEY",
                "MALLARD_URL",
                "SSL_CERT_FILE",
                "HTTPS_PROXY",
                "HTTP_PROXY",
                "NO_PROXY",
                "https_proxy",
                "http_proxy",
                "no_proxy",
            )
        },
    )
    async with stdio_client(params) as (r, w), ClientSession(r, w) as client:
        await client.initialize()
        read = await client.call_tool(
            "query", {"sql": entry["reference"].replace("{snapshot}", str(args.snapshot))}
        )
        if read.isError:
            raise RuntimeError("Reference read failed")
        # rmcp's structured representation may round a JSON number. Read the exact
        # text with Decimal support, including for numbers nested inside an answer.
        result = json.loads(read.content[0].text, use_decimal=True)
        value = result["rows"][0][0]
        sql_type = result["columns"][0]["type"]
        answer = (
            value if isinstance(value, str) and exact_number(sql_type)
            else json.dumps(value, use_decimal=True)
        )
        saved = await client.call_tool(
            "answer", {"answer": answer, "stepIds": [result["stepId"]]}
        )
        if saved.isError:
            raise RuntimeError("Reference answer failed")


if __name__ == "__main__":
    asyncio.run(main())
