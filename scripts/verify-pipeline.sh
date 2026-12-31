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
    wait "$SERVER_PID" 2>/dev/null || true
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
            body = json.dumps({"error": "unauthorized", "message": "expired"}).encode()
            self.send_response(401)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return

        if self.path == "/v1/datasets":
            body = json.dumps({"datasets": [
                {
                    "id": "mac-app-directories",
                    "title": "Mac app directories",
                    "description": "Directories for Mac apps.",
                    "schema_family": "directory",
                    "access": "free",
                    "fields": ["id", "name"],
                    "updated_at": "2026-12-21"
                }
            ]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return

        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        sent = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        status = 402
        answer = {
            "error": "payment_required",
            "message": "Exports need a paid plan.",
            "checkout_url": "https://app.dataforstartups.io/billing"
        }
        if self.path.endswith("/query"):
            # Three full pages, then the rows of the month are used up.
            start = int(sent.get("cursor", 0))
            if start < 300:
                status = 200
                answer = {
                    "rows": [
                        {"provider": f"provider-{n}", "url": "https://example.com"}
                        for n in range(start, start + 100)
                    ],
                    "next_cursor": str(start + 100)
                }
            else:
                answer = {
                    "error": "row_limit_reached",
                    "message": "You used the 300 rows of this month.",
                    "checkout_url": "https://app.dataforstartups.io/billing",
                    "resets_at": "2027-01-01T00:00:00.000Z"
                }
        body = json.dumps(answer).encode()
        self.send_response(status)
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

# 4. Verify that rows fetched before the month ran out are printed, as a table and as JSON
QUERY=(datasets query startup-credits --limit 100 --all)
ERR_FILE="$(mktemp)"
trap 'cleanup; rm -f "$ERR_FILE"' EXIT
set +e
OUT="$(DFS_TOKEN=valid "$BIN" --api-url "$API_URL" "${QUERY[@]}" 2>"$ERR_FILE")"
CODE=$?
set -e
ROWS="$(grep -c '^provider-' <<<"$OUT" || true)"
if [[ "$CODE" -ne 4 || "$ROWS" -ne 300 ]] ||
  ! grep -q '2027-01-01' "$ERR_FILE" || ! grep -q 'https://app.dataforstartups.io/billing' "$ERR_FILE"; then
  echo "expected 300 table rows, exit code 4, the reset date and the checkout link; got $ROWS rows, code=$CODE:" >&2
  cat "$ERR_FILE" >&2
  exit 1
fi

set +e
OUT="$(DFS_TOKEN=valid "$BIN" --api-url "$API_URL" --json "${QUERY[@]}" 2>"$ERR_FILE")"
CODE=$?
set -e
if [[ "$CODE" -ne 4 ]]; then
  echo "expected exit code 4 for row_limit_reached, got code=$CODE" >&2
  exit 1
fi
python3 -c 'import json,sys; d=json.load(sys.stdin); assert len(d["rows"])==300 and d["next_cursor"]=="300"' <<<"$OUT"
python3 -c 'import json,sys; e=json.load(sys.stdin)["error"]; assert e["code"]=="row_limit_reached" and e["resets_at"] and e["checkout_url"]' <"$ERR_FILE"

echo "shell pipeline verification passed"
