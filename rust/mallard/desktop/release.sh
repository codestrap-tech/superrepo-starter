#!/bin/sh
# Builds this machine's Mallard package, and Linux packages on any hosts named,
# and attaches them to the GitHub release for the version in Cargo.toml.
# Releases are made by hand from a commit on main. Run ./release.sh --help.
set -eu

app_name="Mallard"
bin_name="mallard-desktop"
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
target_dir=${CARGO_TARGET_DIR:-$here/../target}
dist="$target_dir/dist"

usage() {
  cat <<EOF
Usage: $0 [--dry-run] [LINUX_HOST...]

Builds this machine's package from the current commit and attaches it to the
GitHub release $bin_name-v<version>, where <version> is Cargo.toml's. The first
run creates the release at this commit; a later run adds its packages and must
be on the same commit. Running it again replaces the packages it builds.

Each LINUX_HOST (anything ssh accepts, with Docker) builds a package for its
own architecture from the committed HEAD in a Debian bookworm container, while
this machine builds its own. MALLARD_LINUX_CPUS limits each container (8).

  macOS  $bin_name-<version>-macos-<arch>.zip, holding $app_name.app
  Linux  $bin_name-<version>-linux-<arch>.tar.gz, holding the binary, its icons
         and install.sh, which installs that binary instead of building

  --dry-run  Only build the packages, into $dist.
  --publish  In Actions, publish all three packages already in $dist.
EOF
}

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

release_notes() {
  cat <<EOF
Install or update on macOS (Apple Silicon) or Linux (\`x86_64\` or \`aarch64\`):

\`\`\`sh
curl -fsSL https://raw.githubusercontent.com/$repo/main/rust/mallard/install.sh | sh -s -- --version $version
\`\`\`

The Linux builds were made on Debian 12 (bookworm) and need glibc 2.36 or newer. Each package includes the \`mallard\` command-line client.

See rust/mallard/desktop/README.md.
EOF
}

dry_run=0
publish=0
case ${1:-} in
  --dry-run) dry_run=1; shift ;;
  --publish) publish=1; shift ;;
  -h | --help) usage; exit 0 ;;
  -*) usage >&2; exit 2 ;;
esac

cd "$here"
os=$(uname -s)
arch=$(uname -m)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[ -n "$version" ] || die "Cargo.toml has no version."
tag="$bin_name-v$version"

if [ "$publish" = 1 ]; then
  [ "${GITHUB_REF:-}" = refs/heads/main ] || die "Publish from main."
  set -- "$dist/$bin_name-$version-macos-arm64.zip" \
    "$dist/$bin_name-$version-linux-x86_64.tar.gz" \
    "$dist/$bin_name-$version-linux-aarch64.tar.gz"
  for asset do
    [ -s "$asset" ] || die "Missing package: $asset"
  done
  repo=$GITHUB_REPOSITORY
  gh api --method POST "repos/$repo/git/refs" -f ref="refs/tags/$tag" -f sha="$GITHUB_SHA" --silent
  exec gh release create "$tag" --verify-tag --title "$app_name $version" --notes "$(release_notes)" "$@"
fi

if [ "$os" = Darwin ]; then
  plist_version=$(plutil -extract CFBundleShortVersionString raw macos/Info.plist)
  [ "$plist_version" = "$version" ] ||
    die "macos/Info.plist says $plist_version and Cargo.toml says $version; make them match."
fi

# Linux containers build from an archive with no Git history, so ask only when needed.
if [ "$dry_run" = 0 ] || [ $# -gt 0 ]; then
  commit=$(git rev-parse HEAD)
fi
if [ "$dry_run" = 0 ]; then
  command -v gh >/dev/null 2>&1 || die "Install the GitHub CLI (gh) and sign in first."
  [ -z "$(git status --porcelain -- . ../Cargo.toml ../Cargo.lock ../sql)" ] ||
    die "This app has uncommitted changes; release from a clean checkout of main."
  git fetch -q origin main
  git merge-base --is-ancestor "$commit" origin/main ||
    die "$commit isn't on main; release from a commit on main."
  if gh release view "$tag" >/dev/null 2>&1; then
    released=$(git ls-remote origin "refs/tags/$tag" | cut -f1)
    [ "$released" = "$commit" ] ||
      die "$tag was made from $released. Check that commit out to add this system's package, or raise the version in Cargo.toml and macos/Info.plist for a new release."
  fi
fi

mkdir -p "$dist"
linux_dist="$dist/linux"
rm -rf "$linux_dist"
mkdir -p "$linux_dist"
pids=""
for host in "$@"; do
  echo "Building the Linux package on $host; its log is $linux_dist/$host.log."
  release-linux/build-on-host.sh "$host" "$commit" "$linux_dist" >"$linux_dist/$host.log" 2>&1 &
  pids="$pids $!:$host"
done

case $os in
  Darwin)
    ./install.sh --bundle-only
    asset="$dist/$bin_name-$version-macos-$arch.zip"
    rm -f "$asset"
    ditto -c -k --keepParent "$target_dir/release/$app_name.app" "$asset"
    ;;
  Linux)
    echo "Building with cargo. The first build compiles DuckDB and takes several minutes."
    cargo build --release --locked -p mallard-desktop -p mallard-client
    package="$bin_name-$version"
    rm -rf "${dist:?}/$package"
    mkdir -p "$dist/$package/icon"
    cp "$target_dir/release/$bin_name" "$target_dir/release/mallard" install.sh "$dist/$package/"
    cp icon/icon-512.png icon/icon.svg "$dist/$package/icon/"
    asset="$dist/$package-linux-$arch.tar.gz"
    tar -C "$dist" -czf "$asset" "$package"
    ;;
  *) die "Only macOS and Linux are supported." ;;
esac
echo "Built $asset"

failed=""
for job in $pids; do
  wait "${job%%:*}" || failed="$failed ${job#*:}"
done
[ -z "$failed" ] || die "The Linux build failed on$failed; see $linux_dist."
set -- "$asset"
for linux_asset in "$linux_dist"/*.tar.gz; do
  if [ -e "$linux_asset" ]; then
    echo "Built $linux_asset"
    set -- "$@" "$linux_asset"
  fi
done
[ "$dry_run" = 0 ] || exit 0

if ! gh release view "$tag" >/dev/null 2>&1; then
  repo=$(gh repo view --json nameWithOwner -q .nameWithOwner)
  gh release create "$tag" --target "$commit" --title "$app_name $version" --notes "$(release_notes)"
fi
gh release upload "$tag" "$@" --clobber
gh release view "$tag" --json url -q .url
