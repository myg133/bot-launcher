#!/usr/bin/env bash
# Compatibility + isolation wrapper for real pi + agent-sidecar MCP bridge.
#
# pi-mcp-adapter runs MCP bridge tools inside pi, but pi's JSONL output still
# contains the assistant toolCall blocks. agent-sidecar's PiParser treats every
# message_end toolCall as a platform tool call and forwards it again (e.g.
# platform_get_time / mcp), which fails TOOL_NOT_DECLARED. We keep pi's JSONL
# session/usage/text events for the sidecar parser and strip only toolCall
# blocks from message_end; the MCP bridge itself delivers tool_call and
# complete_step to agent-sidecar.
#
# Isolation: the platform is the only tool authority. User/global pi extensions
# (pi-subagents, rpiv-*, custom ~/.pi extensions), project-local extensions,
# skills/prompt templates/context files, and other MCP servers must not add
# tools or prompt content outside platformd's permission policy. Each run gets
# a throwaway --agent-dir with symlinks only to the user's existing auth.json /
# models.json (no secret copies), a sanitized settings.json, a sanitized
# mcp.json containing only the platform bridge with disableProxyTool=true, and
# PI_MCP_CONFIG_MODE=exclusive. Only pi-mcp-adapter is loaded via explicit -e.
set -o pipefail
umask 077

