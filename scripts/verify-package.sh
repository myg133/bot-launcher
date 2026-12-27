#!/usr/bin/env bash
set -euo pipefail

ALLOW_MISSING_SIDECAR=0
ROOT=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --allow-missing-sidecar) ALLOW_MISSING_SIDECAR=1; shift ;;
    --root) ROOT="${2:?--root requires path}"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
if [ -z "$ROOT" ]; then
  if [ -f "$SCRIPT_DIR/../bin/bot-launcherd" ]; then
    ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
  else
    ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
    ROOT="$(ls -1dt "$ROOT"/dist/BotLauncher-*-linux-* 2>/dev/null | while read -r candidate; do
      if [ -d "$candidate" ]; then
        printf '%s\n' "$candidate"
        break
      fi
    done)"
  fi
fi
[ -n "$ROOT" ] && [ -d "$ROOT" ] || { echo "package directory not found" >&2; exit 1; }

fail() { echo "[fail] $*" >&2; exit 1; }
ok() { echo "[ok] $*"; }

required=(
  bot-launcher
  VERSION
  BUILD-INFO.txt
  config/config.json
  config/sidecar.json
  bin/bot-launcherd
  bin/bot-launcher-ui
  SHA256SUMS
)
for file in "${required[@]}"; do
  [ -f "$ROOT/$file" ] || fail "missing $file"
done
if [ "$ALLOW_MISSING_SIDECAR" = "0" ]; then
  [ -f "$ROOT/bin/agent-sidecar" ] || fail "missing bin/agent-sidecar"
fi
if [ -f "$ROOT/bin/bot-launcher-visiond" ]; then
  ok "optional bot-launcher-visiond included"
fi
if [ -d "$ROOT/models" ] && [ -n "$(ls -A "$ROOT/models" 2>/dev/null)" ]; then
  ok "optional models directory populated"
fi

if [ ! -x "$ROOT/bot-launcher" ]; then
  fail "bot-launcher is not executable"
fi
(cd "$ROOT" && sha256sum -c SHA256SUMS >/dev/null) || fail "SHA256SUMS mismatch"
ok "SHA256SUMS verified"
version="$(cat "$ROOT/VERSION")"
"$ROOT/bot-launcher" --version | grep -q "$version" || fail "bot-launcher --version does not match VERSION"
ok "bot-launcher --version = $version"
if [ "$ALLOW_MISSING_SIDECAR" = "0" ]; then
  "$ROOT/bot-launcher" doctor --json >/dev/null || fail "bot-launcher doctor reported failures"
  ok "bot-launcher doctor passed"
fi
echo "PASS package: $ROOT"
