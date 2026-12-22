#!/bin/bash
# One test for scripts/atomic-install.sh. The script is vendored unchanged
# into every repo that publishes a binary; run this once.
set -euo pipefail

script=$(CDPATH='' cd "$(dirname "$0")" && pwd)/atomic-install.sh
work=$(mktemp -d "${TMPDIR:-/tmp}/atomic-install-test.XXXXXX")
pid=
cleanup() {
  status=$?
  if [ -n "${pid:-}" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -rf "$work"
  trap - EXIT
  exit "$status"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

fail() {
  echo "atomic-install-test: $*" >&2
  exit 1
}

# Expect a non-zero status, an unchanged dest, and no staging file left behind.
expect_fail() {
  name=$1
  shift
  before=$(shasum -a 256 "$dest" | awk '{print $1}')
  mode_before=$(stat -f '%OLp' "$dest")
  set +e
  "$@" >"$work/out" 2>"$work/err"
  rc=$?
  set -e
  if [ "$rc" -eq 0 ]; then
    fail "$name: exited 0"
  fi
  after=$(shasum -a 256 "$dest" | awk '{print $1}')
  mode_after=$(stat -f '%OLp' "$dest")
  if [ "$before" != "$after" ] || [ "$mode_before" != "$mode_after" ]; then
    fail "$name: dest changed"
  fi
  left=$(find "$dest_dir" \( -name '.*.new.*' -o -name '.*.build.*' \) -print)
  if [ -n "$left" ]; then
    fail "$name: temp left behind: $left"
  fi
  echo "ok $name (exit $rc)"
}

dest_dir=$work/live
mkdir -p "$dest_dir"
dest=$dest_dir/tool
printf 'original\n' >"$dest"
chmod 0755 "$dest"

cat >"$work/t.c" <<'EOF'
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
int main(void) {
    printf("v2\n");
    return 0;
}
EOF
clang -o "$work/v1" "$work/t.c"
clang -o "$work/v2" "$work/v2.c"

# Build failure is the caller's &&, not a step inside the script. A partial
# compiler output must not be published, and the caller's temp goes away.
expect_fail "build fails" bash -c '
set -euo pipefail
tmp=$(mktemp "'"$dest_dir"'/.tool.build.XXXXXX")
trap "rm -f \"\$tmp\"" EXIT
printf partial >"$tmp"
false && "'"$script"'" "$tmp" "'"$dest"'"
'

mock=$(mktemp -d "$work/mock.XXXXXX")
cat >"$mock/cp" <<'EOF'
#!/bin/bash
echo "cp refused" >&2
exit 1
EOF
chmod 0755 "$mock/cp"
expect_fail "copy fails" env PATH="$mock:$PATH" "$script" "$work/v1" "$dest"

cat >"$work/fail-sign" <<'EOF'
#!/bin/bash
echo "sign refused" >&2
exit 1
EOF
chmod 0755 "$work/fail-sign"
expect_fail "sign fails" "$script" "$work/v1" "$dest" --sign "$work/fail-sign"

# The signer exits 0 but damages the image, so codesign -v must reject it.
cat >"$work/bad-sign" <<'EOF'
#!/bin/bash
printf 'xxxx' | dd of="$1" bs=1 count=4 conv=notrunc status=none
exit 0
EOF
chmod 0755 "$work/bad-sign"
expect_fail "verify fails" "$script" "$work/v1" "$dest" --sign "$work/bad-sign"

# A separate mock dir: with the cp mock on PATH too, the script stops before mv.
mock_mv=$(mktemp -d "$work/mock-mv.XXXXXX")
cat >"$mock_mv/mv" <<'EOF'
#!/bin/bash
echo "mv refused" >&2
exit 1
EOF
chmod 0755 "$mock_mv/mv"
expect_fail "rename fails" env PATH="$mock_mv:$PATH" "$script" "$work/v1" "$dest" --sign -
if ! grep -q 'mv refused' "$work/err"; then
  fail "rename fails: mv was never reached: $(cat "$work/err")"
fi

# A directory destination must be refused. mv would put the new file inside it.
dir_dest=$work/dir-dest
mkdir -p "$dir_dest"
printf 'keep\n' >"$dir_dest/keep"
before=$(shasum -a 256 "$dir_dest/keep" | awk '{print $1}')
set +e
"$script" "$work/v1" "$dir_dest" >"$work/out" 2>"$work/err"
rc=$?
set -e
if [ "$rc" -eq 0 ]; then
  fail "dest is directory: exited 0"
fi
if [ ! -d "$dir_dest" ]; then
  fail "dest is directory: directory was replaced"
fi
after=$(shasum -a 256 "$dir_dest/keep" | awk '{print $1}')
if [ "$before" != "$after" ]; then
  fail "dest is directory: contents changed"
fi
extra=$(find "$dir_dest" -mindepth 1 ! -name keep -print)
if [ -n "$extra" ]; then
  fail "dest is directory: published inside it: $extra"
fi
left=$(find "$work" \( -name '.*.new.*' -o -name '.*.build.*' \) -print)
if [ -n "$left" ]; then
  fail "dest is directory: temp left behind: $left"
fi
if ! grep -q directory "$work/err"; then
  fail "dest is directory: error does not say directory: $(cat "$work/err")"
fi
echo "ok dest is directory (exit $rc)"

# Success: mode 0755, a valid signature, and a process already running from
# dest survives the rename.
"$script" "$work/v1" "$dest" --sign -
mode=$(stat -f '%OLp' "$dest")
if [ "$mode" != "755" ]; then
  fail "success mode is $mode, want 755"
fi
codesign -v -- "$dest"
"$dest" >"$work/run.out" 2>&1 &
pid=$!
ready=
i=0
while [ "$i" -lt 50 ]; do
  if grep -q ready "$work/run.out" 2>/dev/null; then
    ready=1
    break
  fi
  i=$((i + 1))
  sleep 0.05
done
if [ -z "$ready" ] || ! kill -0 "$pid" 2>/dev/null; then
  fail "probe did not start"
fi
"$script" "$work/v2" "$dest" --sign -
if ! kill -0 "$pid" 2>/dev/null; then
  fail "running process died after install"
fi
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
pid=
out=$("$dest")
if [ "$out" != "v2" ]; then
  fail "new process printed '$out', want v2"
fi
mode=$(stat -f '%OLp' "$dest")
if [ "$mode" != "755" ]; then
  fail "installed mode is $mode, want 755"
fi
left=$(find "$dest_dir" \( -name '.*.new.*' -o -name '.*.build.*' \) -print)
if [ -n "$left" ]; then
  fail "temp left after success: $left"
fi
echo "ok success mode 0755"
echo "ok running process survives"
echo "atomic-install-test: ok"
