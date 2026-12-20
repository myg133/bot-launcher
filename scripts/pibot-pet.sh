#!/usr/bin/env bash
# 启动/确保 Pi 桌宠进程在运行。默认使用仓库构建的 ui/target/release/pibot-pet。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PIBOT_PET:-$ROOT/ui/target/release/pibot-pet}"

if pgrep -x pibot-pet >/dev/null 2>&1; then
  exit 0
fi
if [ ! -x "$BIN" ]; then
  echo "pibot-pet 未构建: $BIN" >&2
  exit 1
fi

mkdir -p "$ROOT/.cache"
nohup "$BIN" >>"$ROOT/.cache/pet.log" 2>&1 &
