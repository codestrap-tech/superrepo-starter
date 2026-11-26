#!/bin/sh
# Install the Foundry CLI when the runner does not already have it.
set -eu

export PATH="${HOME}/.local/bin:${HOME}/.foundry/bin:/usr/local/bin:${PATH}"

if command -v foundry >/dev/null 2>&1; then
  foundry --version
  exit 0
fi

: "${FOUNDRY_URL:?FOUNDRY_URL is required to download the Foundry CLI}"
: "${FOUNDRY_TOKEN:?FOUNDRY_TOKEN is required to download the Foundry CLI}"
dest="$(mktemp "${TMPDIR:-/tmp}/foundry-cli-install.XXXXXX")"
trap 'rm -f "$dest"' EXIT
curl -fsSL "${FOUNDRY_URL%/}/code/api/extension/install-script" -H "Authorization: Bearer $FOUNDRY_TOKEN" -o "$dest"
# The installer uses TOKEN for its authenticated CLI download, before login exists.
TOKEN="$FOUNDRY_TOKEN" bash "$dest"

command -v foundry >/dev/null 2>&1
foundry --version
