# Changelog

## 0.2.0

For version 1.1.0 of the API.

- New: `dfs datasets query` works for all 11 datasets, with `--filter key=value`, `--sort`, `--limit`, `--cursor` and `--all`.
- New: `dfs datasets export` takes `--filter` too.
- New: `dfs directories search` has `--category`, `--min-domain-rating` and `--min-monthly-visits`, and sorts by `domain_rating` and `monthly_visits`. For a dataset without directories it points to `dfs datasets query`.
- New: `dfs datasets list` and `describe` show if a dataset is `free` or `paid`.
- Fixed: errors show the message and the checkout link of the API, and when you get new rows.
- Fixed: `--all` keeps the rows it already has when a later page fails.
- Changed: `row_limit_reached` (exit code 4) and `insufficient_scope` (exit code 3) have their own error codes. Codes newer than your `dfs` are shown as they are.
- Changed: `--json` keeps every field the API sends, also new ones.
- Changed: download links work for 15 minutes and 3 downloads.
- Changed: building needs Rust 1.88, which the locked dependencies already did.
