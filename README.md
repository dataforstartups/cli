# DataForStartups CLI (`dfs`)

Search and download the [DataForStartups](https://dataforstartups.io) datasets from the terminal.

## Install

You need [Rust](https://rustup.rs) 1.88 or newer.

```bash
cargo install --locked --git https://github.com/dataforstartups/cli
```

## Commands

```bash
# Log in with your browser
dfs login
dfs logout

# See which datasets there are, and the fields of one
dfs datasets list
dfs datasets describe startup-credits

# Query any dataset
dfs datasets query startup-credits --filter category=cloud --filter min_value_usd=1000
dfs datasets query angel-investors --filter sectors=ai --sort check_max_usd --limit 10
dfs datasets query x-launches --filter has_video=true --all --json

# Search a directory dataset, with a flag for each filter
dfs directories search mac-app-directories --kind github_list --cost free --sort name
dfs directories search startup-directories --min-domain-rating 50 --sort domain_rating

# Download a file
dfs datasets export startup-credits --format csv -o startup-credits.csv
dfs datasets export founder-posts --format json --filter format=video > videos.json
dfs datasets export design-directories --format csv --url-only --json
```

## Datasets

| Datasets | Use |
| --- | --- |
| `mac-app-directories`, `design-directories`, `mcp-directories`, `startup-directories` | `dfs directories search` or `dfs datasets query` |
| `x-launches`, `startup-credits`, `oss-perks`, `ambassador-programs`, `founder-posts`, `ugc-posts`, `angel-investors` | `dfs datasets query` |

The filters and sorts of each one are in the [docs](https://dataforstartups.io/docs/apis). Datasets and filters that are newer than your `dfs` work too.

Tables show the main fields. `--json` has all of them.

## Rows a month

| Plan | Rows a month |
| --- | --- |
| Free | 300 |
| Founder, Lifetime | 3,000 |
| Team | 10,000 |

- Every row you get counts, also one you got before. Filter first and set a `--limit`.
- Free gets 25 rows each of `founder-posts` and `ugc-posts`. Exports need a paid plan.
- `--all` prints each page as it arrives. If a later page fails, you keep the rows before it. With `--json` you still get one valid document, with the `next_cursor` to go on from. The error is on `stderr`, and the exit code is not `0`.
- An export link works for 15 minutes and 3 downloads.

## Authentication

- On your computer: `dfs login` opens the browser and keeps the token in the credential store of your system. `dfs logout` removes it.
- In CI or on a server: set `DFS_TOKEN` (or `DATAFORSTARTUPS_TOKEN`) to an API key. There is no `--token` flag, so a key never ends up in your shell history.
- `--no-input` (or `DFS_NO_INPUT=1`) turns prompts off. `dfs` never prompts when `stdin` is not a terminal.

## Output and exit codes

Results go to `stdout`, errors and notes to `stderr`. With `--json` an error looks like this:

```json
{
  "error": {
    "code": "row_limit_reached",
    "message": "row limit reached: You used the 300 rows of this month.",
    "checkout_url": "https://app.dataforstartups.io/billing",
    "resets_at": "2027-01-01T00:00:00.000Z",
    "exit_code": 4
  }
}
```

`code` is the code of the API, also when it is newer than your `dfs`. `checkout_url` and `resets_at` are there when the API sends them.

| Exit code | Meaning |
| --- | --- |
| `0` | Success |
| `1` | Another API or I/O error |
| `2` | Wrong usage, `invalid_filter` or `invalid_request` |
| `3` | `unauthorized`, or `insufficient_scope`: run `dfs login` again |
| `4` | `payment_required` (needs a paid plan) or `row_limit_reached` (no rows left this month) |
| `5` | `rate_limited`. Queries wait for `Retry-After`, up to 60 seconds, and try again up to `--max-retries` times. Exports do not try again |
| `6` | `not_found`: no such dataset, or the export link is used up |
| `7` | Network error or interrupted download |
| `8` | Login, credential store or non-interactive error |

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
./scripts/verify-pipeline.sh ./target/debug/dfs
./scripts/check-contract.sh openapi/public-v1.json
```

The last one compares the bundled API contract with the live API.
