#!/usr/bin/env bash
set -euo pipefail

# 本地 platformd + 真实 agent-sidecar + fake_agent 的端到端冒烟。
# 场景：normal / settings / tool / missing / schema / cancel / mcp / sse / sse_cancel / sse_long / attachments
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SIDECAR_DIR="${AGENT_SIDECAR_DIR:-/home/myg133/Projects/agent_sidecar}"
SIDECAR_BIN="$SIDECAR_DIR/target/release/agent-sidecar"
FAKE_AGENT="$SIDECAR_DIR/conformance/fake_agent.py"
SCENARIO="${1:-normal}"
PORT_BASE="${2:-9330}"
PLATFORM_PORT="$PORT_BASE"
SIDECAR_PORT="$((PORT_BASE + 1))"
CB_URL="http://127.0.0.1:${PLATFORM_PORT}/internal/callbacks"
mkdir -p "$ROOT/.cache"
TMP="$(mktemp -d "$ROOT/.cache/e2e-${SCENARIO}-XXXXXX")"
mkdir -p "$TMP/work" "$TMP/data"

jq --arg cb "$CB_URL" \
  --arg fake "$FAKE_AGENT" '
  .platform.callback_url = $cb
  | .engines.fake.command[1] = $fake
' "$ROOT/e2e/sidecar-normal.json" > "$TMP/sidecar.json"

case "$SCENARIO" in
  normal|settings) ;;
  tool)
    jq '.engines.fake.command = (.engines.fake.command | .[0:(length - 2)])
        + ["--tool-call", "get_time", "--tool-loop"]
        | .engines.fake.tool_bridge = "stdin"' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  missing)
    jq '.engines.fake.command += ["--no-complete"]' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  schema)
    jq '.engines.fake.command = (.engines.fake.command as $c
        | ($c | index("--text")) as $i
        | $c[0:($i + 1)] + ["{\"unexpected\":1}"])' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  mcp)
    jq --arg probe "$ROOT/e2e/mcp_bridge_probe.py" '
        .engines.fake = {
          command: ["python3", $probe, "--mcp-config", "{{mcpConfig}}", "--tool", "get_time"],
          parser: "pi",
          tool_bridge: "mcp"
        }' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  attachments)
    jq '.engines.fake.command += ["--probe-attachments", "--probe-argv"]
        | .engines.fake.attachment_args = ["@{{attachmentPath}}"]' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  sse)
    jq '.engines.fake.command = (.engines.fake.command | .[0:(length - 2)])
        + ["--tool-call", "get_time", "--tool-loop"]
        | .engines.fake.tool_bridge = "stdin"
        | .platform.delivery = "sse"
        | del(.platform.callback_url)' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  sse_long)
    jq '.engines.fake.command = (.engines.fake.command | .[0:(length - 2)])
        + ["--tool-call", "run_command",
           "--tool-args", "{\"command\":\"sleep 12; echo long-tool-done\",\"timeout_seconds\":30}",
           "--tool-loop"]
        | .engines.fake.tool_bridge = "stdin"
        | .platform.delivery = "sse"
        | del(.platform.callback_url)' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  sse_cancel)
    jq '.engines.fake.command = .engines.fake.command[0:2]
        + ["--mode", "hang", "--format", "pi"]
        | .platform.delivery = "sse"
        | del(.platform.callback_url)' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  cancel)
    jq '.engines.fake.command = .engines.fake.command[0:2]
        + ["--mode", "hang", "--format", "pi"]' \
      "$TMP/sidecar.json" > "$TMP/sidecar.tmp" && mv "$TMP/sidecar.tmp" "$TMP/sidecar.json"
    ;;
  *) echo "未知场景: $SCENARIO" >&2; exit 2 ;;
esac

printf '#!/bin/sh\nexec "%s" --host 127.0.0.1 --port %s "$@"\n' \
  "$SIDECAR_BIN" "$SIDECAR_PORT" > "$TMP/sidecar-wrapper.sh"
chmod +x "$TMP/sidecar-wrapper.sh"

