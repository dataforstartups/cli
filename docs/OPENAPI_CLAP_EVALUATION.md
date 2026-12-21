# Evaluation of `openapi-clap` (v0.1.5)

We evaluated [openapi-clap](https://docs.rs/openapi-clap/) `0.1.5` against the bundled public OpenAPI specification (`openapi/public-v1.json`) and the requirements in [IMPLEMENTATION.md](./IMPLEMENTATION.md).

## Findings

1. **Command naming stability**: `openapi-clap::build_commands` derives subcommands directly from OpenAPI tags and `operationId`s (e.g. `datasets list-datasets`, `directories query-directories`, `datasets export-dataset`). Our CLI requires stable user-facing names (`dfs datasets list`, `dfs directories search`, `dfs datasets export`) decoupled from generated operation identifiers.
2. **Streaming exports**: `openapi-clap::dispatch` uses `reqwest::blocking::Client` and deserializes every response into an in-memory `serde_json::Value`. This cannot stream large CSV/JSON dataset exports without buffering the full dataset or detect truncated downloads against `Content-Length`.
3. **Rate limits, pagination, and exit codes**: `openapi-clap::dispatch` does not implement `Retry-After` retries for safe reads, non-idempotent POST retry avoidance, cursor auto-pagination (`--all`), or domain-specific exit codes (`401`, `402` with `checkout_url`, `429`).
4. **Build portability**: `openapi-clap` `0.1.5` unconditionally enables `reqwest` default features (`native-tls` / `openssl-sys`), which requires `pkg-config` and system OpenSSL headers on Linux and complicates portable release builds.

## Decision

Keep the bundled OpenAPI specification (`openapi/public-v1.json`) pinned at build time via `build.rs` (`DFS_OPENAPI_VERSION` and `DFS_OPENAPI_SHA256`) and validated in `tests/openapi_contract.rs`, while implementing the user-facing `clap` command tree and async `rustls` streaming HTTP client directly.
