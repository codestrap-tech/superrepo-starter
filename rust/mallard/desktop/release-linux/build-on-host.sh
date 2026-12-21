#!/bin/sh
# Builds Mallard's Linux package for HOST's architecture on HOST, from COMMIT of
# this repository, in a Debian bookworm container, and copies the tarball into
# DIR. HOST is anything ssh accepts and needs Docker. release.sh runs this; see
# the README's Release section.
set -eu

[ $# = 3 ] || {
  echo "Usage: $0 HOST COMMIT DIR" >&2
  exit 2
}
host=$1
commit=$2
out=$3
root=$(git rev-parse --show-toplevel)

remote=$(ssh "$host" 'mktemp -d "$HOME/mallard-release.XXXXXX"')
trap 'ssh "$host" rm -rf "$remote"' EXIT

git -C "$root" archive --format=tar "$commit" | ssh "$host" tar -xf - -C "$remote"

asset=$(ssh "$host" sh -s -- "$remote" "${MALLARD_LINUX_CPUS:-8}" "${MALLARD_DEFAULT_URL:-}" <<'REMOTE'
set -eu
cd "$1"
MALLARD_LINUX_CPUS=$2 MALLARD_DEFAULT_URL=${3:-} rust/mallard/desktop/release-linux/build.sh
REMOTE
)
scp -q "$host:$remote/$asset" "$out/"
echo "$out/$asset"
