#!/bin/sh
# Install a signed bullseye binary at the pinned daemon path.
#
#   scripts/install-pinned.sh <source-binary> [destination]
#
# Default destination: ~/.local/libexec/pinned/bullseye/bin/bullseye
#
# Copy to a sibling temp file, sign that file, then rename it onto the
# live path. Never cp or codesign the live file: macOS treats an in-place
# rewrite as a new, invalid image and kills running and newly started
# processes with SIGKILL (Code Signature Invalid).
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo "usage: scripts/install-pinned.sh <source-binary> [destination]" >&2
  exit 2
fi

src=$1
dest=${2:-"$HOME/.local/libexec/pinned/bullseye/bin/bullseye"}
repo=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)

if [ ! -f "$src" ]; then
  echo "install-pinned: source is not a file: $src" >&2
  exit 1
fi

mkdir -p "$(dirname "$dest")"
stage=$(mktemp "${dest}.new.XXXXXXXX")
trap 'rm -f "$stage"' EXIT HUP INT TERM
cp "$src" "$stage"
chmod 755 "$stage"
"$repo/scripts/sign.sh" com.marcelocantos.bullseye "$stage"
mv -f "$stage" "$dest"
trap - EXIT HUP INT TERM
echo "installed $dest"
