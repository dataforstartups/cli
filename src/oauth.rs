use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use reqwest::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::cli::LoginArgs;
use crate::contract::{DEFAULT_OAUTH_AUTHORIZE_URL, DEFAULT_OAUTH_TOKEN_URL};
use crate::credentials::{now_unix_secs, CredentialStore, StoredCredentials};
use crate::error::CliError;

#[derive(Debug, Deserialize)]
struct OAuthMetadata {
    authorization_endpoint: Option<String>,
    token_endpoint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TokenErrorResponse {
    error: Option<String>,
    error_description: Option<String>,
}

pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
}

pub fn generate_pkce() -> PkcePair {
    let mut random_bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut random_bytes);
    let verifier = URL_SAFE_NO_PAD.encode(random_bytes);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    PkcePair {
        verifier,
        challenge,
    }
}

pub fn generate_state() -> String {
    let mut random_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut random_bytes);
    URL_SAFE_NO_PAD.encode(random_bytes)
}

async fn resolve_oauth_endpoints(
    http: &Client,
    api_url: &str,
    args: &LoginArgs,
) -> (String, String) {
    if let (Some(auth), Some(token)) = (&args.auth_url, &args.token_url) {
        return (auth.clone(), token.clone());
    }

    let mut discovered_auth = None;
    let mut discovered_token = None;

    let discovery_url = format!(
        "{}/.well-known/oauth-authorization-server",
        api_url.trim_end_matches('/')
    );
    if let Ok(resp) = http
        .get(&discovery_url)
        .timeout(Duration::from_secs(5))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(meta) = resp.json::<OAuthMetadata>().await {
                discovered_auth = meta.authorization_endpoint;
                discovered_token = meta.token_endpoint;
            }
        }
    }

    let auth_url = args
        .auth_url
        .clone()
        .or(discovered_auth)
        .unwrap_or_else(|| DEFAULT_OAUTH_AUTHORIZE_URL.to_string());
    let token_url = args
        .token_url
        .clone()
        .or(discovered_token)
        .unwrap_or_else(|| DEFAULT_OAUTH_TOKEN_URL.to_string());

    (auth_url, token_url)
}

pub async fn run_login(
    http: &Client,
    api_url: &str,
    args: &LoginArgs,
    non_interactive: bool,
    store: &dyn CredentialStore,
    stderr: &mut impl Write,
) -> Result<StoredCredentials, CliError> {
    if non_interactive {
        return Err(CliError::NonInteractive {
            message: "browser login cannot run in non-interactive mode; set DFS_TOKEN instead"
                .to_string(),
        });
    }

    let (auth_endpoint, token_endpoint) = resolve_oauth_endpoints(http, api_url, args).await;
    let pkce = generate_pkce();
    let state = generate_state();

    let listener = TcpListener::bind(("127.0.0.1", args.callback_port))
        .await
        .map_err(|e| CliError::AuthFlow {
            message: format!("failed to bind local OAuth callback listener: {e}"),
        })?;
    let local_addr = listener.local_addr().map_err(|e| CliError::AuthFlow {
        message: format!("failed to determine local callback port: {e}"),
    })?;
    let redirect_uri = format!("http://127.0.0.1:{}/callback", local_addr.port());

    let mut auth_url = Url::parse(&auth_endpoint).map_err(|e| CliError::AuthFlow {
        message: format!("invalid OAuth authorization URL '{auth_endpoint}': {e}"),
    })?;
    auth_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &args.client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", &args.scope)
        .append_pair("state", &state)
        .append_pair("code_challenge", &pkce.challenge)
        .append_pair("code_challenge_method", "S256");

    writeln!(
        stderr,
        "Open this URL in your browser to sign in:\n{}",
        auth_url
    )?;
    stderr.flush()?;

    if !args.no_browser {
        if let Err(e) = open::that_detached(auth_url.as_str()) {
            writeln!(
                stderr,
                "warning: could not launch browser automatically ({e}); open the URL above manually."
            )?;
        }
    }

    let code = await_callback(
        listener,
        &state,
        Duration::from_secs(args.callback_timeout.max(1)),
    )
    .await?;

    let token_resp = http
        .post(&token_endpoint)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("client_id", args.client_id.as_str()),
            ("code_verifier", pkce.verifier.as_str()),
        ])
        .send()
        .await
        .map_err(|e| CliError::Network {
            message: format!("failed to contact OAuth token endpoint: {e}"),
        })?;

    if !token_resp.status().is_success() {
        let status = token_resp.status().as_u16();
        let body = token_resp.text().await.unwrap_or_default();
        let detail = serde_json::from_str::<TokenErrorResponse>(&body)
            .ok()
            .and_then(|err| err.error_description.or(err.error))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(CliError::AuthFlow {
            message: format!("token exchange failed: {detail}"),
        });
    }

    let parsed: TokenResponse = token_resp.json().await.map_err(|e| CliError::AuthFlow {
        message: format!("invalid token response from OAuth server: {e}"),
    })?;

    let expires_at = parsed
        .expires_in
        .map(|secs| now_unix_secs().saturating_add(secs));
    let creds = StoredCredentials {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token,
        expires_at,
    };

    store.set(&creds)?;
    Ok(creds)
}

