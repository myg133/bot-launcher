#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [ -n "${PIBOT_LAUNCHER:-}" ]; then
  BIN="$PIBOT_LAUNCHER"
elif [ -x "$ROOT/ui/target/release/pibot-launcher" ]; then
  BIN="$ROOT/ui/target/release/pibot-launcher"
else
  BIN="$ROOT/bin/pibot-launcher"
fi
if [ ! -x "$BIN" ]; then
  echo "pibot-launcher 未构建: $BIN" >&2
  exit 1
fi
exec "$BIN" --toggle "$@"
