#!/bin/sh
# Install the bullseye LaunchAgent: render launchd/com.marcelocantos.bullseye.plist into
# ~/Library/LaunchAgents and (re)load it in the user's GUI domain. launchd
# runs the program directly, so macOS privacy prompts (TCC) name it rather
# than a supervisor. If an old supervisord program of the same name exists,
# this stops it and removes its config first. Exactly one parent may own
# the listener, so brew services and any stray listener are evicted too.
#
#   LAUNCHD_SKIP_LOAD=1  render only; do not touch launchd or supervisord
#   BULLSEYE_ADDR, BULLSEYE_T3_PLUGIN  persisted into the plist as explicit
#                        overrides; without them the daemon reads config.yaml
set -eu

NAME=bullseye
LABEL=com.marcelocantos.bullseye
REPO="$(CDPATH='' cd "$(dirname "$0")/.." && pwd)"
: "${HOME:?HOME is not set}"
AGENTS="$HOME/Library/LaunchAgents"
DEST="$AGENTS/$LABEL.plist"
DOMAIN="gui/$(id -u)"

# Retain the old installer-only port override, but never invent an env
# default that would mask the listener configured in config.yaml.
if [ -n "${BULLSEYE_PORT:-}" ] && [ -z "${BULLSEYE_ADDR:-}" ]; then
  export BULLSEYE_ADDR="127.0.0.1:$BULLSEYE_PORT"
fi

chmod +x "$REPO/launchd/run-bullseye.sh" "$REPO/launchd/install.sh"

# Resolve through the same binary that will run the daemon, before touching
# a listener. Parsing or validation failure must never stop the wrong service.
ADDR="$("$REPO/launchd/run-bullseye.sh" --print-addr)"
PORT="${ADDR##*:}"

# Only explicit installer overrides are persisted. In their absence the
# daemon reads the config file itself on every startup (🎯T117).
addr_override=""
if [ -n "${BULLSEYE_ADDR:-}" ]; then
  addr_override="$ADDR"
fi
t3_override=""
if [ "${BULLSEYE_T3_PLUGIN+x}" = x ]; then
  case "$(printf '%s' "$BULLSEYE_T3_PLUGIN" | tr -d '[:space:]')" in
    1|[Tt][Rr][Uu][Ee]|[Yy][Ee][Ss]|[Oo][Nn]) t3_override=1 ;;
    *) t3_override=0 ;;
  esac
fi

mkdir -p "$AGENTS" "$HOME/.local/var/log"
tmp="$(mktemp "$AGENTS/.$LABEL.XXXXXX")"
trap 'rm -f "$tmp"' EXIT HUP INT TERM
sed -e "s|@REPO@|$REPO|g" -e "s|@HOME@|$HOME|g" -e "s|@USER@|$(id -un)|g" \
  "$REPO/launchd/$LABEL.plist" |
  awk -v addr="$addr_override" -v t3="$t3_override" '
    /<!-- @EXTRA_ENV@ -->/ {
      if (addr != "") printf "\t\t<key>BULLSEYE_ADDR</key>\n\t\t<string>%s</string>\n", addr
      if (t3 != "") printf "\t\t<key>BULLSEYE_T3_PLUGIN</key>\n\t\t<string>%s</string>\n", t3
      next
    }
    { print }
  ' > "$tmp"
plutil -lint "$tmp" >/dev/null
chmod 644 "$tmp"
mv "$tmp" "$DEST"
echo "rendered $DEST"

if [ "${LAUNCHD_SKIP_LOAD:-}" = 1 ]; then
  exit 0
fi

old=/opt/homebrew/etc/supervisor.d/$NAME.ini
if [ -f "$old" ]; then
  if command -v supervisorctl >/dev/null 2>&1; then
    supervisorctl stop "$NAME" || true
  fi
  rm -f "$old"
  if command -v supervisorctl >/dev/null 2>&1; then
    supervisorctl update >/dev/null || true
  fi
  echo "removed supervisord program $NAME"
fi

# The Homebrew service would compete for the listener.
if command -v brew >/dev/null 2>&1; then
  brew services stop bullseye >/dev/null 2>&1 || true
fi
for brew_label in sh.brew.bullseye homebrew.mxcl.bullseye; do
  launchctl bootout "$DOMAIN/$brew_label" 2>/dev/null || true
done

launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true

# Anything still holding the port has no KeepAlive parent left to revive it.
if command -v lsof >/dev/null 2>&1; then
  holder="$(lsof -nP -iTCP:"$PORT" -sTCP:LISTEN -t 2>/dev/null || true)"
  holder="$(printf '%s\n' "$holder" | head -n 1)"
  if [ -n "$holder" ]; then
    echo "bullseye: stopping pid $holder still holding :$PORT"
    kill "$holder" 2>/dev/null || true
    i=0
    while [ "$i" -lt 20 ] && kill -0 "$holder" 2>/dev/null; do
      sleep 1
      i=$((i + 1))
    done
    kill -9 "$holder" 2>/dev/null || true
  fi
fi

# bootstrap can briefly fail while the old instance is still being torn down.
n=0
until launchctl bootstrap "$DOMAIN" "$DEST" 2>/dev/null; do
  n=$((n + 1))
  if [ "$n" -ge 10 ]; then
    launchctl bootstrap "$DOMAIN" "$DEST"
  fi
  sleep 1
done
launchctl print "$DOMAIN/$LABEL" | grep -E '^	(state|pid) = '

# Wait for the listener, then check the daemon can read external-volume
# ledgers: a pending macOS permission prompt blocks them until answered.
n=0
until lsof -nP -iTCP:"$PORT" -sTCP:LISTEN >/dev/null 2>&1; do
  n=$((n + 1))
  [ "$n" -ge 30 ] && break
  sleep 1
done
"$REPO/scripts/daemon-health.sh" "$ADDR" || echo "install: daemon health probe failed (see above)" >&2