jq --arg listen "127.0.0.1:${PLATFORM_PORT}" \
  --arg data "$TMP/data" \
  --arg work "$TMP/work" \
  --arg cb "$CB_URL" \
  --arg sidecar "http://127.0.0.1:${SIDECAR_PORT}" \
  --arg bin "$TMP/sidecar-wrapper.sh" \
  --arg cfg "$TMP/sidecar.json" '
  .listen = $listen
  | .dataDir = $data
  | .callbackUrl = $cb
  | .sidecar.url = $sidecar
  | .sidecar.binary = $bin
  | .sidecar.configPath = $cfg
  | .sidecar.workRoot = $work
  | .sidecar.spawn = true
' "$ROOT/e2e/platform-normal.json" > "$TMP/platform.json"

if [ "$SCENARIO" = sse ] || [ "$SCENARIO" = sse_cancel ] || [ "$SCENARIO" = sse_long ]; then
  jq '.sidecar.delivery = "sse"' "$TMP/platform.json" > "$TMP/platform.tmp" \
    && mv "$TMP/platform.tmp" "$TMP/platform.json"
fi
if [ "$SCENARIO" = sse_long ]; then
  jq '.defaults.policy.allowedTools += ["run_command"]
      | .defaults.policy.autoApproveTools += ["run_command"]' \
    "$TMP/platform.json" > "$TMP/platform.tmp" && mv "$TMP/platform.tmp" "$TMP/platform.json"
fi

cd "$ROOT"
./target/release/pibot-platformd "$TMP/platform.json" > "$TMP/platform.log" 2>&1 &
PID=$!
cleanup() {
  kill -TERM "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true
}
trap cleanup EXIT

ok=0
for _ in $(seq 1 80); do
  if curl --noproxy '*' -fsS -m 1 "http://127.0.0.1:${PLATFORM_PORT}/healthz" >/dev/null 2>&1; then
    ok=1
    break
  fi
  if ! kill -0 "$PID" 2>/dev/null; then break; fi
  sleep 0.1
done
if [ "$ok" != 1 ]; then
  echo "platformd 未就绪"
  cat "$TMP/platform.log" "$TMP/data/sidecar.log" 2>/dev/null || true
  exit 1
fi

api() { curl --noproxy '*' -fsS -m 10 "$@"; }
if [ "$SCENARIO" = settings ]; then
  initial="$(api "http://127.0.0.1:${PLATFORM_PORT}/api/settings")"
  jq -e '.settings.runtime.engine == "fake"
      and (.availableTools | map(.name) | index("get_time") != null)' <<<"$initial" >/dev/null
  updated="$(api -X PUT "http://127.0.0.1:${PLATFORM_PORT}/api/settings" \
    -H 'content-type: application/json' -d '{
      "runtime":{"engine":"fake","modelId":"local-test","budgetSeconds":120,
                 "heartbeatIntervalSeconds":3,"leaseSeconds":20},
      "policy":{"allowedTools":["get_time"],"autoApproveTools":["get_time"]},
      "ui":{"hotkey":"$mod+Shift+space","width":700,"height":480}
    }')"
  jq -e '.settings.runtime.modelId == "local-test"
      and .settings.policy.allowedTools == ["get_time"]' <<<"$updated" >/dev/null
  reread="$(api "http://127.0.0.1:${PLATFORM_PORT}/api/settings")"
  jq -e '.settings.ui.width == 700 and .settings.policy.autoApproveTools == ["get_time"]' \
    <<<"$reread" >/dev/null
  echo "PASS settings"
  exit 0
fi

if [ "$SCENARIO" = attachments ]; then
  sid="$(api -X POST "http://127.0.0.1:${PLATFORM_PORT}/api/sessions" \
    -H 'content-type: application/json' \
    -d '{"title":"附件测试","workflow":[{"stepId":"attach","outputSchema":{"type":"object","properties":{"summary":{"type":"string"},"attachments":{"type":"object"},"argv":{"type":"array"}},"additionalProperties":false}}]}' \
    | jq -r .session.id)"
  aid="$(api -X POST "http://127.0.0.1:${PLATFORM_PORT}/api/sessions/${sid}/attachments" \
    -H 'content-type: application/json' \
    -d '{"name":"shot.png","mime":"image/png","contentBase64":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Wl2nS8AAAAASUVORK5CYII="}' \
    | jq -r .attachment.id)"
  run_json="$(api -X POST "http://127.0.0.1:${PLATFORM_PORT}/api/sessions/${sid}/messages" \
    -H 'content-type: application/json' \
    -d "{\"text\":\"请查看附件\",\"attachmentIds\":[\"${aid}\"]}")"
