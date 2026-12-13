#!/usr/bin/env bash
# Install what edm needs to be built and to run, on Debian, Ubuntu, Fedora, Arch and the
# distributions made from them. It says first what it will do, and asks.
#
# usage: tools/install-deps.sh [-y] [-n]
#
#   -y  go ahead without asking
#   -n  say what would be done, and do nothing
#
# Run it as yourself and not under sudo. It asks sudo for the packages alone, and does
# everything else as you.
#
# - Packages, through apt, dnf or pacman, and only those that are missing: a C compiler,
#   make, patch, cmake, pkg-config, libclang, the headers of ALSA, libunistring,
#   libdeflate and ncurses, curl, and ffmpeg where the shell finds no ffmpeg and ffprobe.
# - notcurses 3.0.17, built from its source into deps/notcurses in this folder as static
#   libraries, and installed nowhere else. The release is fetched from GitHub, checked
#   against the checksum below, and given tools/notcurses-tmux-da1.patch: without it,
#   every notcurses up to 3.0.18 waits for good at its start inside a tmux of 3.4 or newer
#   that was built with sixel, as those of Arch and Ubuntu 26.04 are. That is also why the
#   notcurses of a distribution is not used. The parts edm does not use are left out of
#   the build. The Makefile looks for it in deps/notcurses, and an edm built from it has
#   notcurses inside it, so that it needs nothing of this folder to run.
# - Rust 1.88 or newer. Nothing, if cargo and rustc are that new. Else rustup, the way
#   https://rustup.rs gives it, for you alone: into ~/.cargo and ~/.rustup, and
#   ~/.cargo/bin onto the PATH of the shells you start from then on.
#
# yt-dlp, which plays from YouTube, is left to you. YouTube changes often, and the yt-dlp
# of a distribution is soon too old to follow it. Its readme says how to install it.

# Started as `sh tools/install-deps.sh`, which is dash on Debian and Ubuntu.
if [ -z "${BASH_VERSION:-}" ]; then exec bash "$0" "$@"; fi

set -euo pipefail

NC_VERSION=3.0.17
NC_SHA256=b0fbe824984fe25b5a16770dbd00b85d44db5d09cc35bd881b95335d0db53128
NC_URL=https://github.com/dankamongmen/notcurses/archive/refs/tags/v$NC_VERSION.tar.gz
RUST_MIN=1.88

here=$(cd -- "$(dirname -- "$0")/.." && pwd)
deps=$here/deps
prefix=$deps/notcurses
nc_patch=$here/tools/notcurses-tmux-da1.patch
# What deps/notcurses says it is, in a line of its own: a build of another version, or
# one without the patch, is built again.
nc_build=$NC_VERSION+tmux-da1

yes=0 dry=0
while getopts yn opt; do
  case $opt in
    y) yes=1 ;;
    n) dry=1 ;;
    *) sed -n 's/^# usage: /usage: /p' "$0" >&2; exit 2 ;;
  esac
done

say() { printf '%s\n' "$*"; }
step() { printf '\n== %s\n' "$*"; }
die() { printf 'install-deps: %s\n' "$*" >&2; exit 1; }

# Is the version $1 at least $2? Anything after the numbers is left out: 1.88.0-nightly
# is 1.88.0.
at_least() {
  local v
  v=$(printf '%s' "$1" | grep -oE '^[0-9]+(\.[0-9]+)*' || true)
  [ -n "$v" ] && [ "$(printf '%s\n%s\n' "$2" "$v" | sort -V | head -n1)" = "$2" ]
}

if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ]; then
  die "run this as yourself, without sudo. It asks sudo for the packages alone."
fi
if [ "$(id -u)" = 0 ]; then sudo=(); else sudo=(sudo); fi

# A rustup installed before, in a shell that has not been told of it yet.
cargo_home=${CARGO_HOME:-$HOME/.cargo}
cargo_bin=$cargo_home/bin
path_before=$PATH
case ":$PATH:" in
  *":$cargo_bin:"*) ;;
  *) if [ -d "$cargo_bin" ]; then PATH=$cargo_bin:$PATH; fi ;;
