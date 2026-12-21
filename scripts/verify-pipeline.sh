#!/usr/bin/env bash
set -euo pipefail

BIN="${1:-./target/debug/dfs}"

if [[ ! -x "$BIN" ]]; then
  echo "error: dfs binary not found at $BIN" >&2
  exit 1
fi

PORT_FILE="$(mktemp)"
SERVER_LOG="$(mktemp)"
cleanup() {
  if [[ -n "${SERVER_PID:-}" ]]; then
    kill "$SERVER_PID" 2>/dev/null || true
  fi
  rm -f "$PORT_FILE" "$SERVER_LOG"
}
trap cleanup EXIT

python3 - "$PORT_FILE" >"$SERVER_LOG" 2>&1 <<'PY' &
import http.server, json, socketserver, sys

port_file = sys.argv[1]

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def do_GET(self):
        auth = self.headers.get("Authorization", "")
        if auth == "Bearer expired":
            body = json.dumps({"error": {"code": "unauthorized", "message": "expired"}}).encode()
            self.send_response(401)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return

        if self.path == "/v1/datasets":
            body = json.dumps([
                {
                    "id": "mac-app-directories",
                    "title": "Mac app directories",
                    "description": "Directories for Mac apps.",
                    "fields": ["id", "name"],
                    "updated_at": "2026-12-21"
                }
            ]).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return

        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        body = json.dumps({
            "error": {
                "code": "payment_required",
                "message": "Upgrade required",
                "checkout_url": "https://app.dataforstartups.io/billing"
            }
        }).encode()
        self.send_response(402)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

with socketserver.TCPServer(("127.0.0.1", 0), Handler) as httpd:
    with open(port_file, "w") as f:
        f.write(str(httpd.server_address[1]))
    httpd.serve_forever()
PY
SERVER_PID=$!

for _ in $(seq 1 50); do
  if [[ -s "$PORT_FILE" ]]; then
    break
  fi
  sleep 0.05
done

PORT="$(cat "$PORT_FILE")"
API_URL="http://127.0.0.1:${PORT}"

# 1. Verify JSON parsing in a real shell pipeline (stdout is pure JSON)
DATASET_ID="$(DFS_TOKEN=valid "$BIN" --api-url "$API_URL" --json datasets list | python3 -c 'import json,sys; data=json.load(sys.stdin); print(data[0]["id"])')"
if [[ "$DATASET_ID" != "mac-app-directories" ]]; then
  echo "unexpected dataset id from pipeline: $DATASET_ID" >&2
  exit 1
fi

# 2. Verify expired token returns exit code 3 and empty stdout
set +e
OUT="$(DFS_TOKEN=expired "$BIN" --api-url "$API_URL" --json datasets list 2>/dev/null)"
CODE=$?
set -e
if [[ "$CODE" -ne 3 || -n "$OUT" ]]; then
  echo "expected exit code 3 and empty stdout for 401, got code=$CODE out=$OUT" >&2
  exit 1
fi

# 3. Verify denied export returns exit code 4 and structured JSON error on stderr
set +e
ERR="$(DFS_TOKEN=valid "$BIN" --api-url "$API_URL" --json datasets export mac-app-directories --format csv 2>&1 >/dev/null)"
CODE=$?
set -e
if [[ "$CODE" -ne 4 ]]; then
  echo "expected exit code 4 for 402, got code=$CODE" >&2
  exit 1
fi
echo "$ERR" | python3 -c 'import json,sys; e=json.load(sys.stdin)["error"]; assert e["code"]=="payment_required" and "checkout_url" in e'

echo "shell pipeline verification passed"
