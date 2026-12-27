#!/usr/bin/env bash
# 急停全部活动运行的电脑操作（不中止模型运行本身，后续电脑工具调用会被拒绝）。
set -euo pipefail

URL="${BOT_LAUNCHER_URL:-http://127.0.0.1:9300}"
REASON="${1:-用户触发急停全部电脑操作}"
curl --noproxy '*' -fsS -m 5 -X POST \
  -H 'content-type: application/json' \
  -d "$(jq -nc --arg reason "$REASON" '{reason: $reason}')" \
  "$URL/api/computer/emergency-stop"
echo
