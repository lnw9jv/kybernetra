#!/usr/bin/env bash
# Builds the official libghostty-vt 1.1.0 release tarball into a repo-local prefix.
# Needs network (tarball + Zig package deps) and Zig 0.17.x.
# A relative GHOSTTY_VT_PREFIX is taken from where the script runs, and by cargo
# from experiments/terminal: run it there, or give an absolute path.
set -euo pipefail

VERSION=1.1.0
SHA256=e6bc7f1299b57c74c61fbf8d8a05cc102974d0a848731dae568bb7a362eee570
ROOT=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
WORK="$ROOT/target/libghostty-vt"
PREFIX=${GHOSTTY_VT_PREFIX:-"$WORK/$VERSION"}
# Zig would resolve a relative prefix from the source folder we change into.
case "$PREFIX" in
  /*) ;;
  *) PREFIX="$PWD/$PREFIX" ;;
esac
TARBALL="$WORK/src/libghostty-vt-$VERSION.tar.gz"

case "$(zig version)" in
  0.17.*) ;;
  *) echo "libghostty-vt $VERSION needs Zig 0.17.x, found $(zig version)" >&2; exit 1 ;;
esac

mkdir -p "$WORK/src"
# A download takes the cached name only once its hash matches, and a cached
# file that does not match is fetched again.
if ! echo "$SHA256  $TARBALL" | shasum -a 256 -c - >/dev/null 2>&1; then
  curl --fail --location --output "$TARBALL.part" \
    "https://release.files.ghostty.org/libghostty-vt/$VERSION/libghostty-vt-$VERSION.tar.gz"
  echo "$SHA256  $TARBALL.part" | shasum -a 256 -c -
  mv "$TARBALL.part" "$TARBALL"
fi

tar -xzf "$TARBALL" -C "$WORK/src"
cd "$WORK/src/libghostty-vt-$VERSION"
zig build -Doptimize=ReleaseFast --prefix "$PREFIX"
echo "Installed libghostty-vt $VERSION to $PREFIX"
