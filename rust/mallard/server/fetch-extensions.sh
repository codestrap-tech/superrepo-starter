#!/usr/bin/env bash
# Prefetch the signed extension files for the DuckDB release in ../Cargo.lock.
set -euo pipefail
version=v2.0.1
platform=linux_$(dpkg --print-architecture)
cache=${1:?expected an extension directory}/$version/$platform
mkdir -p "$cache"
while read -r name; do
    file=$name.duckdb_extension
    if [[ ! -s "$cache/$file" ]]; then
        download=$(mktemp "$cache/.$file.XXXXXX")
        trap 'rm -f -- "$download"' EXIT
        curl --compressed -fsSL --retry 2 "https://extensions.duckdb.org/$version/$platform/$file.gz" \
            | gzip -dc > "$download"
        chmod 644 "$download"
        mv "$download" "$cache/$file"
        trap - EXIT
    fi
done < "$(dirname "$0")/extensions.txt"
