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

say() { printf '%s\n' "$*"; }
ok()  { PASS=$((PASS+1)); say "  ok   — $*"; }
bad() { FAIL=$((FAIL+1)); say "  FAIL — $*"; }

cleanup() {
  if [[ -n "$TEAM_ID" ]]; then
    curl -sf -X POST "$BASE/mcp" \
      -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
      -H "Accept: application/json, text/event-stream" \
      ${SESSION_HEADER:+-H "Mcp-Session-Id: $SESSION_HEADER"} \
      -d "{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"tools/call\",\"params\":{\"name\":\"team_delete\",\"arguments\":{\"id\":\"$TEAM_ID\"}}}" \
      >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

# mcp <id> <method> [params-json] — prints the JSON-RPC response body
# (tolerates SSE framing).
mcp() {
  local id="$1" method="$2" params="${3:-null}" resp
  local body
  body=$(printf '{"jsonrpc":"2.0","id":%s,"method":"%s","params":%s}' "$id" "$method" "$params")
  resp=$(curl -sf -X POST "$BASE/mcp" \
    -H "Authorization: Bearer $KEY" \
    -H "Content-Type: application/json" \
    -H "Accept: application/json, text/event-stream" \
    ${SESSION_HEADER:+-H "Mcp-Session-Id: $SESSION_HEADER"} \
    -d "$body")
  if [[ "$resp" == *"data:"* ]]; then
    resp=$(printf '%s\n' "$resp" | sed -n 's/^data: //p' | tail -1)
  fi
  printf '%s' "$resp"
}

say "== health =="
if curl -sf "$BASE/api/health" >/dev/null; then ok "api/health reachable"; else bad "api/health unreachable"; fi

say "== MCP initialize =="
HDRS="$(mktemp)"
INIT=$(curl -sf -D "$HDRS" -X POST "$BASE/mcp" \
  -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"hivedock-e2e","version":"1.0"}}}')
SESSION_HEADER=$(grep -i '^mcp-session-id:' "$HDRS" | tr -d '\r' | awk '{print $2}' || true)
rm -f "$HDRS"
if [[ "$INIT" == *'"serverInfo"'* ]]; then ok "initialize (session ${SESSION_HEADER:-none})"; else bad "initialize failed: $INIT"; exit 1; fi

say "== tools/list =="
LIST=$(mcp 1 tools/list)
COUNT=$(printf '%s' "$LIST" | grep -o '"name"' | wc -l)
if [[ "$COUNT" -ge 351 ]]; then ok "tool count $COUNT (>= 351 incl. pipeline tools)"; else bad "tool count $COUNT < 351"; fi
for tool in team_build team_list task_create task_assign task_sync task_review task_push task_cancel pipeline_status orchestrator_status agent_upsert runner_upsert; do
  if printf '%s' "$LIST" | grep -q "\"$tool\""; then ok "tool present: $tool"; else bad "tool missing: $tool"; fi
done

say "== pipeline lifecycle (plan-based team) =="
STATUS=$(mcp 2 tools/call '{"name":"pipeline_status","arguments":{}}')
if [[ "$STATUS" == *'"team_count"'* ]]; then ok "pipeline_status responds"; else bad "pipeline_status failed: $STATUS"; fi

ROSTER=$(mcp 3 tools/call '{"name":"orchestrator_status","arguments":{}}')
if [[ "$ROSTER" == *'"agents"'* ]]; then ok "orchestrator_status responds"; else bad "orchestrator_status failed: $ROSTER"; fi

BUILT=$(mcp 4 tools/call '{"name":"team_build","arguments":{"name":"E2E Pipeline Check","plan":"E2E verification team for the HiveDock orchestrator pipeline.","workers":1}}')
TEAM_ID=$(printf '%s' "$BUILT" | grep -o '"id": *"team-e2e-pipeline-check"' | head -1 | sed 's/.*"\(team-[^"]*\)".*/\1/' || true)
if [[ -n "$TEAM_ID" ]]; then ok "team_build → $TEAM_ID"; else bad "team_build failed: $BUILT"; exit 1; fi

TASK=$(mcp 5 tools/call "{\"name\":\"task_create\",\"arguments\":{\"team_id\":\"$TEAM_ID\",\"title\":\"E2E smoke task\",\"description\":\"verify the pipeline lifecycle\",\"acceptance\":\"lifecycle steps respond\"}}")
TASK_ID=$(printf '%s' "$TASK" | grep -o '"id": *"ptask-e2e-smoke-task-[a-f0-9]*"' | head -1 | sed 's/.*"\(ptask-[^"]*\)".*/\1/' || true)
if [[ -n "$TASK_ID" && "$TASK" == *'"open"'* ]]; then ok "task_create → $TASK_ID (open)"; else bad "task_create failed: $TASK"; exit 1; fi

CANCELLED=$(mcp 6 tools/call "{\"name\":\"task_cancel\",\"arguments\":{\"task_id\":\"$TASK_ID\"}}")
if [[ "$CANCELLED" == *'"cancelled"'* ]]; then ok "task_cancel → cancelled"; else bad "task_cancel failed: $CANCELLED"; fi

TEAMDEL=$(mcp 7 tools/call "{\"name\":\"team_delete\",\"arguments\":{\"id\":\"$TEAM_ID\"}}")
TEAM_ID=""
if printf '%s' "$TEAMDEL" | grep -q 'true'; then ok "team_delete → deleted"; else bad "team_delete failed: $TEAMDEL"; fi

say "== webui =="
if curl -sf "$BASE/" | grep -q '<div id="root">'; then ok "webui root served"; else bad "webui root missing"; fi

say ""
say "RESULT: $PASS ok, $FAIL fail"
[[ "$FAIL" -eq 0 ]]