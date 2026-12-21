#!/usr/bin/env bash
set -euo pipefail

workspace=$(cd "$(dirname "$0")/.." && pwd)
dockerfile="$workspace/server/Dockerfile"
metadata=$(cargo metadata --no-deps --format-version 1 --offline --manifest-path "$workspace/Cargo.toml")

members=$(jq -r '.workspace_root as $root | .packages[] | .manifest_path | ltrimstr($root + "/") | rtrimstr("/Cargo.toml")' <<<"$metadata")
server_needs=$(jq -r '
  .workspace_root as $root
  | (.packages | map({key: .name, value: .}) | from_entries) as $p
  | def needs($n): [$n] + [$p[$n].dependencies[] | select(.path != null and .kind != "dev") | needs(.name)[]];
  needs("mallard-server") | unique[] | $p[.].manifest_path | ltrimstr($root + "/") | rtrimstr("/Cargo.toml")' <<<"$metadata")

missing=()
for dir in $members; do
  grep -qxF "COPY $dir/Cargo.toml $dir/Cargo.toml" "$dockerfile" || missing+=("COPY $dir/Cargo.toml $dir/Cargo.toml")
  grep -Eq "^RUN mkdir -p (.* )?$dir/src( |$)" "$dockerfile" || missing+=("$dir/src in the RUN mkdir -p stub line")
done
for dir in $server_needs; do
  grep -qxF "COPY $dir/src $dir/src" "$dockerfile" || missing+=("COPY $dir/src $dir/src")
done

if ((${#missing[@]})); then
  echo "server/Dockerfile is missing workspace members:" >&2
  printf '  %s\n' "${missing[@]}" >&2
  exit 1
fi
echo "server/Dockerfile copies every workspace member"
