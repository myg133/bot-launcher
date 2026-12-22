#!/usr/bin/env bash
# 控制 Pi Launcher：默认热键切换快捷对话气泡；桌宠单击/双击/右键走同一控制入口。
# 运行中的 launcher 通过本地 Unix socket 切换 quick/full 模式；未运行时按目标模式启动。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PIBOT_LAUNCHER:-$ROOT/ui/target/release/pibot-launcher}"
ACTION="${1:-toggle-quick}"
shift || true
SESSION=""
while [ $# -gt 0 ]; do
  case "$1" in
    --session)
      SESSION="${2:-}"
      shift 2 || true
      ;;
    *)
      shift
      ;;
  esac
done

if [ ! -x "$BIN" ]; then
  echo "pibot-launcher 未构建: $BIN" >&2
  exit 1
fi

ctl() {
  if [ -n "$SESSION" ]; then
    "$BIN" --ctl "$ACTION" --session "$SESSION" >/dev/null 2>&1
  else
    "$BIN" --ctl "$ACTION" >/dev/null 2>&1
  fi
}

if ctl; then
  exit 0
fi

if pgrep -x pibot-launcher >/dev/null 2>&1; then
  for _ in $(seq 1 40); do
    sleep 0.05
    if ctl; then
      exit 0
    fi
  done
  echo "pibot-launcher 正在运行但控制 socket 不可用（PIBOT_LAUNCHER_SOCKET）；请重启 launcher" >&2
  exit 1
fi

if [ "$ACTION" = "hide" ]; then
  exit 0
fi

if [ -z "${XMODIFIERS:-}" ] && command -v xprop >/dev/null 2>&1; then
  im_server="$(xprop -root XIM_SERVERS 2>/dev/null | sed -n 's/.*@server=\([^",[:space:]]*\).*/\1/p' | head -n 1 || true)"
  if [ -n "$im_server" ]; then
    export XMODIFIERS="@im=${im_server}"
  fi
fi

INIT_ARGS=()
case "$ACTION" in
  toggle-quick|show-quick)
    INIT_ARGS=(--quick)
    ;;
  new-quick)
    INIT_ARGS=(--quick --new-session)
    ;;
  show-full)
    INIT_ARGS=(--full)
    ;;
  show-settings)
    INIT_ARGS=(--settings)
    ;;
  *)
    INIT_ARGS=(--full)
    ;;
esac
if [ -n "$SESSION" ] && [ "$ACTION" != "new-quick" ]; then
  INIT_ARGS+=(--session "$SESSION")
fi

mkdir -p "$ROOT/.cache"
nohup "$BIN" "${INIT_ARGS[@]}" >>"$ROOT/.cache/launcher.log" 2>&1 &