esac
# A notcurses that this script built before.
export PKG_CONFIG_PATH=$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}

[ -r /etc/os-release ] || die "there is no /etc/os-release to tell which system this is."
# Read in a shell of its own, so that what it sets stays there.
# shellcheck source=/dev/null
{ read -r os_id; read -r os_like; read -r os_name; } < <(
  . /etc/os-release && printf '%s\n%s\n%s\n' "${ID:-}" "${ID_LIKE:-}" "${PRETTY_NAME:-${ID:-}}"
)

case " $os_id $os_like " in
  *" debian "* | *" ubuntu "*)
    pm=apt
    pkgs=(build-essential patch cmake pkg-config libclang-dev libasound2-dev
      libunistring-dev libdeflate-dev libncurses-dev)
    pkg_ffmpeg=ffmpeg
    ;;
  *" fedora "*)
    pm=dnf
    pkgs=(gcc make patch cmake pkgconf-pkg-config clang-devel alsa-lib-devel
      libunistring-devel libdeflate-devel ncurses-devel)
    pkg_ffmpeg=ffmpeg-free
    ;;
  *" arch "*)
    pm=pacman
    pkgs=(base-devel patch cmake pkgconf clang alsa-lib libunistring libdeflate ncurses)
    pkg_ffmpeg=ffmpeg
    ;;
  *)
    die "$os_name is not a system this script knows: it knows those with apt, dnf or pacman.
What edm needs is in the readme, under \"What it needs\"."
    ;;
esac

installed() {
  case $pm in
    apt) dpkg-query -W -f='${Status}' "$1" 2>/dev/null | grep -q 'ok installed$' ;;
    dnf) rpm -q --quiet "$1" ;;
    pacman) pacman -Qq "$1" >/dev/null 2>&1 ;;
  esac
}

# What is missing, and how each part is to be had.
missing=()
for p in "${pkgs[@]}"; do installed "$p" || missing+=("$p"); done
command -v curl >/dev/null || missing+=(curl)
if ! command -v ffmpeg >/dev/null || ! command -v ffprobe >/dev/null; then
  missing+=("$pkg_ffmpeg")
fi

if command -v pkg-config >/dev/null &&
  [ "$(pkg-config --variable=edm_build notcurses 2>/dev/null)" = "$nc_build" ]; then
  nc_how=have
  nc_say="notcurses $NC_VERSION, with the fix for tmux, in deps/notcurses"
else
  nc_how=build
  other=$(pkg-config --modversion notcurses 2>/dev/null || true)
  nc_say="notcurses $NC_VERSION, with the fix for tmux, built from its source into deps/notcurses${other:+: the $other that pkg-config finds has not got the fix}"
  case $here in
    *[[:space:]]*) die "the path of this folder has a space in it, which a build of notcurses here cannot take: $here" ;;
  esac
fi

rustc_v=$(rustc --version 2>/dev/null | awk '{ print $2 }' || true)
if command -v cargo >/dev/null && at_least "${rustc_v:-}" "$RUST_MIN"; then
  rust_how=have
  rust_say="Rust $rustc_v"
elif command -v rustup >/dev/null; then
  rust_how=update
  rust_say="rustup update stable${rustc_v:+: rustc is $rustc_v, and edm needs $RUST_MIN or newer}"
else
  rust_how=rustup
  rust_say="rustup, into ~/.cargo and ~/.rustup${rustc_v:+: rustc is $rustc_v, and edm needs $RUST_MIN or newer}"
fi

# Asked once for all of it, so the package manager is not to ask again.
case $pm in
  apt) install_cmd=(apt-get install -y) ;;
  dnf) install_cmd=(dnf install -y) ;;
  pacman) install_cmd=(pacman -S --needed --noconfirm) ;;