else
  sid="$(api -X POST "http://127.0.0.1:${PLATFORM_PORT}/api/sessions" \
    -H 'content-type: application/json' -d '{"title":"端到端测试"}' | jq -r .session.id)"
  run_json="$(api -X POST "http://127.0.0.1:${PLATFORM_PORT}/api/sessions/${sid}/messages" \
    -H 'content-type: application/json' -d "{\"text\":\"请执行 ${SCENARIO} 场景测试\"}")"
fi
rid="$(jq -r .runId <<<"$run_json")"
echo "session=$sid run=$rid"

if [ "$SCENARIO" = cancel ] || [ "$SCENARIO" = sse_cancel ]; then
  for _ in $(seq 1 100); do
    status="$(api "http://127.0.0.1:${PLATFORM_PORT}/api/runs/$rid" | jq -r .run.status)"
    case "$status" in running|dispatching) break;; esac
    sleep 0.1
  done
  api -X POST "http://127.0.0.1:${PLATFORM_PORT}/api/runs/$rid/cancel" >/dev/null
fi

for _ in $(seq 1 300); do
  view="$(api "http://127.0.0.1:${PLATFORM_PORT}/api/runs/$rid")"
  status="$(jq -r .run.status <<<"$view")"
  case "$status" in complete|completed|failed|cancelled|suspended) break;; esac
  case "$status" in queued|dispatching|running) sleep 0.1;; *) break;; esac
done
echo "$view" | jq .

case "$SCENARIO" in
  normal)
    [ "$status" = completed ]
    jq -e '.run.output.text | contains("端到端测试回复")' <<<"$view" >/dev/null
    api "http://127.0.0.1:${PLATFORM_PORT}/api/sessions/${sid}" \
      | jq -e '.messages | length >= 2 and (map(select(.role == "assistant")) | length == 1)' >/dev/null
    ;;
  tool)
    [ "$status" = completed ]
    jq -e '.run.output.toolResult.ok == true' <<<"$view" >/dev/null
    api "http://127.0.0.1:${PLATFORM_PORT}/api/sessions/${sid}" \
      | jq -e '.messages | map(select(.role == "assistant"))[0].text | contains("工具结果")' >/dev/null
    ;;
  sse)
    [ "$status" = completed ]
    jq -e '.run.output.toolResult.ok == true' <<<"$view" >/dev/null
    ;;
  sse_long)
    [ "$status" = completed ]
    jq -e '.run.output.toolResult.ok == true
        and (.run.output.toolResult.stdout | contains("long-tool-done"))' <<<"$view" >/dev/null
    ;;
  sse_cancel)
    [ "$status" = cancelled ]
    ;;
  missing)
    [ "$status" = failed ]
    jq -e '.run.output == null and .run.error.code == "MISSING_OUTPUT"' <<<"$view" >/dev/null
    api "http://127.0.0.1:${PLATFORM_PORT}/api/sessions/${sid}" \
      | jq -e '.messages | map(select(.role == "assistant"))[0].text | contains("MISSING_OUTPUT")' >/dev/null
    ;;
  schema)
    [ "$status" = failed ]
    jq -e '.run.output == null and .run.error.code == "OUTPUT_SCHEMA_MISMATCH"' <<<"$view" >/dev/null
    api "http://127.0.0.1:${PLATFORM_PORT}/api/sessions/${sid}" \
      | jq -e '.messages | map(select(.role == "assistant"))[0].text | contains("OUTPUT_SCHEMA_MISMATCH")' >/dev/null
    ;;
  mcp)
    [ "$status" = completed ]
    jq -e '.run.output.summary == "mcp bridge ok" and .run.output.toolResult.ok == true' <<<"$view" >/dev/null
    ;;
  attachments)
    [ "$status" = completed ]
    jq -e '.run.output.attachments.items | length == 1' <<<"$view" >/dev/null
    jq -e '.run.output.attachments.items[0]
        | .name == "shot.png" and .mimeType == "image/png"
          and .exists == true and (.path | endswith("0-shot.png"))' <<<"$view" >/dev/null
    jq -e '.run.output.argv | map(select(startswith("@"))) | length == 1' <<<"$view" >/dev/null
    ;;
  cancel)
    [ "$status" = cancelled ]
    ;;
esac
echo "PASS $SCENARIO"