async fn await_callback(
    listener: TcpListener,
    expected_state: &str,
    timeout: Duration,
) -> Result<String, CliError> {
    let accept_result = tokio::time::timeout(timeout, listener.accept()).await;
    let (mut stream, _) = match accept_result {
        Ok(Ok(conn)) => conn,
        Ok(Err(e)) => {
            return Err(CliError::AuthFlow {
                message: format!("failed to accept OAuth callback: {e}"),
            });
        }
        Err(_) => {
            return Err(CliError::AuthFlow {
                message: "timed out waiting for OAuth browser callback".to_string(),
            });
        }
    };

    let mut buf = [0u8; 4096];
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| CliError::AuthFlow {
            message: format!("failed to read OAuth callback request: {e}"),
        })?;

    let request = String::from_utf8_lossy(&buf[..n]);
    let request_line = request.lines().next().unwrap_or("");
    let path_and_query = request_line.split_whitespace().nth(1).unwrap_or("/");
    let dummy_url = Url::parse(&format!("http://127.0.0.1{path_and_query}")).map_err(|e| {
        CliError::AuthFlow {
            message: format!("malformed OAuth callback URL: {e}"),
        }
    })?;

    let params: HashMap<String, String> = dummy_url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    if let Some(err) = params.get("error") {
        let desc = params
            .get("error_description")
            .cloned()
            .unwrap_or_else(|| err.clone());
        let _ = write_html_response(
            &mut stream,
            "400 Bad Request",
            "Authentication failed. You may close this window.",
        )
        .await;
        return Err(CliError::AuthFlow {
            message: format!("OAuth provider returned error: {desc}"),
        });
    }

    let returned_state = params.get("state").map(String::as_str).unwrap_or("");
    if returned_state != expected_state {
        let _ = write_html_response(
            &mut stream,
            "400 Bad Request",
            "State mismatch. Please retry `dfs login`.",
        )
        .await;
        return Err(CliError::AuthFlow {
            message: "OAuth state mismatch; aborting login".to_string(),
        });
    }

    let code = match params.get("code") {
        Some(c) if !c.is_empty() => c.clone(),
        _ => {
            let _ = write_html_response(
                &mut stream,
                "400 Bad Request",
                "Missing authorization code.",
            )
            .await;
            return Err(CliError::AuthFlow {
                message: "OAuth callback did not include an authorization code".to_string(),
            });
        }
    };

    let _ = write_html_response(
        &mut stream,
        "200 OK",
        "Authentication complete. You may close this window and return to your terminal.",
    )
    .await;

    Ok(code)
}

async fn write_html_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    message: &str,
) -> std::io::Result<()> {
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>DataForStartups CLI</title></head><body><p>{message}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}
