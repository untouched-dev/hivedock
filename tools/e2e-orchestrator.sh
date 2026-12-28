#!/usr/bin/env bash
# E2E verification of the HiveDock orchestrator pipeline against a running
# instance (local container or https://hive.untouched.dev).
#
# Usage: tools/e2e-orchestrator.sh [base_url]
#   base_url default: https://hive.untouched.dev
# Env: HIVEDOCK_API_KEY_FILE (default /srv/workspace/secrets/hivedock/api_key)
set -euo pipefail

BASE="${1:-https://hive.untouched.dev}"
KEY_FILE="${HIVEDOCK_API_KEY_FILE:-/srv/workspace/secrets/hivedock/api_key}"
KEY="$(cat "$KEY_FILE")"
PASS=0
FAIL=0
TEAM_ID=""
SESSION_HEADER=""

say() { printf '%s\n' "$*"; }
ok()  { PASS=$((PASS+1)); say "  ok   — $*"; }
bad() { FAIL=$((FAIL+1)); say "  FAIL — $*"; }

# mcp <id> <method> [params-json] — raw JSON-RPC response (SSE framing tolerated)
mcp() {
  local id="$1" method="$2" params="${3:-null}" resp body
  body=$(printf '{"jsonrpc":"2.0","id":%s,"method":"%s","params":%s}' "$id" "$method" "$params")
  resp=$(curl -s -X POST "$BASE/mcp" \
    -H "Authorization: Bearer $KEY" \
    -H "Content-Type: application/json" \
    -H "Accept: application/json, text/event-stream" \
    ${SESSION_HEADER:+-H "Mcp-Session-Id: $SESSION_HEADER"} \
    -d "$body")
  if printf '%s' "$resp" | grep -q '^data:'; then
    resp=$(printf '%s\n' "$resp" | sed -n 's/^data: //p' | tail -1)
  fi
  printf '%s' "$resp"
}

# call <id> <tool-name> <arguments-json> — unwrap the hub's MCP text content
# (tool payloads come back as escaped JSON inside result.content[0].text).
call() {
  local id="$1" name="$2" args="${3:-{\}}" resp text
  resp=$(mcp "$id" tools/call "$(printf '{"name":"%s","arguments":%s}' "$name" "$args")")
  text=$(printf '%s' "$resp" | jq -r '
    if .result.content then .result.content[0].text
    elif .result then (.result | tojson)
    else . end' 2>/dev/null || printf '%s' "$resp")
  printf '%s' "$text"
}

cleanup() {
  if [[ -n "$TEAM_ID" ]]; then
    call 99 team_delete "{\"id\":\"$TEAM_ID\"}" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

say "== health =="
if curl -sf "$BASE/api/health" >/dev/null; then ok "api/health reachable"; else bad "api/health unreachable"; fi

say "== MCP initialize =="
HDRS="$(mktemp)"
INIT=$(curl -s -D "$HDRS" -X POST "$BASE/mcp" \
  -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"hivedock-e2e","version":"1.0"}}}')
if printf '%s' "$INIT" | grep -q '^data:'; then
  INIT=$(printf '%s\n' "$INIT" | sed -n 's/^data: //p' | tail -1)
fi
SESSION_HEADER=$(grep -i '^mcp-session-id:' "$HDRS" | tr -d '\r' | awk '{print $2}' || true)
rm -f "$HDRS"
if printf '%s' "$INIT" | jq -e '.result.serverInfo' >/dev/null 2>&1; then
  ok "initialize (session ${SESSION_HEADER:-none})"
else
  bad "initialize failed: $INIT"
  exit 1
fi

say "== tools/list =="
LIST=$(mcp 1 tools/list)
TOOL_COUNT=$(printf '%s' "$LIST" | jq '.result.tools | length' 2>/dev/null || echo 0)
if [[ "$TOOL_COUNT" -ge 351 ]]; then ok "tool count $TOOL_COUNT (>= 351)"; else bad "tool count $TOOL_COUNT < 351"; fi
MISSING=0
for tool in team_build team_list team_upsert team_delete task_create task_assign task_sync task_review task_push task_cancel task_delete pipeline_status orchestrator_status agent_upsert agent_delete runner_upsert runner_delete; do
  if ! printf '%s' "$LIST" | jq -e --arg t "$tool" '.result.tools | map(.name) | index($t)' >/dev/null 2>&1; then
    bad "tool missing: $tool"
    MISSING=1
  fi
done
[[ "$MISSING" -eq 0 ]] && ok "all 16 orchestrator/pipeline tools present"

say "== pipeline lifecycle =="
PS=$(call 2 pipeline_status)
if printf '%s' "$PS" | jq -e '.team_count' >/dev/null 2>&1; then ok "pipeline_status responds"; else bad "pipeline_status failed: $PS"; fi

ROSTER=$(call 3 orchestrator_status)
if printf '%s' "$ROSTER" | jq -e '.agents' >/dev/null 2>&1; then ok "orchestrator_status responds"; else bad "orchestrator_status failed: $ROSTER"; fi

BUILT=$(call 4 team_build '{"name":"E2E Pipeline Check","plan":"E2E verification team for the HiveDock orchestrator pipeline.","workers":1}')
TEAM_ID=$(printf '%s' "$BUILT" | jq -r '.id // empty' 2>/dev/null || true)
if [[ -n "$TEAM_ID" ]]; then ok "team_build → $TEAM_ID"; else bad "team_build failed: $BUILT"; exit 1; fi

TASK=$(call 5 task_create "{\"team_id\":\"$TEAM_ID\",\"title\":\"E2E smoke task\",\"description\":\"verify the pipeline lifecycle\",\"acceptance\":\"lifecycle steps respond\"}")
TASK_ID=$(printf '%s' "$TASK" | jq -r '.id // empty' 2>/dev/null || true)
TASK_STATUS=$(printf '%s' "$TASK" | jq -r '.status // empty' 2>/dev/null || true)
if [[ -n "$TASK_ID" && "$TASK_STATUS" == "open" ]]; then ok "task_create → $TASK_ID (open)"; else bad "task_create failed: $TASK"; exit 1; fi

CANCELLED=$(call 6 task_cancel "{\"task_id\":\"$TASK_ID\"}")
if printf '%s' "$CANCELLED" | jq -r '.status // empty' 2>/dev/null | grep -q '^cancelled$'; then ok "task_cancel → cancelled"; else bad "task_cancel failed: $CANCELLED"; fi

TEAMDEL=$(call 7 team_delete "{\"id\":\"$TEAM_ID\"}")
TEAM_ID=""
if printf '%s' "$TEAMDEL" | grep -q 'deleted: true'; then ok "team_delete → deleted"; else bad "team_delete failed: $TEAMDEL"; fi

say "== webui =="
if curl -sf "$BASE/" | grep -q 'id="root"'; then ok "webui root served"; else bad "webui root missing"; fi

say ""
say "RESULT: $PASS ok, $FAIL fail"
[[ "$FAIL" -eq 0 ]]