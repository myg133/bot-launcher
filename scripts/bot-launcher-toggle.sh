#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [ -n "${BOT_LAUNCHER_UI_BIN:-}" ]; then
  BIN="$BOT_LAUNCHER_UI_BIN"
elif [ -x "$ROOT/ui/target/release/bot-launcher-ui" ]; then
  BIN="$ROOT/ui/target/release/bot-launcher-ui"
else
  BIN="$ROOT/bin/bot-launcher-ui"
fi
if [ ! -x "$BIN" ]; then
  echo "bot-launcher-ui 未构建: $BIN" >&2
  exit 1
fi
exec "$BIN" --toggle "$@"
