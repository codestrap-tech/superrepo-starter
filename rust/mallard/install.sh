#!/bin/sh
set -eu

repo=codestrap-tech/superrepo-starter
tag_prefix=mallard-desktop-v
package=mallard-desktop
app_name=Mallard
api=https://api.github.com/repos/$repo

usage() {
  cat <<EOF
Installs the Mallard desktop app from its latest release.

  curl -fsSL https://raw.githubusercontent.com/$repo/main/rust/mallard/install.sh | sh

  --version VERSION  Install that version, for example 0.2.14.
  --prefix DIR       macOS: put $app_name.app in DIR instead of /Applications.
                     Linux: use DIR instead of ~/.local.

Pass options after "sh -s --". Run it again to update.
For a private repository, sign in with "gh auth login" or set GH_TOKEN.
EOF
}

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

fetch() {
  accept=$1
  shift
  if [ -n "$token" ]; then
    curl -fsSL -H "Accept: $accept" -H "Authorization: Bearer $token" "$@"
  else
    curl -fsSL -H "Accept: $accept" "$@"
  fi
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

main() {
  version=""
  prefix=""
  while [ $# -gt 0 ]; do
    case $1 in
      --version)
        [ $# -ge 2 ] || die "--version needs a version"
        version=$2
        shift 2
        ;;
      --prefix)
        [ $# -ge 2 ] || die "--prefix needs a directory"
        prefix=$2
        shift 2
        ;;
      -h | --help) usage; exit 0 ;;
      *) usage >&2; exit 2 ;;
    esac
  done

  case "$(uname -s) $(uname -m)" in
    "Darwin arm64") platform=macos-arm64 extension=zip ;;
    "Linux x86_64") platform=linux-x86_64 extension=tar.gz ;;
    "Linux aarch64" | "Linux arm64") platform=linux-aarch64 extension=tar.gz ;;
    Darwin*) die "The Mac release is for Apple Silicon. On an Intel Mac, build from source:
  https://github.com/$repo/tree/main/rust/mallard/desktop#build-from-source" ;;
    *) die "Mallard releases cover macOS on Apple Silicon and Linux on x86_64 or aarch64." ;;
  esac
  command -v curl >/dev/null 2>&1 || die "Install curl first."

  token=${GH_TOKEN:-${GITHUB_TOKEN:-}}
  if [ -z "$token" ] && command -v gh >/dev/null 2>&1; then
    token=$(gh auth token 2>/dev/null || true)
  fi
  sign_in='If the repository is private to you, sign in with "gh auth login" or set GH_TOKEN.'

  if [ -z "$version" ]; then
    tags=$(fetch application/vnd.github+json "$api/releases?per_page=100") ||
      die "Couldn't read Mallard's releases from GitHub.
$sign_in"
    version=$(printf '%s\n' "$tags" |
      sed -n "s/^ *\"tag_name\": \"$tag_prefix\(.*\)\",\$/\1/p" | head -n 1)
    [ -n "$version" ] || die "No Mallard release found."
  fi
  file=$package-$version-$platform.$extension

  release=$(fetch application/vnd.github+json "$api/releases/tags/$tag_prefix$version") ||
    die "Couldn't find Mallard $version among the releases at https://github.com/$repo/releases.
$sign_in"
  found=$(printf '%s\n' "$release" | awk -v want="$file" '
    function value(line) { sub(/^[^:]*: "/, "", line); sub(/".*$/, "", line); return line }
    /"url": "[^"]*\/releases\/assets\/[0-9]+"/ { url = value($0) }
    /^ *"name": "/ { chosen = (value($0) == want); if (chosen) asset = url }
    /^ *"digest": "sha256:/ { if (chosen && digest == "") digest = value($0) }
    END { print asset; print digest }')
  asset=$(printf '%s\n' "$found" | sed -n 1p)
  digest=$(printf '%s\n' "$found" | sed -n 2p)
  [ -n "$asset" ] || die "Mallard $version has no package for $platform."

  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  echo "Downloading Mallard $version for $platform."
  fetch application/octet-stream -o "$work/$file" "$asset" || die "The download failed."
  if [ -n "$digest" ]; then
    [ "$(sha256 "$work/$file")" = "${digest#sha256:}" ] ||
      die "The download doesn't match the checksum GitHub recorded for it. Nothing was installed."
  fi

  if [ "$extension" = zip ]; then
    ditto -x -k "$work/$file" "$work"
    [ -d "$work/$app_name.app" ] || die "The package has no $app_name.app."
    if [ -n "$prefix" ]; then
      dir=$prefix
    elif [ -w /Applications ]; then
      dir=/Applications
    else
      dir=$HOME/Applications
    fi
    mkdir -p "$dir"
    rm -rf "$dir/$app_name.app"
    ditto "$work/$app_name.app" "$dir/$app_name.app"
    lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
    [ ! -x "$lsregister" ] || "$lsregister" -f "$dir/$app_name.app"
    echo "Installed Mallard $version in $dir. Open it from Spotlight, Launchpad or Finder."
    if pgrep -x "$package" >/dev/null 2>&1; then
      echo "Mallard is running. Quit and reopen it to use this version."
    fi
  else
    tar -xzf "$work/$file" -C "$work"
    if [ -n "$prefix" ]; then
      "$work/$package-$version/install.sh" --prefix "$prefix"
    else
      "$work/$package-$version/install.sh"
    fi
  fi
}

main "$@"
