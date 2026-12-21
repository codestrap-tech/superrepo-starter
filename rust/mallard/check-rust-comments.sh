#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
if git grep -nE -e '^[[:space:]]*//' --and --not -e '^[[:space:]]*// SAFETY:' -- ':(glob)**/*.rs'; then
    exit 1
else
    status=$?
    [[ $status == 1 ]] || exit "$status"
fi