resolve_pi() {
  if [ -n "${BOT_LAUNCHER_PI_BIN:-}" ]; then
    if command -v "${BOT_LAUNCHER_PI_BIN}" >/dev/null 2>&1; then
      command -v "${BOT_LAUNCHER_PI_BIN}"
      return 0
    fi
    if [ -x "${BOT_LAUNCHER_PI_BIN}" ]; then
      printf '%s\n' "${BOT_LAUNCHER_PI_BIN}"
      return 0
    fi
  fi
  if command -v pi >/dev/null 2>&1; then
    command -v pi
    return 0
  fi
  for candidate in \
    "${HOME}/.bun/bin/pi" \
    "${HOME}/.local/bin/pi" \
    "${HOME}/.local/share/pnpm/pi" \
    "/usr/local/bin/pi" \
    "/usr/bin/pi"; do
    if [ -x "$candidate" ]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

PI_BIN="$(resolve_pi || true)"
if [ -z "$PI_BIN" ]; then
  echo "pi executable not found in PATH or common user bin directories" >&2
  exit 127
fi

if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
  exec "$PI_BIN" --version
fi

export MCP_DIRECT_TOOLS="${MCP_DIRECT_TOOLS:-platform}"
export PI_MCP_CONFIG_MODE="exclusive"

src_agent="${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}"
adapter="${BOT_LAUNCHER_PI_MCP_ADAPTER:-}"
if [ -z "$adapter" ]; then
  for candidate in \
    "$src_agent/npm/node_modules/pi-mcp-adapter/index.ts" \
    "$HOME/.pi/agent/npm/node_modules/pi-mcp-adapter/index.ts"; do
    if [ -f "$candidate" ]; then
      adapter="$candidate"
      break
    fi
  done
fi
if [ -z "$adapter" ] || [ ! -f "$adapter" ]; then
  echo "pi-mcp-adapter not found; set BOT_LAUNCHER_PI_MCP_ADAPTER to its index.ts" >&2
  exit 127
fi

args=("$@")
session_dir=""
session_id=""
mcp_config=""

# Rewrite --session-id to --session <file> when the sidecar session directory
# already contains that session. agent-sidecar runs each attempt in a fresh
# runs/<runId>/code cwd; pi's --session-id only looks in the current directory.
for ((i = 0; i < ${#args[@]}; i++)); do
  case "${args[i]}" in
    --session-dir)
      session_dir="${args[i + 1]:-}"
      ;;
    --session-id)
      session_id="${args[i + 1]:-}"
      ;;
  esac
done

if [ -n "$session_id" ] && [ -n "$session_dir" ] && [ -d "$session_dir" ]; then
  existing="$(find "$session_dir" -maxdepth 2 -type f -name "*_${session_id}.jsonl" -print -quit 2>/dev/null || true)"
  if [ -n "$existing" ]; then
    rewritten=()
    skip_next=0
    for ((i = 0; i < ${#args[@]}; i++)); do
      if [ "$skip_next" = 1 ]; then
        skip_next=0
        continue
      fi
      if [ "${args[i]}" = "--session-id" ]; then
        rewritten+=("--session" "$existing")
        skip_next=1
      else
        rewritten+=("${args[i]}")
      fi
    done
    args=("${rewritten[@]}")
  fi
fi

# Strip flags that would widen tool exposure or conflict with isolation.
filtered=()
skip_next=0
for arg in "${args[@]}"; do
  if [ "$skip_next" = 1 ]; then
    skip_next=0
    continue
  fi
  case "$arg" in
    --approve|-a|--no-approve|--no-extensions|-ne|--no-builtin-tools|-nbt|--no-skills|-ns|--no-prompt-templates|-np|--no-context-files|-nc|--no-mcp)
      continue
      ;;
    -e|--extension|--mcp-config|--agent-dir|--mcp-project-servers|--skill|--prompt-template|--tools)
      # Skip the flag and its value. --mcp-config is replaced below.
      if [ "$arg" = "--mcp-config" ]; then
        for ((j = 0; j < ${#args[@]}; j++)); do
          if [ "${args[j]}" = "--mcp-config" ]; then
            mcp_config="${args[j + 1]:-}"
            break
          fi
        done
      fi
      skip_next=1
      continue
      ;;
    --mcp-config=*)
      mcp_config="${arg#--mcp-config=}"
      continue
      ;;
    --agent-dir=*)
      continue
      ;;
    *)
      filtered+=("$arg")
      ;;
  esac
done
args=("${filtered[@]}")

dynamic_upstream=0
if [ -n "${BOT_LAUNCHER_BASE_URL:-}" ] || [ -n "${BOT_LAUNCHER_MODEL_TOKEN:-}" ]; then
  if [ -z "${BOT_LAUNCHER_BASE_URL:-}" ] || [ -z "${BOT_LAUNCHER_MODEL_TOKEN:-}" ] || [ -z "${BOT_LAUNCHER_MODEL_ID:-}" ]; then
    echo "上游配置不完整：Base URL、模型 ID、API Key（Token 环境变量/密钥）都必填" >&2
    exit 2
  fi
  dynamic_upstream=1
fi

if [ -n "${BOT_LAUNCHER_MODEL_ID:-}" ]; then
  if [ "$dynamic_upstream" = 1 ]; then
    args=(--provider bot-launcher-upstream --model "$BOT_LAUNCHER_MODEL_ID" "${args[@]}")
  else
    args=(--model "$BOT_LAUNCHER_MODEL_ID" "${args[@]}")
  fi
fi

raw_run_dir=""
case "$PWD" in
  */runs/*/code)
    if raw_run_dir="$(cd "$PWD/.." 2>/dev/null && pwd -P)"; then
      :
    else
      raw_run_dir=""
    fi
    ;;
esac

if [ -n "$raw_run_dir" ]; then
  iso_dir="$raw_run_dir/pi-agent"
  rm -rf "$iso_dir"
  mkdir -p "$iso_dir"
else
  iso_dir="$(mktemp -d "${TMPDIR:-/tmp}/bot-launcher-pi-agent.XXXXXX")"
fi
trap 'rm -rf "$iso_dir"' EXIT
mkdir -p "$iso_dir"

# Keep provider credentials available without copying secrets: symlink the
# user's auth/models files, copy only non-secret model catalog cache, and create
# a minimal settings.json without packages/extensions/system prompt overrides.
if [ -f "$src_agent/auth.json" ]; then
  ln -s "$src_agent/auth.json" "$iso_dir/auth.json"
fi
write_upstream_models() {
  local source="$1"
  local output="$2"
  local filter='
    (if (.providers? | type) == "object" then . else {providers:{}} end)
    | .providers[$pid] = {
        name: "Bot Launcher Upstream",
        baseUrl: $base,
        api: "openai-completions",
        apiKey: "$BOT_LAUNCHER_MODEL_TOKEN",
        models: [{
          id: $model,
          name: $model,
          api: "openai-completions"
        }]
      }
  '
  if [ -n "$source" ] && [ -f "$source" ]; then
    jq --arg base "$BOT_LAUNCHER_BASE_URL" --arg model "$BOT_LAUNCHER_MODEL_ID" --arg pid "bot-launcher-upstream" "$filter" "$source" > "$output"
  else
    jq -n --arg base "$BOT_LAUNCHER_BASE_URL" --arg model "$BOT_LAUNCHER_MODEL_ID" --arg pid "bot-launcher-upstream" "$filter" > "$output"
  fi
}

if [ "$dynamic_upstream" = 1 ]; then
  if ! write_upstream_models "$src_agent/models.json" "$iso_dir/models.json"; then
    echo "生成临时 pi models.json 失败" >&2
    exit 2
  fi
  chmod 600 "$iso_dir/models.json"
elif [ -f "$src_agent/models.json" ]; then
  ln -s "$src_agent/models.json" "$iso_dir/models.json"
fi
if [ -f "$src_agent/models-store.json" ]; then
  cp "$src_agent/models-store.json" "$iso_dir/models-store.json" 2>/dev/null || true
fi
if [ -f "$src_agent/settings.json" ]; then
  if command -v jq >/dev/null 2>&1; then
    jq '{defaultProvider, defaultModel, defaultThinkingLevel} | with_entries(select(.value != null))' \
      "$src_agent/settings.json" > "$iso_dir/settings.json" 2>/dev/null || printf '{}\n' > "$iso_dir/settings.json"
  else
    printf '{}\n' > "$iso_dir/settings.json"
  fi
else
  printf '{}\n' > "$iso_dir/settings.json"
fi

sanitized_mcp="$iso_dir/mcp.json"
if [ -z "$mcp_config" ] || [ ! -f "$mcp_config" ]; then
  echo "missing --mcp-config from agent-sidecar; refusing to run unisolated pi" >&2
  exit 2
fi
if ! command -v jq >/dev/null 2>&1; then
  echo "jq is required to sanitize pi mcp.json" >&2
  exit 2
fi
if ! jq -e '.mcpServers.platform.command' "$mcp_config" >/dev/null 2>&1; then
  echo "mcp.json has no platform MCP server; refusing to run pi" >&2
  exit 2
fi
jq '{settings: ((.settings // {}) + {disableProxyTool: true, warnOnLargeDirectTools: false}), mcpServers: {platform: .mcpServers.platform}}' \
  "$mcp_config" > "$sanitized_mcp" || exit 2

raw_file=""
if [ -n "$raw_run_dir" ] && mkdir -p "$raw_run_dir/engine-raw" 2>/dev/null; then
  raw_file="$raw_run_dir/engine-raw/$(date +%s%N)-$$.jsonl"
fi

filter_json() {
  jq -c '
    if .type == "message_end" and ((.message.content | type) == "array") then
      .message.content |= map(
        select((.type // "") | test("^(toolCall|tool_call|tool_use)$") | not)
      )
    else
      .
    end
  '
}

export PI_CODING_AGENT_DIR="$iso_dir"
isolated_flags=(
  --no-builtin-tools
  --no-extensions
  -e "$adapter"
  --no-skills
  --no-prompt-templates
  --no-context-files
  --no-approve
  --agent-dir "$iso_dir"
  --mcp-config "$sanitized_mcp"
)

if [ -n "$raw_file" ]; then
  "$PI_BIN" "${isolated_flags[@]}" "${args[@]}" | tee -a "$raw_file" | filter_json
  status=$?
else
  "$PI_BIN" "${isolated_flags[@]}" "${args[@]}" | filter_json
  status=$?
fi
if [ -n "$raw_file" ] && [ -f "$raw_file" ]; then
  pi_last="$(jq -c 'select(.type == "message_end" and .message.role == "assistant") | .message' "$raw_file" 2>/dev/null | tail -n 1)"
  if [ -n "$pi_last" ] && [ "$(printf '%s' "$pi_last" | jq -r '.stopReason // ""')" = "error" ]; then
    pi_error="$(printf '%s' "$pi_last" | jq -r '.errorMessage // ""')"
    printf 'pi 请求失败: %s\n' "${pi_error:-未知错误}" >&2
    exit 1
  fi
fi
exit "$status"
