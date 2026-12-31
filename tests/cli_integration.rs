use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use assert_cmd::Command;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use predicates::prelude::*;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use dataforstartups_cli::credentials::{StoredCredentials, ENV_CREDENTIALS_FILE, ENV_DFS_TOKEN};
use dataforstartups_cli::error::{
    EXIT_AUTH_FLOW, EXIT_NETWORK, EXIT_PAYMENT_REQUIRED, EXIT_RATE_LIMITED, EXIT_UNAUTHORIZED,
    EXIT_USAGE,
};

struct RawHttpRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<RawHttpRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_text.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    Some(RawHttpRequest {
        method,
        target,
        headers,
        body,
    })
}

async fn send_json(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    extra_headers: &[(&str, &str)],
    body: &serde_json::Value,
) {
    let payload = serde_json::to_vec(body).unwrap();
    let mut resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        payload.len()
    );
    for (k, v) in extra_headers {
        resp.push_str(&format!("{k}: {v}\r\n"));
    }
    resp.push_str("\r\n");
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.write_all(&payload).await;
    let _ = stream.shutdown().await;
}

async fn spawn_mock_server<F, Fut>(handler: F) -> String
where
    F: Fn(RawHttpRequest, tokio::net::TcpStream) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let h = handler.clone();
            tokio::spawn(async move {
                if let Some(req) = read_http_request(&mut stream).await {
                    h(req, stream).await;
                }
            });
        }
    });

    format!("http://127.0.0.1:{}", addr.port())
}

