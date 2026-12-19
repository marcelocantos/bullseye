#!/bin/bash
# atomic-install SRC DEST [--sign IDENTITY-OR-SCRIPT]
#
# Publish SRC onto DEST only after every check has succeeded. The old DEST
# stays in place until the final rename. A failure removes the temp file
# and leaves DEST untouched.
#
# --sign takes a codesign identity (for example "-" or "Developer ID
# Application: …") or an executable script. A script is invoked as
# `script TEMP` and must exit non-zero when signing fails. The identity
# path runs `codesign --force --sign IDENTITY --timestamp=none TEMP`.
# Either way, `codesign -v` must accept the temp file before it is renamed.
set -euo pipefail

usage() {
  echo "usage: atomic-install <src> <dest> [--sign <identity-or-script>]" >&2
  exit 2
}

if [ "$#" -lt 2 ] || [ "$#" -gt 4 ]; then
  usage
fi

src=$1
dest=$2
shift 2
sign=
if [ "$#" -gt 0 ]; then
  if [ "$1" != "--sign" ] || [ "$#" -ne 2 ] || [ -z "$2" ]; then
    usage
  fi
  sign=$2
fi

if [ ! -f "$src" ]; then
  echo "atomic-install: source is not a file: $src" >&2
  exit 1
fi

# mv moves the new file inside a directory destination and leaves that
# directory in place. Refuse, before any temp file exists.
if [ -d "$dest" ]; then
  echo "atomic-install: destination is a directory: $dest" >&2
  exit 1
fi

# Same directory as DEST so the final rename does not cross volumes.
dest_dir=$(dirname -- "$dest")
mkdir -p -- "$dest_dir"

tmp=
cleanup() {
  status=$?
  if [ -n "$tmp" ] && [ -e "$tmp" ]; then
    rm -f -- "$tmp"
  fi
  trap - EXIT
  exit "$status"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

base=$(basename -- "$dest")
tmp=$(mktemp "$dest_dir/.$base.new.XXXXXXXX")

cp -f -- "$src" "$tmp"

if [ ! -s "$tmp" ]; then
  echo "atomic-install: empty file: $src" >&2
  exit 1
fi

# cp onto the mktemp file keeps mode 0600, so a script's execute bit is on
# the source. A Mach-O is recognised by magic and does not need that bit yet.
is_macho() {
  magic=$(od -An -t x1 -N 4 -- "$1" | tr -d ' \n')
  case $magic in
    cffaedfe|cefaedfe|feedfacf|feedface|cafebabe|bebafeca) return 0 ;;
  esac
  return 1
}
if ! is_macho "$tmp" && [ ! -x "$src" ] && [ ! -x "$tmp" ]; then
  echo "atomic-install: not a Mach-O or executable: $src" >&2
  exit 1
fi

if [ -n "$sign" ]; then
  if [ -f "$sign" ]; then
    if [ ! -x "$sign" ]; then
      echo "atomic-install: sign script is not executable: $sign" >&2
      exit 1
    fi
    "$sign" "$tmp"
  else
    codesign --force --sign "$sign" --timestamp=none -- "$tmp"
  fi
fi

# codesign leaves the mktemp mode (0600). Publish an executable.
chmod 0755 "$tmp"

if [ -n "$sign" ]; then
  codesign -v -- "$tmp"
fi

mv -f -- "$tmp" "$dest"
