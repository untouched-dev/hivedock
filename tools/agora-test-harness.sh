#!/usr/bin/env bash
# Isolated throwaway Agora instance for HiveDock Masterplan v2 integration tests.
# Never touches live production agora-db or live data volumes.
set -euo pipefail

AGORA_DIR="/srv/workspace/opt/stacks/core-service/bkg-agora.zig"
AGORA_BIN="$AGORA_DIR/zig-out/bin/agora-db"
TEST_DATA="/tmp/hivedock-agora-test-data"
PIDFILE="/tmp/hivedock-agora-test.pid"
LOGFILE="/tmp/hivedock-agora-test.log"

export AGORA_HOST="${AGORA_HOST:-127.0.0.1}"
export AGORA_PORT="${AGORA_PORT:-19080}"
export AGORA_PG_PORT="${AGORA_PG_PORT:-19081}"
export AGORA_MYSQL_PORT="${AGORA_MYSQL_PORT:-19082}"
export AGORA_MONGO_PORT="${AGORA_MONGO_PORT:-19083}"
export AGORA_S3_PORT="${AGORA_S3_PORT:-19084}"
export AGORA_REDIS_PORT="${AGORA_REDIS_PORT:-19085}"
export AGORA_DATA_DIR="${AGORA_DATA_DIR:-$TEST_DATA}"
export AGORA_ADMIN_TOKEN="${AGORA_ADMIN_TOKEN:-hd_test_admin_token_local}"

HD_USER="${HIVEDOCK_TEST_PG_USER:-hivedock}"
HD_PASS="${HIVEDOCK_TEST_PG_PASS:-hd_test_pg_pass}"

is_running() {
  if [[ -f "$PIDFILE" ]]; then
    local pid
    pid="$(cat "$PIDFILE")"
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
      return 0
    fi
  fi
  return 1
}

stop_agora() {
  if [[ -f "$PIDFILE" ]]; then
    local pid
    pid="$(cat "$PIDFILE")"
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      for _ in $(seq 1 10); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.3
      done
      kill -9 "$pid" 2>/dev/null || true
    fi
    rm -f "$PIDFILE"
  fi
}

provision_rbac() {
  python3 - "$AGORA_PORT" "$AGORA_ADMIN_TOKEN" "$HD_USER" "$HD_PASS" <<'PY'
import json, sys, urllib.request, urllib.error

port, tok, user, pw = sys.argv[1:5]
base = f"http://127.0.0.1:{port}"

def req(method, path, body=None):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(
        base + path,
        method=method,
        data=data,
        headers={
            "Authorization": f"Bearer {tok}",
            "Content-Type": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(r, timeout=5) as resp:
            return resp.status, resp.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()

print("role hivedock_app:", req("POST", "/v1/roles", {
    "name": "hivedock_app",
    "description": "HiveDock application access (SQL + S3 + Redis)",
})[0])

print("user hivedock:", req("POST", "/v1/users", {
    "username": user,
    "password": pw,
    "roles": ["hivedock_app"],
})[0])

for ns in ["*", "s3:*", "redis:*"]:
    for perm in ["read", "write", "delete", "ddl"]:
        st, _ = req("POST", "/v1/grants", {
            "subject_type": "role",
            "subject": "hivedock_app",
            "namespace": ns,
            "permission": perm,
        })
        if st not in (200, 201, 409):
            print(f"grant {ns} {perm}: HTTP {st}")
print("RBAC provisioning complete.")
PY
}

start_agora() {
  local reset="${1:-0}"
  stop_agora
  if [[ ! -x "$AGORA_BIN" ]]; then
    echo "[agora-test] building agora-db binary..."
    (cd "$AGORA_DIR" && zig build)
  fi
  if [[ "$reset" == "1" ]]; then
    rm -rf "$AGORA_DATA_DIR"
  fi
  mkdir -p "$AGORA_DATA_DIR"
  : > "$LOGFILE"
  nohup "$AGORA_BIN" serve > "$LOGFILE" 2>&1 &
  echo $! > "$PIDFILE"

  for _ in $(seq 1 40); do
    if curl -fsS --noproxy '*' "http://${AGORA_HOST}:${AGORA_PORT}/health" >/dev/null 2>&1; then
      break
    fi
    sleep 0.5
  done

  if ! curl -fsS --noproxy '*' "http://${AGORA_HOST}:${AGORA_PORT}/health" >/dev/null 2>&1; then
    echo "[agora-test] FAILED to start agora-db"
    tail -n 30 "$LOGFILE" || true
    exit 1
  fi

  provision_rbac
  echo "[agora-test] ready (pid $(cat "$PIDFILE")) http=:${AGORA_PORT} pg=:${AGORA_PG_PORT} s3=:${AGORA_S3_PORT} redis=:${AGORA_REDIS_PORT}"
}

status_agora() {
  if is_running; then
    echo "[agora-test] running (pid $(cat "$PIDFILE"))"
    curl -fsS --noproxy '*' "http://${AGORA_HOST}:${AGORA_PORT}/health" || true
    echo ""
  else
    echo "[agora-test] stopped"
    exit 1
  fi
}

case "${1:-status}" in
  start) start_agora 0 ;;
  reset) start_agora 1 ;;
  restart) start_agora 0 ;;
  stop) stop_agora; echo "[agora-test] stopped" ;;
  status) status_agora ;;
  *) echo "usage: $0 {start|stop|restart|reset|status}" >&2; exit 2 ;;
esac