fn dfs_bin() -> Command {
    Command::cargo_bin("dfs").unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_credentials_return_exit_code_3_and_never_leak_token() {
    let secret_token = "dfs_live_super_secret_expired_token_999";
    let base_url = spawn_mock_server(|_req, mut stream| async move {
        send_json(
            &mut stream,
            "401 Unauthorized",
            &[],
            &serde_json::json!({
                "error": "unauthorized",
                "message": "token has expired"
            }),
        )
        .await;
    })
    .await;

    let assert = dfs_bin()
        .env(ENV_DFS_TOKEN, secret_token)
        .args(["--api-url", &base_url, "--json", "datasets", "list"])
        .assert()
        .failure()
        .code(EXIT_UNAUTHORIZED)
        .stdout(predicate::str::is_empty());

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(!stderr.contains(secret_token), "token leaked to stderr");
    let err_json: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(err_json["error"]["code"], "unauthorized");
    assert_eq!(err_json["error"]["exit_code"], EXIT_UNAUTHORIZED);
}

#[test]
fn expired_stored_credentials_fail_locally_before_network() {
    let dir = TempDir::new().unwrap();
    let creds_path = dir.path().join("creds.json");
    let expired = StoredCredentials {
        access_token: "stale-token".to_string(),
        refresh_token: None,
        expires_at: Some(1),
    };
    std::fs::write(&creds_path, serde_json::to_string(&expired).unwrap()).unwrap();

    dfs_bin()
        .env_remove(ENV_DFS_TOKEN)
        .env_remove("DATAFORSTARTUPS_TOKEN")
        .env(ENV_CREDENTIALS_FILE, &creds_path)
        .args(["--api-url", "http://127.0.0.1:9", "datasets", "list"])
        .assert()
        .failure()
        .code(EXIT_UNAUTHORIZED)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("stored credentials have expired"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn denied_export_returns_payment_required_with_checkout_url() {
    let base_url = spawn_mock_server(|_req, mut stream| async move {
        send_json(
            &mut stream,
            "402 Payment Required",
            &[],
            &serde_json::json!({
                "error": "payment_required",
                "message": "Exports need a paid plan.",
                "checkout_url": "https://checkout.dodopayments.com/session/test_123"
            }),
        )
        .await;
    })
    .await;

    let assert = dfs_bin()
        .env(ENV_DFS_TOKEN, "free-plan-token")
        .args([
            "--api-url",
            &base_url,
            "--json",
            "datasets",
            "export",
            "mac-app-directories",
            "--format",
            "csv",
        ])
        .assert()
        .failure()
        .code(EXIT_PAYMENT_REQUIRED)
        .stdout(predicate::str::is_empty());

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    let err_json: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(err_json["error"]["code"], "payment_required");
    assert_eq!(
        err_json["error"]["checkout_url"],
        "https://checkout.dodopayments.com/session/test_123"
    );
    assert!(err_json["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Exports need a paid plan."));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_search_returns_valid_json_and_clean_human_output() {
    let base_url = spawn_mock_server(|_req, mut stream| async move {
        send_json(
            &mut stream,
            "200 OK",
            &[],
            &serde_json::json!({
                "rows": [],
                "next_cursor": null
            }),
        )
        .await;
    })
    .await;

    let assert = dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args([
            "--api-url",
            &base_url,
            "--json",
            "directories",
            "search",
            "mac-app-directories",
            "--kind",
            "menu_bar",
            "--cost",
            "free",
        ])
        .assert()
        .success()
        .stderr(predicate::str::is_empty());

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["rows"].as_array().unwrap().len(), 0);
    assert!(parsed["next_cursor"].is_null());

    dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args([
            "--api-url",
            &base_url,
            "directories",
            "search",
            "mac-app-directories",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("No rows matched the query."));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pagination_supports_manual_cursor_and_all_flag() {
    let base_url = spawn_mock_server(|req, mut stream| async move {
        assert_eq!(req.method, "POST");
        assert_eq!(req.target, "/v1/datasets/mac-app-directories/query");
        let sent: serde_json::Value = serde_json::from_slice(&req.body).unwrap();

        let body = if sent["cursor"] == "cur_2" {
            serde_json::json!({
                "rows": [{
                    "id": "open-source-mac-os-apps",
                    "name": "open-source-mac-os-apps",
                    "url": "https://github.com/serhii-londar/open-source-mac-os-apps",
                    "submit_url": null,
                    "dataset": "mac-app-directories",
                    "kind": "github_list",
                    "submit_via": "pull_request",
                    "cost": "free",
                    "price_usd": null,
                    "link_rel": "unknown",
                    "requires_account": true,
                    "requires_backlink": false,
                    "requirements": "open-source apps only",
                    "status": "live",
                    "last_verified": "2026-12-21",
                    "notes": null
                }],
                "next_cursor": null
            })
        } else {
            serde_json::json!({
                "rows": [{
                    "id": "awesome-mac",
                    "name": "awesome-mac",
                    "url": "https://github.com/jaywcjlove/awesome-mac",
                    "submit_url": null,
                    "dataset": "mac-app-directories",
                    "kind": "github_list",
                    "submit_via": "pull_request",
                    "cost": "free",
                    "price_usd": null,
                    "link_rel": "unknown",
                    "requires_account": true,
                    "requires_backlink": false,
                    "requirements": null,
                    "status": "live",
                    "last_verified": "2026-12-21",
                    "notes": null
                }],
                "next_cursor": "cur_2"
            })
        };
        send_json(&mut stream, "200 OK", &[], &body).await;
    })
    .await;

    // Page 1 returns next_cursor
    let p1 = dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args([
            "--api-url",
            &base_url,
            "--json",
            "directories",
            "search",
            "mac-app-directories",
            "--limit",
            "1",
        ])
        .assert()
        .success();
    let p1_json: serde_json::Value = serde_json::from_slice(&p1.get_output().stdout).unwrap();
    assert_eq!(p1_json["rows"].as_array().unwrap().len(), 1);
    assert_eq!(p1_json["next_cursor"], "cur_2");

    // --all combines both pages
    let all = dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args([
            "--api-url",
            &base_url,
            "--json",
            "directories",
            "search",
            "mac-app-directories",
            "--limit",
            "1",
            "--all",
        ])
        .assert()
        .success();
    let all_json: serde_json::Value = serde_json::from_slice(&all.get_output().stdout).unwrap();
    assert_eq!(all_json["rows"].as_array().unwrap().len(), 2);
    assert!(all_json["next_cursor"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limit_retries_safe_reads_and_never_retries_export_post() {
    let get_hits = Arc::new(AtomicUsize::new(0));
    let post_hits = Arc::new(AtomicUsize::new(0));
    let g = get_hits.clone();
    let p = post_hits.clone();

    let base_url = spawn_mock_server(move |req, mut stream| {
        let g = g.clone();
        let p = p.clone();
        async move {
            if req.method == "GET" && req.target == "/v1/datasets" {
                let n = g.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    send_json(
                        &mut stream,
                        "429 Too Many Requests",
                        &[("Retry-After", "0")],
                        &serde_json::json!({
                            "error": "rate_limited", "message": "slow down"
                        }),
                    )
                    .await;
                } else {
                    send_json(
                        &mut stream,
                        "200 OK",
                        &[],
                        &serde_json::json!({ "datasets": [{
                            "id": "startup-directories",
                            "title": "Startup directories",
                            "description": "Launch platforms and directories.",
                            "schema_family": "a_new_family",
                            "access": "a_new_access",
                            "a_new_field": 1,
                            "fields": ["id", "name"],
                            "updated_at": "2026-12-21"
                        }] }),
                    )
                    .await;
                }
            } else if req.method == "POST" {
                p.fetch_add(1, Ordering::SeqCst);
                send_json(
                    &mut stream,
                    "429 Too Many Requests",
                    &[("Retry-After", "0")],
                    &serde_json::json!({
                        "error": "rate_limited", "message": "export rate limit"
                    }),
                )
                .await;
            }
        }
    })
    .await;

    // Safe read retries and succeeds with clean JSON on stdout
    let ok = dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args(["--api-url", &base_url, "--json", "datasets", "list"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "rate limited (HTTP 429); retrying",
        ));
    let datasets: serde_json::Value = serde_json::from_slice(&ok.get_output().stdout).unwrap();
    assert_eq!(datasets[0]["id"], "startup-directories");
    assert_eq!(datasets[0]["access"], "a_new_access");
    assert_eq!(datasets[0]["a_new_field"], 1);
    assert_eq!(get_hits.load(Ordering::SeqCst), 2);

    // Non-idempotent export POST must NOT retry
    dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args([
            "--api-url",
            &base_url,
            "--max-retries",
            "3",
            "datasets",
            "export",
            "startup-directories",
            "--format",
            "csv",
        ])
        .assert()
        .failure()
        .code(EXIT_RATE_LIMITED)
        .stdout(predicate::str::is_empty());
    assert_eq!(post_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streaming_export_downloads_chunked_payload_to_file_and_stdout() {
    let mut csv_payload = String::from("id,name,url\n");
    for i in 0..2000 {
        csv_payload.push_str(&format!("dir-{i},Directory {i},https://example.com/{i}\n"));
    }
    let payload_bytes = Arc::new(csv_payload.into_bytes());
    let payload_clone = payload_bytes.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base_url = format!("http://127.0.0.1:{port}");
    let download_url = format!("{base_url}/downloads/export.csv");

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let payload = payload_clone.clone();
            let dl_url = download_url.clone();
            tokio::spawn(async move {
                if let Some(req) = read_http_request(&mut stream).await {
                    if req.method == "POST" && req.target.ends_with("/export") {
                        send_json(
                            &mut stream,
                            "200 OK",
                            &[],
                            &serde_json::json!({
                                "url": dl_url,
                                "expires_at": "2026-12-21T14:00:00Z"
                            }),
                        )
                        .await;
                    } else if req.method == "GET" && req.target == "/downloads/export.csv" {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        for chunk in payload.chunks(4096) {
                            let _ = stream.write_all(chunk).await;
                        }
                        let _ = stream.shutdown().await;
                    }
                }
            });
        }
    });

    let dir = TempDir::new().unwrap();
    let out_file = dir.path().join("export.csv");

    let assert = dfs_bin()
        .env(ENV_DFS_TOKEN, "paid-token")
        .args([
            "--api-url",
            &base_url,
            "--json",
            "datasets",
            "export",
            "startup-directories",
            "--format",
            "csv",
            "-o",
            out_file.to_str().unwrap(),
        ])
        .assert()
        .success();

    let summary: serde_json::Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(
        summary["bytes_written"].as_u64(),
        Some(payload_bytes.len() as u64)
    );
    assert_eq!(std::fs::read(&out_file).unwrap(), *payload_bytes);

    // Also verify streaming to stdout
    let stdout_assert = dfs_bin()
        .env(ENV_DFS_TOKEN, "paid-token")
        .args([
            "--api-url",
            &base_url,
            "datasets",
            "export",
            "startup-directories",
            "--format",
            "csv",
        ])
        .assert()
        .success();
    assert_eq!(stdout_assert.get_output().stdout, *payload_bytes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_download_returns_nonzero_and_removes_partial_file() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base_url = format!("http://127.0.0.1:{port}");
    let download_url = format!("{base_url}/downloads/broken.csv");

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let dl_url = download_url.clone();
            tokio::spawn(async move {
                if let Some(req) = read_http_request(&mut stream).await {
                    if req.method == "POST" && req.target.ends_with("/export") {
                        send_json(
                            &mut stream,
                            "200 OK",
                            &[],
                            &serde_json::json!({
                                "url": dl_url,
                                "expires_at": "2026-12-21T14:00:00Z"
                            }),
                        )
                        .await;
                    } else if req.method == "GET" && req.target == "/downloads/broken.csv" {
                        // Advertise 10,000 bytes but only send 64 bytes before dropping connection.
                        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nContent-Length: 10000\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(&[b'a'; 64]).await;
                        let _ = stream.shutdown().await;
                    }
                }
            });
        }
    });

    let dir = TempDir::new().unwrap();
    let out_file = dir.path().join("broken.csv");

    let assert = dfs_bin()
        .env(ENV_DFS_TOKEN, "paid-token")
        .args([
            "--api-url",
            &base_url,
            "--json",
            "datasets",
            "export",
            "startup-directories",
            "--format",
            "csv",
            "-o",
            out_file.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .code(EXIT_NETWORK)
        .stdout(predicate::str::is_empty());

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    let err_json: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(err_json["error"]["code"], "interrupted_download");
    assert!(
        !out_file.exists(),
        "partial export file must not remain at destination"
    );
}

#[test]
fn login_refuses_to_prompt_in_non_interactive_mode() {
    dfs_bin()
        .args(["--no-input", "login"])
        .assert()
        .failure()
        .code(EXIT_AUTH_FLOW)
        .stderr(predicate::str::contains("non-interactive mode"));

    dfs_bin()
        .env("DFS_NO_INPUT", "1")
        .args(["login"])
        .assert()
        .failure()
        .code(EXIT_AUTH_FLOW)
        .stderr(predicate::str::contains("non-interactive mode"));
}

#[test]
fn remote_http_api_url_is_rejected() {
    dfs_bin()
        .env(ENV_DFS_TOKEN, "secret-token")
        .args([
            "--api-url",
            "http://api.example.com",
            "--json",
            "datasets",
            "list",
        ])
        .assert()
        .failure()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("insecure HTTP"));
}

#[test]
fn json_mode_formats_cli_usage_errors_as_json() {
    let assert = dfs_bin()
        .args([
            "--json",
            "directories",
            "search",
            "mac-app-directories",
            "--verified-after",
            "not-a-date",
        ])
        .assert()
        .failure()
        .code(2)
        .stdout(predicate::str::is_empty());

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    let err_json: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(err_json["error"]["code"], "invalid_filter");
    assert_eq!(err_json["error"]["exit_code"], 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oauth_pkce_login_and_logout_roundtrip() {
    let expected_challenge = Arc::new(tokio::sync::Mutex::new(String::new()));
    let challenge_for_server = expected_challenge.clone();

    let base_url = spawn_mock_server(move |req, mut stream| {
        let challenge_lock = challenge_for_server.clone();
        async move {
            if req.method == "POST" && req.target == "/oauth/token" {
                let form_str = String::from_utf8_lossy(&req.body);
                let params: HashMap<String, String> =
                    url::form_urlencoded::parse(form_str.as_bytes())
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();

                let verifier = params.get("code_verifier").cloned().unwrap_or_default();
                let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                let expected = challenge_lock.lock().await.clone();

                if computed == expected
                    && params.get("code").map(String::as_str) == Some("auth-code-42")
                {
                    send_json(
                        &mut stream,
                        "200 OK",
                        &[],
                        &serde_json::json!({
                            "access_token": "pkce-issued-access-token",
                            "token_type": "Bearer",
                            "expires_in": 3600
                        }),
                    )
                    .await;
                } else {
                    send_json(
                        &mut stream,
                        "400 Bad Request",
                        &[],
                        &serde_json::json!({
                            "error": "invalid_grant",
                            "error_description": "PKCE verification failed"
                        }),
                    )
                    .await;
                }
            } else if req.method == "GET" && req.target == "/v1/datasets" {
                if req.headers.get("authorization").map(String::as_str)
                    == Some("Bearer pkce-issued-access-token")
                {
                    send_json(
                        &mut stream,
                        "200 OK",
                        &[],
                        &serde_json::json!({ "datasets": [] }),
                    )
                    .await;
                } else {
                    send_json(
                        &mut stream,
                        "401 Unauthorized",
                        &[],
                        &serde_json::json!({ "error": "unauthorized", "message": "bad token" }),
                    )
                    .await;
                }
            }
        }
    })
    .await;

    let dir = TempDir::new().unwrap();
    let creds_path = dir.path().join("creds.json");
    let bin_path = assert_cmd::cargo::cargo_bin("dfs");

    let mut child = StdCommand::new(bin_path)
        .env_remove(ENV_DFS_TOKEN)
        .env_remove("DATAFORSTARTUPS_TOKEN")
        .env(ENV_CREDENTIALS_FILE, &creds_path)
        .args([
            "--api-url",
            &base_url,
            "--json",
            "login",
            "--no-browser",
            "--auth-url",
            &format!("{base_url}/oauth/authorize"),
            "--token-url",
            &format!("{base_url}/oauth/token"),
            "--callback-timeout",
            "15",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Read stderr until the authorization URL is printed.
    let stderr = child.stderr.take().unwrap();
    let mut reader = BufReader::new(stderr);
    let mut auth_url_line = String::new();
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap() > 0 {
        if line.trim().starts_with("http://") {
            auth_url_line = line.trim().to_string();
            break;
        }
        line.clear();
    }
    assert!(!auth_url_line.is_empty(), "expected auth URL on stderr");

    let parsed = Url::parse(&auth_url_line).unwrap();
    let q: HashMap<String, String> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(
        q.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    let challenge = q.get("code_challenge").unwrap().clone();
    *expected_challenge.lock().await = challenge;

    let redirect_uri = q.get("redirect_uri").unwrap();
    let state = q.get("state").unwrap();
    let callback_url = format!("{redirect_uri}?code=auth-code-42&state={state}");

    let cb_resp = reqwest::get(&callback_url).await.unwrap();
    assert!(cb_resp.status().is_success());

    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "login failed: {:?}", output);
    let login_json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(login_json["authenticated"], true);

    // Stored credentials now authenticate API calls
    dfs_bin()
        .env_remove(ENV_DFS_TOKEN)
        .env_remove("DATAFORSTARTUPS_TOKEN")
        .env(ENV_CREDENTIALS_FILE, &creds_path)
        .args(["--api-url", &base_url, "--json", "datasets", "list"])
        .assert()
        .success();

    // Logout removes stored credentials
    dfs_bin()
        .env(ENV_CREDENTIALS_FILE, &creds_path)
        .args(["--json", "logout"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"logged_out\":true"));

    // Subsequent call without DFS_TOKEN fails with 401 exit code
    dfs_bin()
        .env_remove(ENV_DFS_TOKEN)
        .env_remove("DATAFORSTARTUPS_TOKEN")
        .env(ENV_CREDENTIALS_FILE, &creds_path)
        .args(["--api-url", &base_url, "datasets", "list"])
        .assert()
        .failure()
        .code(EXIT_UNAUTHORIZED);
}

/// Three pages of 100 rows, then `status` with `body` for every other call.
async fn spawn_three_pages_then(
    status: &'static str,
    headers: &'static [(&'static str, &'static str)],
    body: serde_json::Value,
) -> String {
    spawn_mock_server(move |req, mut stream| {
        let body = body.clone();
        async move {
            let sent: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
            let page = match sent["cursor"].as_str() {
                None => 0,
                Some("page-1") => 1,
                Some("page-2") => 2,
                _ => return send_json(&mut stream, status, headers, &body).await,
            };
            let rows: Vec<_> = (page * 100..page * 100 + 100)
                .map(|n| {
                    serde_json::json!({
                        "provider": format!("provider-{n:03}"),
                        "program": "Credits",
                        "url": "https://example.com",
                        "value_usd": 0.1,
                        "a_new_field": n
                    })
                })
                .collect();
            let answer = serde_json::json!({
                "rows": rows,
                "next_cursor": format!("page-{}", page + 1),
                "preview_limited": false
            });
            send_json(&mut stream, "200 OK", &[], &answer).await;
        }
    })
    .await
}

fn query_all(base_url: &str, extra: &[&str]) -> std::process::Output {
    dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args(["--api-url", base_url, "--max-retries", "0"])
        .args(["datasets", "query", "startup-credits"])
        .args(["--limit", "100", "--all"])
        .args(extra)
        .output()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_already_fetched_survive_the_end_of_the_month() {
    let base_url = spawn_three_pages_then(
        "402 Payment Required",
        &[],
        serde_json::json!({
            "error": "row_limit_reached",
            "message": "You used the 300 rows of this month.",
            "checkout_url": "https://app.dataforstartups.io/billing",
            "resets_at": "2027-01-01T00:00:00.000Z"
        }),
    )
    .await;

    let table = query_all(&base_url, &[]);
    assert_eq!(table.status.code(), Some(EXIT_PAYMENT_REQUIRED));
    let stdout = String::from_utf8(table.stdout).unwrap();
    assert_eq!(stdout.matches("provider-").count(), 300);
    assert_eq!(stdout.matches("PROVIDER").count(), 1);
    let stderr = String::from_utf8(table.stderr).unwrap();
    for part in [
        "You used the 300 rows of this month.",
        "https://app.dataforstartups.io/billing",
        "2027-01-01T00:00:00.000Z",
        "--cursor page-3",
    ] {
        assert!(stderr.contains(part), "{part} is missing in: {stderr}");
    }

    let json = query_all(&base_url, &["--json"]);
    assert_eq!(json.status.code(), Some(EXIT_PAYMENT_REQUIRED));
    let document: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let rows = document["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 300);
    assert_eq!(rows[299]["a_new_field"], 299);
    assert_eq!(rows[299]["value_usd"], 0.1);
    assert_eq!(document["next_cursor"], "page-3");
    assert_eq!(document["preview_limited"], false);
    let error: serde_json::Value = serde_json::from_slice(&json.stderr).unwrap();
    assert_eq!(error["error"]["code"], "row_limit_reached");
    assert_eq!(
        error["error"]["checkout_url"],
        "https://app.dataforstartups.io/billing"
    );
    assert_eq!(error["error"]["resets_at"], "2027-01-01T00:00:00.000Z");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_already_fetched_survive_a_rate_limit() {
    let base_url = spawn_three_pages_then(
        "429 Too Many Requests",
        &[("Retry-After", "60")],
        serde_json::json!({ "error": "rate_limited", "message": "Too many requests." }),
    )
    .await;

    let output = query_all(&base_url, &["--json"]);
    assert_eq!(output.status.code(), Some(EXIT_RATE_LIMITED));
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["rows"].as_array().unwrap().len(), 300);
    assert_eq!(document["next_cursor"], "page-3");
    let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["retry_after_secs"], 60);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_query_is_sent_again_after_a_rate_limit() {
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    let base_url = spawn_mock_server(move |_req, mut stream| {
        let first = seen.fetch_add(1, Ordering::SeqCst) == 0;
        async move {
            if first {
                let body = serde_json::json!({ "error": "rate_limited", "message": "Wait." });
                let headers = [("Retry-After", "0")];
                send_json(&mut stream, "429 Too Many Requests", &headers, &body).await;
            } else {
                let body = serde_json::json!({ "rows": [{ "id": "a" }], "next_cursor": null });
                send_json(&mut stream, "200 OK", &[], &body).await;
            }
        }
    })
    .await;

    dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args(["--api-url", &base_url, "datasets", "query", "oss-perks"])
        .assert()
        .success();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scope_and_unknown_errors_keep_their_code() {
    let base_url = spawn_mock_server(|req, mut stream| async move {
        let (status, body) = if req.target.ends_with("/export") {
            (
                "403 Forbidden",
                serde_json::json!({
                    "error": "insufficient_scope",
                    "message": "This token does not grant the datasets:export scope."
                }),
            )
        } else {
            (
                "402 Payment Required",
                serde_json::json!({
                    "error": "a_new_code",
                    "message": "Something new.",
                    "checkout_url": "https://example.com/pay",
                    "resets_at": "2027-01-01T00:00:00.000Z"
                }),
            )
        };
        send_json(&mut stream, status, &[], &body).await;
    })
    .await;
    let run = |args: &[&str]| {
        dfs_bin()
            .env(ENV_DFS_TOKEN, "valid-token")
            .args(["--api-url", &base_url])
            .args(args)
            .output()
            .unwrap()
    };

    let human = run(&["datasets", "export", "oss-perks"]);
    assert_eq!(human.status.code(), Some(EXIT_UNAUTHORIZED));
    assert!(String::from_utf8_lossy(&human.stderr).contains("run `dfs login` again"));
    let json = run(&["--json", "datasets", "export", "oss-perks"]);
    let error: serde_json::Value = serde_json::from_slice(&json.stderr).unwrap();
    assert_eq!(error["error"]["code"], "insufficient_scope");

    let unknown = run(&["--json", "datasets", "query", "oss-perks"]);
    assert_eq!(unknown.status.code(), Some(EXIT_PAYMENT_REQUIRED));
    assert!(unknown.stdout.is_empty());
    let error: serde_json::Value = serde_json::from_slice(&unknown.stderr).unwrap();
    assert_eq!(error["error"]["code"], "a_new_code");
    assert_eq!(error["error"]["checkout_url"], "https://example.com/pay");
    assert_eq!(error["error"]["resets_at"], "2027-01-01T00:00:00.000Z");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn filters_are_sent_with_the_types_of_the_api() {
    let bodies = Arc::new(tokio::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let seen = bodies.clone();
    let base_url = spawn_mock_server(move |req, mut stream| {
        let seen = seen.clone();
        async move {
            seen.lock()
                .await
                .push(serde_json::from_slice(&req.body).unwrap());
            let (status, body) = if req.target.ends_with("/export") {
                (
                    "402 Payment Required",
                    serde_json::json!({ "error": "payment_required", "message": "No." }),
                )
            } else {
                (
                    "200 OK",
                    serde_json::json!({
                        "rows": [{ "id": "1", "headline": "New\u{1b}[31m\nthing", "post_url": "https://example.com/1" }],
                        "next_cursor": null
                    }),
                )
            };
            send_json(&mut stream, status, &[], &body).await;
        }
    })
    .await;
    let run = |args: &[&str]| {
        dfs_bin()
            .env(ENV_DFS_TOKEN, "valid-token")
            .args(["--api-url", &base_url])
            .args(args)
            .output()
            .unwrap()
    };

    let unknown = run(&[
        "datasets",
        "query",
        "a-new-dataset",
        "--filter",
        "brand=1000",
        "--filter",
        "min_likes=5",
        "--filter",
        "has_video=false",
        "--sort",
        "a_new_sort",
    ]);
    let stdout = String::from_utf8(unknown.stdout).unwrap();
    assert!(stdout.contains("HEADLINE"), "{stdout}");
    assert!(stdout.contains("https://example.com/1"), "{stdout}");
    assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
    run(&[
        "directories",
        "search",
        "startup-directories",
        "--category",
        "launch platform",
        "--min-domain-rating",
        "50",
        "--min-monthly-visits",
        "1000",
        "--submit-via",
        "pull_request",
        "--sort",
        "domain_rating",
    ]);
    run(&[
        "datasets",
        "export",
        "founder-posts",
        "--format",
        "json",
        "--filter",
        "format=video",
        "--filter",
        "min_vs_usual=2.5",
    ]);

    let bodies = bodies.lock().await;
    assert_eq!(
        bodies[0],
        serde_json::json!({
            "filters": { "brand": "1000", "min_likes": 5, "has_video": false },
            "sort": "a_new_sort",
            "limit": 25
        })
    );
    assert_eq!(
        bodies[1],
        serde_json::json!({
            "filters": {
                "category": "launch platform",
                "min_domain_rating": 50,
                "min_monthly_visits": 1000,
                "submit_via": "pull_request"
            },
            "sort": "domain_rating",
            "limit": 25
        })
    );
    assert_eq!(
        bodies[2],
        serde_json::json!({
            "format": "json",
            "filters": { "format": "video", "min_vs_usual": 2.5 }
        })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn directories_search_refuses_other_datasets_before_rows_are_counted() {
    let base_url = spawn_mock_server(|req, mut stream| async move {
        assert_eq!(req.method, "GET", "no query may be sent");
        let body = serde_json::json!({
            "dataset": "startup-credits", "schema_family": "perk", "access": "free", "fields": []
        });
        send_json(&mut stream, "200 OK", &[], &body).await;
    })
    .await;

    dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args(["--api-url", &base_url])
        .args(["directories", "search", "startup-credits"])
        .assert()
        .code(EXIT_USAGE)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "dfs datasets query startup-credits",
        ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_requests_advertise_gzip_and_brotli_encoding() {
    let seen_accept_encoding = Arc::new(tokio::sync::Mutex::new(None::<String>));
    let seen_clone = Arc::clone(&seen_accept_encoding);

    let base_url = spawn_mock_server(move |req, mut stream| {
        let seen_clone = Arc::clone(&seen_clone);
        async move {
            let enc = req.headers.get("accept-encoding").cloned();
            *seen_clone.lock().await = enc;
            send_json(
                &mut stream,
                "200 OK",
                &[],
                &serde_json::json!({ "datasets": [] }),
            )
            .await;
        }
    })
    .await;

    dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args(["--api-url", &base_url, "--json", "datasets", "list"])
        .assert()
        .success();

    let header = seen_accept_encoding
        .lock()
        .await
        .clone()
        .expect("expected Accept-Encoding header");
    assert!(
        header.contains("gzip"),
        "expected gzip in Accept-Encoding, got: {header}"
    );
    assert!(
        header.contains("br"),
        "expected br in Accept-Encoding, got: {header}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn url_only_rejects_chunked_direct_json_export_without_buffering() {
    let base_url = spawn_mock_server(|_req, mut stream| async move {
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(headers.as_bytes()).await;
        let first_chunk = b"[{\"id\":\"row-1\"}";
        let _ = stream
            .write_all(format!("{:x}\r\n", first_chunk.len()).as_bytes())
            .await;
        let _ = stream.write_all(first_chunk).await;
        let _ = stream.write_all(b"\r\n0\r\n\r\n").await;
    })
    .await;

    dfs_bin()
        .env(ENV_DFS_TOKEN, "valid-token")
        .args([
            "--api-url",
            &base_url,
            "datasets",
            "export",
            "startup-directories",
            "--format",
            "json",
            "--url-only",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "server streamed export directly instead of returning a download URL",
        ));
}
