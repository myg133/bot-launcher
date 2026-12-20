#!/usr/bin/env bash
# 热键切换 Pi Launcher：未运行时启动；运行中则在显示/隐藏之间切换。
# i3 可用时使用 scratchpad；其他 X11 窗口管理器使用最小化/恢复。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PIBOT_LAUNCHER:-$ROOT/ui/target/release/pibot-launcher}"
CLASS="pibot-launcher"

launch() {
  if [ ! -x "$BIN" ]; then
    echo "pibot-launcher 未构建: $BIN" >&2
    exit 1
  fi
  if [ -z "${XMODIFIERS:-}" ] && command -v xprop >/dev/null 2>&1; then
    local im_server
    im_server="$(xprop -root XIM_SERVERS 2>/dev/null | sed -n 's/.*@server=\([^",[:space:]]*\).*/\1/p' | head -n 1 || true)"
    if [ -n "$im_server" ]; then
      export XMODIFIERS="@im=${im_server}"
    fi
  fi
  mkdir -p "$ROOT/.cache"
  nohup "$BIN" >>"$ROOT/.cache/launcher.log" 2>&1 &
}

if ! pgrep -x pibot-launcher >/dev/null 2>&1; then
  launch
fi

if [ "$(uname -s)" = "Darwin" ]; then
  sleep 0.6
  pid="$(pgrep -x pibot-launcher | head -1 || true)"
  if [ -z "$pid" ]; then
    echo "未找到 pibot-launcher 进程（日志: $ROOT/.cache/launcher.log）" >&2
    exit 1
  fi
  visible="$(osascript -e "tell application \"System Events\" to get visible of (first process whose unix id is ${pid})" 2>/dev/null || echo false)"
  if [ "$visible" = "true" ]; then
    osascript -e "tell application \"System Events\" to set visible of (first process whose unix id is ${pid}) to false" >/dev/null 2>&1 || true
  else
    osascript -e "tell application \"System Events\" to set visible of (first process whose unix id is ${pid}) to true" >/dev/null 2>&1 || true
    osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is ${pid}) to true" >/dev/null 2>&1 || true
  fi
  exit 0
fi

wid=""
for _ in $(seq 1 100); do
  wid="$(xdotool search --class "^${CLASS}$" 2>/dev/null | head -1 || true)"
  [ -n "$wid" ] && break
  sleep 0.05
done
if [ -z "$wid" ]; then
  echo "未找到 ${CLASS} 窗口（日志: $ROOT/.cache/launcher.log）" >&2
  exit 1
fi

visible=0
if xdotool search --onlyvisible --class "^${CLASS}$" 2>/dev/null | grep -q .; then
  visible=1
fi

if i3-msg -q -t get_version >/dev/null 2>&1; then
  if [ "$visible" = 1 ]; then
    i3-msg -q "[class=\"${CLASS}\"] move scratchpad"
  else
    i3-msg -q "[class=\"${CLASS}\"] scratchpad show"
  fi
else
  if [ "$visible" = 1 ]; then
    xdotool windowminimize "$wid" 2>/dev/null || xdotool windowunmap "$wid"
  else
    xdotool windowmap "$wid" 2>/dev/null || true
    xdotool windowactivate "$wid" 2>/dev/null || true
  fi
fi
