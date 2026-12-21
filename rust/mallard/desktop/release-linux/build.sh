#!/bin/sh
set -eu

cd "$(dirname "$0")/../../../.."
image=rust/mallard/target/bookworm.tar
if [ -n "${GITHUB_ACTIONS:-}" ] && [ -f "$image" ]; then
  docker load -i "$image"
else
  docker build -q -t mallard-release-builder -f rust/mallard/desktop/release-linux/Dockerfile . >/dev/null
  if [ -n "${GITHUB_ACTIONS:-}" ]; then
    docker save -o "$image" mallard-release-builder
  fi
fi

if [ -n "${GITHUB_ACTIONS:-}" ]; then
  mkdir -p "$HOME/.cargo" rust/mallard/target
  exec docker run --rm --user "$(id -u):$(id -g)" \
    -v "$PWD:/src" -v "$HOME/.cargo:/cargo" -e CARGO_HOME=/cargo \
    -e CARGO_INCREMENTAL=0 -e CARGO_TARGET_DIR=/src/rust/mallard/target \
    mallard-release-builder
fi

if [ -n "${MALLARD_DEFAULT_URL:-}" ]; then set -- -e MALLARD_DEFAULT_URL; fi
docker run --rm --cpus="${MALLARD_LINUX_CPUS:-8}" "$@" \
  -v "$PWD":/src \
  -v mallard-release-cargo:/usr/local/cargo/registry \
  -v mallard-release-target:/target \
  -e CARGO_TARGET_DIR=/target \
  mallard-release-builder \
  sh -c 'asset=$(./release.sh --dry-run | tee /dev/stderr | sed -n "s/^Built //p") &&
    [ -n "$asset" ] && cp "$asset" /src/ && chown "$1" "/src/${asset##*/}" && echo "${asset##*/}"' \
  sh "$(id -u):$(id -g)"
