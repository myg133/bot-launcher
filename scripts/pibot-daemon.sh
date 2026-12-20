#!/usr/bin/env bash
# 启动/确保本地 platformd 在运行。默认使用仓库根目录的 config.json。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CONFIG="${PIBOT_CONFIG:-$ROOT/config.json}"
BIN="${PIBOT_PLATFORMD:-$ROOT/target/release/pibot-platformd}"
URL="${PIBOT_URL:-}"

if [ ! -x "$BIN" ]; then
  echo "pibot-platformd 未构建: $BIN" >&2
  exit 1
fi
if [ ! -f "$CONFIG" ]; then
  echo "缺少配置文件: $CONFIG（可从 config.example.json 复制）" >&2
  exit 1
fi
if [ -z "$URL" ]; then
  listen=""
  if command -v jq >/dev/null 2>&1; then
    listen="$(jq -r '.listen // empty' "$CONFIG" 2>/dev/null || true)"
  fi
  listen="${listen:-127.0.0.1:9300}"
  listen="${listen/0.0.0.0/127.0.0.1}"
  URL="http://$listen"
fi

if curl --noproxy '*' -fsS -m 1 "$URL/healthz" >/dev/null 2>&1; then
  exit 0
fi

mkdir -p "$ROOT/.cache"
nohup "$BIN" "$CONFIG" >>"$ROOT/.cache/platformd.log" 2>&1 &
pid=$!
for _ in $(seq 1 60); do
  if curl --noproxy '*' -fsS -m 1 "$URL/healthz" >/dev/null 2>&1; then
    echo "$pid" >"$ROOT/.cache/platformd.pid"
    exit 0
  fi
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "pibot-platformd 启动失败，日志: $ROOT/.cache/platformd.log" >&2
    tail -n 20 "$ROOT/.cache/platformd.log" >&2 || true
    exit 1
  fi
  sleep 0.1
done

echo "pibot-platformd 未在超时内就绪（$URL）" >&2
exit 1
