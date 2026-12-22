#!/usr/bin/env bash
# Copyright 2026 Marcelo Cantos
# SPDX-License-Identifier: Apache-2.0
#
# After a daemon (re)start: can the daemon itself read ledgers on external
# volumes? A pending macOS removable-volume permission prompt blocks open()
# on the volume until someone answers it, so a daemon that looks healthy on
# its port can hang on the first ledger under /Volumes. This asks the daemon,
# over MCP, to read one known ledger per external volume, with a timeout.
#
# Exit 0: every probed volume answered (or none is in use).
# Exit 1: a volume did not answer — "blocked, likely a macOS permission
#         prompt on screen" — or the daemon is not serving.
#
# usage: scripts/daemon-health.sh [HOST:PORT]
set -u

ADDR="${1:-${BULLSEYE_ADDR:-127.0.0.1:18743}}"
URL="http://${ADDR}/mcp"
TIMEOUT_SECS=20
STATE="${BULLSEYE_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/bullseye}/attention"

# Checkouts the daemon already works with, from its own attention state.
# Read with grep only: never stat or list the volume from here, since a
# blocked volume would hang this script too.
candidates() {
	grep -h -o -E '^ *(cwd|checkout): /Volumes/.+' \
		"$STATE/routes.yaml" "$STATE/github-links.yaml" 2>/dev/null |
		sed -E 's/^ *(cwd|checkout): //' | sort -u
}

mcp() { # $1 = JSON-RPC body, $2 = session id (optional)
	local headers=(-H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream'
		-H 'MCP-Protocol-Version: 2025-06-18')
	[ -n "${2:-}" ] && headers+=(-H "Mcp-Session-Id: $2")
	curl -fsS --max-time "$TIMEOUT_SECS" -D "$hdrs" "${headers[@]}" -d "$1" "$URL"
}

hdrs="$(mktemp)"
trap 'rm -f "$hdrs"' EXIT

if ! mcp '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"daemon-health","version":"1"}}}' >/dev/null; then
	echo "daemon-health: bullseye is not serving MCP on ${ADDR}" >&2
	exit 1
fi
sid="$(awk -F': ' 'tolower($1)=="mcp-session-id"{print $2}' "$hdrs" | tr -d '\r')"
mcp '{"jsonrpc":"2.0","method":"notifications/initialized"}' "$sid" >/dev/null || true

status=0
seen=" "
while IFS= read -r dir; do
	volume="$(echo "$dir" | cut -d/ -f1-3)"
	case "$seen" in *" $volume "*) continue ;; esac
	seen="$seen$volume "
	# Escape backslash and quote so a path cannot break out of the JSON string.
	json_dir="$(printf '%s' "$dir" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g')"
	body="$(printf '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"bullseye_query","arguments":{"cwd":"%s","view":"summary"}}}' "$json_dir")"
	started=$SECONDS
	if mcp "$body" "$sid" >/dev/null; then
		echo "daemon-health: ${volume} answered in $((SECONDS - started))s (${dir})" >&2
	else
		echo "daemon-health: ${volume} BLOCKED — no answer within ${TIMEOUT_SECS}s reading ${dir}." >&2
		echo "daemon-health: likely a macOS permission prompt on screen (removable volume access for the bullseye daemon); answer it, then rerun." >&2
		status=1
	fi
done < <(candidates)

[ "$seen" = " " ] && echo "daemon-health: no external-volume ledgers in use; nothing to probe" >&2
exit $status
