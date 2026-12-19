#!/bin/sh
# Install a signed bullseye binary at the pinned daemon path.
#
#   scripts/install-pinned.sh <source-binary> [destination]
#
# Default destination: ~/.local/libexec/pinned/bullseye/bin/bullseye
#
# scripts/atomic-install.sh signs a temp file and renames it onto the live
# path only if that signature verifies. A failed build, copy, or codesign
# leaves the live file as it was.
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo "usage: scripts/install-pinned.sh <source-binary> [destination]" >&2
  exit 2
fi

src=$1
dest=${2:-"$HOME/.local/libexec/pinned/bullseye/bin/bullseye"}
repo=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)

exec "$repo/scripts/atomic-install.sh" "$src" "$dest" --sign "$repo/scripts/sign-strict.sh"