esac

say "What edm needs, on $os_name:"
say ""
if [ ${#missing[@]} -gt 0 ]; then
  say "  packages:   ${sudo[*]:+${sudo[*]} }$pm install ${missing[*]}"
else
  say "  packages:   all there"
fi
say "  notcurses:  $nc_say"
say "  Rust:       $rust_say"

if [ ${#missing[@]} -eq 0 ] && [ "$nc_how" = have ] && [ "$rust_how" = have ]; then
  say ""
  say "Everything is here. Build and install edm with: make install"
  exit 0
fi
[ "$dry" = 1 ] && exit 0

if [ "$yes" = 0 ]; then
  [ -t 0 ] || die "nothing to ask with: run it in a terminal, or with -y."
  printf '\nGo ahead? [Y/n] '
  read -r reply
  case $reply in "" | [Yy]*) ;; *) say "Nothing was done."; exit 1 ;; esac
fi

if [ ${#missing[@]} -gt 0 ]; then
  step "Packages"
  case $pm in
    apt)
      # With -y nobody is there to answer the questions a package may ask.
      quiet=()
      [ "$yes" = 1 ] && quiet=(env DEBIAN_FRONTEND=noninteractive)
      "${sudo[@]}" "${quiet[@]}" apt-get update
      "${sudo[@]}" "${quiet[@]}" "${install_cmd[@]}" "${missing[@]}"
      ;;
    *) "${sudo[@]}" "${install_cmd[@]}" "${missing[@]}" ;;
  esac
fi

case $rust_how in
  rustup)
    step "Rust, through rustup"
    # rustup's own check for a Rust of the distribution is left out: the one it would
    # find is too old, which is why rustup is installed. rustup 1.29 prints what it found
    # of a C compiler, in lines meant for cargo (cargo:rerun-if-env-changed=CC, CC = None):
    # those are left out of what is shown.
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
      RUSTUP_INIT_SKIP_PATH_CHECK=yes sh -s -- -y --profile minimal --component clippy,rustfmt |
      { grep -vE '^cargo:|^[A-Za-z0-9_-]+ = (None|Some\(.*\))$' || true; }
    PATH=$cargo_bin:$PATH
    ;;
  update)
    step "Rust, through rustup"
    rustup update stable
    rustup default >/dev/null 2>&1 || rustup default stable
    ;;
esac
rustc_v=$(rustc --version 2>/dev/null | awk '{ print $2 }' || true)
at_least "${rustc_v:-}" "$RUST_MIN" ||
  die "rustc is ${rustc_v:-not there} after all, and edm needs $RUST_MIN or newer. If rustup is held to an older one: rustup default stable"

