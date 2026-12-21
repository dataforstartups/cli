# DataForStartups CLI (`dfs`)

Command-line interface for [DataForStartups](https://dataforstartups.io) dataset discovery, directory search, and streaming exports.

## Commands

```bash
# Authenticate interactively via browser OAuth (PKCE)
dfs login
dfs logout

# Discover and describe datasets
dfs datasets list
dfs datasets list --json
dfs datasets describe mac-app-directories

# Search directories with filters, sorting, and cursor pagination
dfs directories search mac-app-directories --kind github_list --cost free --sort name
dfs directories search startup-directories --status live --requires-backlink false --all --json

# Stream dataset exports without buffering the full file
dfs datasets export design-directories --format csv -o design-directories.csv
dfs datasets export mcp-directories --format json --kind registry > mcp.json
dfs datasets export design-directories --format csv --url-only --json
```

## Authentication

- Interactive use: `dfs login` runs browser OAuth 2.0 with PKCE (`S256`) and stores credentials in the system credential store. `dfs logout` removes them.
- Automation / CI: set `DFS_TOKEN` (or `DATAFORSTARTUPS_TOKEN`) in the environment. `dfs` intentionally has no `--token` flag so credentials never enter shell history.
- Non-interactive mode: pass `--no-input` (or set `DFS_NO_INPUT=1`); `dfs` never prompts when stdin is not a TTY.

## Output & Exit Codes

Results are written to `stdout`; diagnostics and errors are written to `stderr`. Pass `--json` for machine-readable output in pipelines.

| Exit code | Meaning |
| --- | --- |
| `0` | Success |
| `1` | General or unexpected API/I/O error |
| `2` | CLI usage error or `invalid_filter` |
| `3` | `unauthorized` (missing, invalid, or expired credentials) |
| `4` | `payment_required` (Free plan limit or export denied; includes `checkout_url`) |
| `5` | `rate_limited` (`HTTP 429` after retries, or on non-idempotent export) |
| `6` | `not_found` (unknown dataset ID) |
| `7` | Network error or interrupted/truncated export download |
| `8` | OAuth login flow, credential store, or non-interactive error |

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
./scripts/verify-pipeline.sh ./target/debug/dfs
```
