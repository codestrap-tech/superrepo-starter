#!/bin/sh
# Builds Mallard from this checkout, or takes the binary that comes
# with a Linux release package, and installs it for the current user.
# Run ./install.sh --help for options.
set -eu

app_name="Mallard"
bin_name="mallard-desktop"
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
target_dir=${CARGO_TARGET_DIR:-../target}
# The cargo invocation below runs from the desktop member.
case $target_dir in
  /*) ;;
  *) target_dir=$here/$target_dir ;;
esac
bundle="$target_dir/release/$app_name.app"
binary="$target_dir/release/$bin_name"
# A Linux release package ships the built binary next to this script.
prebuilt="$here/$bin_name"
lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister

usage() {
  cat <<EOF
Usage: $0 [--prefix DIR] [--uninstall] [--bundle-only]

Builds Mallard with cargo and installs it.

  macOS  "$app_name.app" in /Applications, or ~/Applications if
         /Applications isn't writable.
  Linux  ~/.local/bin/$bin_name, a desktop entry and icons under ~/.local/share.
         In a release package, it installs the binary that came with it.

  --prefix DIR   Install into DIR instead: the .app goes in DIR on macOS;
                 DIR replaces ~/.local on Linux.
  --uninstall    Remove what the install put there (same --prefix, if any).
  --bundle-only  macOS: build and assemble rust/mallard/target/release/$app_name.app,
                 then stop.
EOF
}

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

prefix=""
mode=install
while [ $# -gt 0 ]; do
  case $1 in
    --prefix)
      [ $# -ge 2 ] || die "--prefix needs a directory"
      prefix=$2
      shift 2
      ;;
    --prefix=*)
      prefix=${1#--prefix=}
      shift
      ;;
    --uninstall) mode=uninstall; shift ;;
    --bundle-only) mode=bundle; shift ;;
    -h | --help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
done
if [ -n "$prefix" ]; then
  mkdir -p "$prefix"
  prefix=$(CDPATH='' cd -- "$prefix" && pwd)
fi

os=$(uname -s)
case $os in
  Darwin | Linux) ;;
  *) die "Only macOS and Linux are supported." ;;
esac
[ "$mode" != bundle ] || [ "$os" = Darwin ] || die "--bundle-only is for macOS."

# Appends word $2 to the space-separated list named $1 unless it's already there.
add_word() {
  eval "case \" \$$1 \" in *\" $2 \"*) ;; *) $1=\"\${$1:+\$$1 }$2\" ;; esac"
}

check_cargo() {
  command -v cargo >/dev/null 2>&1 && return
  die "cargo isn't installed. Install Rust with rustup (https://rustup.rs):
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
then open a new shell and run this again."
}

# GPUI links libxcb and libxkbcommon(-x11) and loads Wayland and the Vulkan
# loader at runtime; DuckDB needs a C++ compiler.
check_linux_libraries() {
  missing="" apt="" dnf="" pacman=""
  if ! command -v c++ >/dev/null 2>&1; then
    missing="c++"
    apt=build-essential dnf=gcc-c++ pacman=base-devel
  fi
  have_pkg_config=1
  if ! command -v pkg-config >/dev/null 2>&1; then
    have_pkg_config=0
    add_word missing pkg-config
    add_word apt pkg-config
    add_word dnf pkgconf-pkg-config
    add_word pacman pkgconf
  fi
  for module in xcb xkbcommon xkbcommon-x11 wayland-client wayland-egl vulkan; do
    if [ "$have_pkg_config" = 1 ] && pkg-config --exists "$module"; then
      continue
    fi
    add_word missing "$module"
    case $module in
      xcb) a=libxcb1-dev d=libxcb-devel p=libxcb ;;
      xkbcommon) a=libxkbcommon-dev d=libxkbcommon-devel p=libxkbcommon ;;
      xkbcommon-x11) a=libxkbcommon-x11-dev d=libxkbcommon-x11-devel p=libxkbcommon-x11 ;;
      wayland-*) a=libwayland-dev d=wayland-devel p=wayland ;;
      vulkan) a=libvulkan-dev d=vulkan-loader-devel p=vulkan-icd-loader ;;
    esac
    add_word apt "$a"
    add_word dnf "$d"
    add_word pacman "$p"
  done
  [ -z "$missing" ] && return
  die "Missing build dependencies: $missing
Install them with one of:
  sudo apt install $apt
  sudo dnf install $dnf
  sudo pacman -S --needed $pacman
then run this again."
}

build() {
  echo "Building with cargo. The first build compiles DuckDB and takes several minutes."
  (cd "$here" && cargo build --release --locked -p mallard-desktop -p mallard-client)
}

assemble_bundle() {
  rm -rf "$bundle"
  mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
  cp "$binary" "$(dirname "$binary")/mallard" "$bundle/Contents/MacOS/"
  codesign --force --sign - "$bundle/Contents/MacOS/mallard"
  cp "$here/macos/Info.plist" "$bundle/Contents/"
  cp "$here/macos/AppIcon.icns" "$bundle/Contents/Resources/"
  codesign --force --sign - "$bundle"
}

mac_apps_dir() {
  if [ -n "$prefix" ]; then
    echo "$prefix"
  elif [ -w /Applications ]; then
    echo /Applications
  else
    echo "$HOME/Applications"
  fi
}

install_mac() {
  dir=$(mac_apps_dir)
  dest="$dir/$app_name.app"
  mkdir -p "$dir"
  rm -rf "$dest"
  ditto "$bundle" "$dest"
  "$lsregister" -f "$dest"
  echo "Installed $dest. Open it from Spotlight, Launchpad or Finder."
}

uninstall_mac() {
  if [ -n "$prefix" ]; then
    set -- "$prefix/$app_name.app"
  else
    set -- "/Applications/$app_name.app" "$HOME/Applications/$app_name.app"
  fi
  removed=0
  for dest in "$@"; do
    [ -e "$dest" ] || continue
    "$lsregister" -u "$dest" || true
    rm -rf "$dest"
    echo "Removed $dest"
    removed=1
  done
  [ "$removed" = 1 ] || echo "$app_name.app isn't installed."
}

linux_paths() {
  root=${prefix:-$HOME/.local}
  bin="$root/bin/$bin_name"
  mcp="$root/libexec/mallard/mallard"
  desktop="$root/share/applications/$bin_name.desktop"
  icons="$root/share/icons/hicolor"
  png="$icons/512x512/apps/$bin_name.png"
  svg="$icons/scalable/apps/$bin_name.svg"
}

refresh_linux_caches() {
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "$root/share/applications" || true
  fi
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "$icons" || true
  fi
}

install_linux() {
  linux_paths
  mkdir -p "$(dirname "$bin")" "$(dirname "$desktop")" "$(dirname "$png")" "$(dirname "$svg")"
  mkdir -p "$(dirname "$mcp")"
  install -m 755 "$(dirname "$binary")/mallard" "$mcp"
  install -m 755 "$binary" "$bin"
  install -m 644 "$here/icon/icon-512.png" "$png"
  install -m 644 "$here/icon/icon.svg" "$svg"
  cat >"$desktop" <<EOF
[Desktop Entry]
Type=Application
Name=$app_name
Comment=SQL client for the Mallard lake
Exec=$bin
Icon=$bin_name
Terminal=false
Categories=Development;Database;
StartupWMClass=$bin_name
EOF
  chmod 644 "$desktop"
  refresh_linux_caches
  echo "Installed $bin and a launcher entry for $app_name."
  case ":$PATH:" in
    *":$(dirname "$bin"):"*) ;;
    *) echo "$(dirname "$bin") isn't on your PATH; add it to run $bin_name from a shell." ;;
  esac
}

uninstall_linux() {
  linux_paths
  for file in "$bin" "$mcp" "$desktop" "$png" "$svg"; do
    [ -e "$file" ] || continue
    rm -f "$file"
    echo "Removed $file"
  done
  refresh_linux_caches
}

case $mode in
  uninstall)
    if [ "$os" = Darwin ]; then uninstall_mac; else uninstall_linux; fi
    ;;
  bundle)
    check_cargo
    build
    assemble_bundle
    echo "Assembled $bundle"
    ;;
  install)
    if [ "$os" = Darwin ]; then
      check_cargo
      build
      assemble_bundle
      install_mac
    elif [ -f "$prebuilt" ]; then
      binary=$prebuilt
      install_linux
    else
      check_cargo
      check_linux_libraries
      build
      install_linux
    fi
    ;;
esac