if [ "$nc_how" = build ]; then
  step "notcurses $NC_VERSION, from its source"
  tarball=$deps/notcurses-$NC_VERSION.tar.gz
  src=$deps/notcurses-$NC_VERSION
  build=$deps/notcurses-build
  log=$deps/notcurses-build.log
  mkdir -p "$deps"
  if ! { [ -f "$tarball" ] && printf '%s  %s\n' "$NC_SHA256" "$tarball" | sha256sum -c --quiet - >/dev/null 2>&1; }; then
    say "fetching $NC_URL"
    curl --proto '=https' -fsSL -o "$tarball.part" "$NC_URL"
    printf '%s  %s\n' "$NC_SHA256" "$tarball.part" | sha256sum -c --quiet - ||
      die "what was fetched is not the notcurses $NC_VERSION it should be: its checksum is not $NC_SHA256"
    mv "$tarball.part" "$tarball"
  fi
  rm -rf "$src" "$build" "$prefix"
  tar -C "$deps" -xzf "$tarball"
  patch -d "$src" -p1 --forward --silent <"$nc_patch" ||
    die "tools/notcurses-tmux-da1.patch does not go into notcurses $NC_VERSION"
  say "building, which takes a minute or two (what it says goes to deps/notcurses-build.log)"
  {
    cmake -S "$src" -B "$build" \
      -DCMAKE_BUILD_TYPE=Release \
      -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_INSTALL_LIBDIR=lib \
      -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
      -DUSE_MULTIMEDIA=none -DUSE_CXX=OFF -DUSE_DOCTEST=OFF -DUSE_PANDOC=OFF -DUSE_POC=OFF \
      -DUSE_GPM=OFF -DUSE_QRCODEGEN=OFF -DUSE_STATIC=ON \
      -DBUILD_EXECUTABLES=OFF -DBUILD_FFI_LIBRARY=OFF -DBUILD_TESTING=OFF
    cmake --build "$build" -j "$(nproc)"
    cmake --install "$build"
  } >"$log" 2>&1 || { tail -n 30 "$log" >&2; die "notcurses did not build. All it said is in $log"; }

  # Static libraries only, so that the linker can find nothing else. notcurses installs
  # pkg-config files for linking against its shared libraries: these say instead what a
  # static link needs, which is more than those say (libdeflate, and terminfo), and they
  # find the folder from where they lie, so that this one can be moved.
  terminfo=$(sed -n 's/^Requires.private: *//p' "$prefix/lib/pkgconfig/notcurses-core.pc")
  terminfo=${terminfo//;/ }
  rm -rf "$prefix"/lib/*.so* "$prefix"/lib/pkgconfig/*.pc "$prefix/lib/cmake"
  cat >"$prefix/lib/pkgconfig/notcurses-core.pc" <<EOF
prefix=\${pcfiledir}/../..
libdir=\${prefix}/lib
includedir=\${prefix}/include
edm_build=$nc_build

Name: notcurses-core
Description: notcurses core with the fix for tmux, static, as tools/install-deps.sh of edm built it
Version: $NC_VERSION
Requires: ${terminfo:-tinfo}
Libs: -L\${libdir} -lnotcurses-core -lunistring -ldeflate -lm
Cflags: -I\${includedir}
EOF
  cat >"$prefix/lib/pkgconfig/notcurses.pc" <<EOF
prefix=\${pcfiledir}/../..
libdir=\${prefix}/lib
includedir=\${prefix}/include
edm_build=$nc_build

Name: notcurses
Description: notcurses with the fix for tmux, static, as tools/install-deps.sh of edm built it
Version: $NC_VERSION
Requires: notcurses-core
Libs: -L\${libdir} -lnotcurses
Cflags: -I\${includedir}
EOF
  rm -rf "$src" "$build"
  say "installed into deps/notcurses"
fi

step "What there is now"
fail=0
check() { if "${@:2}" >/dev/null 2>&1; then say "  ok       $1"; else say "  MISSING  $1"; fail=1; fi; }
nc_is() { [ "$(pkg-config --variable=edm_build notcurses 2>/dev/null)" = "$nc_build" ]; }
check "notcurses $NC_VERSION, with the fix for tmux, in deps/notcurses" nc_is
check "Rust $rustc_v" at_least "$rustc_v" "$RUST_MIN"
check "ffmpeg" command -v ffmpeg
check "ffprobe" command -v ffprobe
if command -v yt-dlp >/dev/null; then
  say "  ok       yt-dlp $(yt-dlp --version 2>/dev/null || true), for YouTube"
else
  say "  -        yt-dlp, for YouTube, is not there: https://github.com/yt-dlp/yt-dlp#installation"
fi
[ "$fail" = 0 ] || die "something is still missing: see above."

say ""
if [ "$rust_how" = rustup ]; then
  say "rustup is new: open a new terminal, or run: . \"$cargo_home/env\""
  say "Then build and install edm with: make install"
else
  say "Build and install edm with: make install"
  case ":$path_before:" in
    *":$cargo_bin:"*) ;;
    *) say "It goes into $cargo_bin, which is not on the PATH of your shell: add it there to run edm." ;;
  esac
fi
