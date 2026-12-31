# DataForStartups CLI implementation plan

## Command design

Build a Rust executable named `dfs`. Evaluate [openapi-clap](https://docs.rs/openapi-clap/) against a bundled public OpenAPI specification for command discovery. Pin the contract at build time so `dfs --help` works offline. Keep stable user-facing names independent of generated operation names.

Start with `dfs datasets list`, `dfs datasets query`, `dfs directories search` and `dfs datasets export`. Implement `dfs login` and `dfs logout` separately: use browser OAuth with PKCE and the system credential store. For automation accept a token from the environment, never from shell history.

## Output and release checks

Write results to stdout and diagnostics to stderr. Provide `--json` for scripts, do not prompt in non-interactive mode, and return a nonzero exit status for errors. Stream exports without buffering the full dataset. Print each page of `--all` as it arrives, because its rows are already counted: a later error must not lose them.

Test expired credentials, denied exports, empty searches, pagination, rate limits and interrupted downloads. Verify JSON parsing and exit codes in a shell pipeline. Publish checksummed binaries only for tested platforms.
