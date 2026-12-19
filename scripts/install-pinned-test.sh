#!/bin/sh
# Prove install-pinned.sh replaces a live path without killing a process
# that is already running from it, and that a newly started process runs.
set -eu

repo=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/bullseye-install-pinned.XXXXXX")
trap 'rm -rf "$work"' EXIT HUP INT TERM

cat > "$work/main.go" << 'EOF'
package main

import (
	"fmt"
	"os"
	"time"
)

func main() {
	fmt.Println("ready", os.Getpid())
	time.Sleep(20 * time.Second)
}
EOF
( cd "$work" && go mod init pinnedprobe >/dev/null && go build -o "$work/v1" . )
cp "$work/v1" "$work/live"
chmod 755 "$work/live"
codesign -s - -f --identifier com.marcelocantos.bullseye "$work/live" >/dev/null

"$work/live" > "$work/run.out" 2>&1 &
pid=$!
sleep 0.3
if ! kill -0 "$pid" 2>/dev/null; then
  echo "install-pinned-test: probe process failed to start" >&2
  exit 1
fi

# A second build, installed by rename.
cat > "$work/main.go" << 'EOF'
package main

import "fmt"

func main() { fmt.Println("v2") }
EOF
( cd "$work" && go build -o "$work/v2" . )
# Skip Developer ID in the test: sign.sh keeps an already-valid signature
# only when identifier and team match, so pre-sign the staging source ad hoc
# and point sign.sh at a missing identity. The install still copies, then
# renames; a failed codesign leaves the staged file runnable.
SIGN_IDENTITY='atomic-install-test-missing-identity' \
  "$repo/scripts/install-pinned.sh" "$work/v2" "$work/live"

if ! kill -0 "$pid" 2>/dev/null; then
  echo "install-pinned-test: running process died after atomic install" >&2
  exit 1
fi
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true

out=$("$work/live")
if [ "$out" != "v2" ]; then
  echo "install-pinned-test: new process printed '$out', want v2" >&2
  exit 1
fi
echo "install-pinned-test: ok"
