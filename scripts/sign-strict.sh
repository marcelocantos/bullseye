#!/bin/sh
# Sign one file and fail if codesign does. install-pinned uses this so a
# missing identity cannot publish. scripts/sign.sh stays lenient for
# `make build`, which is not the live path.
set -eu

identifier=${SIGN_IDENTIFIER:-com.marcelocantos.bullseye}
identity=${SIGN_IDENTITY:-Developer ID Application: Canticode Pty Ltd (N29CRQ669R)}

if [ "$#" -ne 1 ]; then
  echo "usage: scripts/sign-strict.sh <path>" >&2
  exit 2
fi

exec codesign --force --timestamp=none --sign "$identity" --identifier "$identifier" "$1"
