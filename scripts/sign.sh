#!/bin/sh
# Sign one bullseye program with Canticode's Developer ID under a fixed identifier.
#
#   scripts/sign.sh <identifier> <path>
#
# An ad hoc signature is a hash of the build, so macOS took every rebuild for a new program
# and asked again for each privacy grant. While a removable-volume prompt waited, access to
# /Volumes/Storage stalled. A Developer ID signature gives a designated requirement on
# identifier and team, which a rebuild keeps, so the grants survive a deploy.
#
# If the identity is missing or signing fails, the build stays as it is (ad hoc) and this says
# why. It never fails the deploy.
set -eu

SIGN_IDENTITY="${SIGN_IDENTITY:-Developer ID Application: Canticode Pty Ltd (N29CRQ669R)}"
SIGN_TEAM="N29CRQ669R"

if [ "$#" -ne 2 ]; then
  echo "usage: scripts/sign.sh <identifier> <path>" >&2
  exit 2
fi
identifier="$1"
target="$2"

sig="$(codesign --display --verbose=2 "$target" 2>&1 || true)"
if codesign --verify --strict "$target" >/dev/null 2>&1 &&
  printf '%s\n' "$sig" | grep -qx "Identifier=$identifier" &&
  printf '%s\n' "$sig" | grep -qx "TeamIdentifier=$SIGN_TEAM"; then
  exit 0
fi
if out="$(codesign --force --timestamp=none --sign "$SIGN_IDENTITY" \
  --identifier "$identifier" "$target" 2>&1)"; then
  echo "signed $target as $identifier (team $SIGN_TEAM)"
else
  echo "could not sign $target as $identifier; it stays ad hoc, and macOS may ask for its" \
    "privacy grants again after each rebuild: $out" >&2
fi
