#!/usr/bin/env bash
set -euo pipefail

: "${SCOPE:?SCOPE required}"
: "${REGISTRY_URL:?REGISTRY_URL required}"
: "${TOKEN:?TOKEN required}"

[[ "$REGISTRY_URL" == */ ]] || REGISTRY_URL="${REGISTRY_URL}/"
npmrc="${NPM_CONFIG_USERCONFIG:-$HOME/.npmrc}"

echo "${SCOPE}:registry=${REGISTRY_URL}" >> "$npmrc"
echo "${REGISTRY_URL#*:}:_authToken=${TOKEN}" >> "$npmrc"
