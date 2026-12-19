#!/bin/sh
# install-pinned.sh is atomic-install plus the strict signer. A good
# signature publishes by rename; a bad one leaves the live file alone.
set -eu

repo=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/bullseye-install-pinned.XXXXXX")
pid=
cleanup() {
  if [ -n "${pid:-}" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT HUP INT TERM

cat >"$work/v1.c" <<'EOF'
#include <stdio.h>
#include <unistd.h>
int main(void) {
    printf("ready\n");
    fflush(stdout);
    for (;;) pause();
}
EOF
cat >"$work/v2.c" <<'EOF'
#include <stdio.h>
int main(void) { printf("v2\n"); return 0; }
EOF
clang -o "$work/v1" "$work/v1.c"
clang -o "$work/v2" "$work/v2.c"
cp "$work/v1" "$work/live"
chmod 755 "$work/live"

SIGN_IDENTITY=- "$repo/scripts/install-pinned.sh" "$work/v1" "$work/live"
"$work/live" >"$work/run.out" 2>&1 &
pid=$!
i=0
while [ "$i" -lt 50 ]; do
  if grep -q ready "$work/run.out" 2>/dev/null; then
    break
  fi
  i=$((i + 1))
  sleep 0.05
done
if ! kill -0 "$pid" 2>/dev/null; then
  echo "install-pinned-test: probe process failed to start" >&2
  exit 1
fi

SIGN_IDENTITY=- "$repo/scripts/install-pinned.sh" "$work/v2" "$work/live"
if ! kill -0 "$pid" 2>/dev/null; then
  echo "install-pinned-test: running process died after atomic install" >&2
  exit 1
fi
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
pid=

out=$("$work/live")
if [ "$out" != "v2" ]; then
  echo "install-pinned-test: new process printed '$out', want v2" >&2
  exit 1
fi
mode=$(stat -f '%OLp' "$work/live")
if [ "$mode" != "755" ]; then
  echo "install-pinned-test: mode is $mode, want 755" >&2
  exit 1
fi

before=$(shasum -a 256 "$work/live" | awk '{print $1}')
if SIGN_IDENTITY='not-a-real-identity' "$repo/scripts/install-pinned.sh" "$work/v1" "$work/live"; then
  echo "install-pinned-test: bad identity published" >&2
  exit 1
fi
after=$(shasum -a 256 "$work/live" | awk '{print $1}')
if [ "$before" != "$after" ]; then
  echo "install-pinned-test: failed sign changed the live file" >&2
  exit 1
fi
echo "install-pinned-test: ok"
