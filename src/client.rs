use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use futures_util::StreamExt;
use rand::RngCore;
use reqwest::header::{
    HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_TYPE, RETRY_AFTER,
};
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt, BufWriter};
use url::Url;

use crate::cli::{ExportArgs, ExportFormat, FilterArgs, SearchArgs};
use crate::error::CliError;
use crate::output::{
    DatasetSchema, DatasetSummary, DirectorySearchResponse, ExportFileResult, ExportLink,
};

const USER_AGENT: &str = concat!("dfs/", env!("CARGO_PKG_VERSION"));
const MAX_RETRY_AFTER_SECS: u64 = 60;
const STREAM_WRITE_BUF_CAPACITY: usize = 256 * 1024;

#[derive(Debug, Deserialize)]
struct ApiErrorWrapper {
    error: Option<ApiErrorPayload>,
    code: Option<String>,
    message: Option<String>,
    checkout_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiErrorPayload {
    code: Option<String>,
    message: Option<String>,
    checkout_url: Option<String>,
}

#[derive(Debug, Serialize)]
struct ExportRequestBody<'a> {
    format: ExportFormat,
    #[serde(skip_serializing_if = "Option::is_none")]
    filters: Option<&'a FilterArgs>,
}

pub enum ExportResult {
    Link(ExportLink),
    StreamedToStdout { bytes_written: u64 },
    StreamedToFile(ExportFileResult),
}

pub struct DfsClient {
    http: Client,
    base_url: Url,
    auth_header: HeaderValue,
    max_retries: u32,
    request_timeout: Duration,
}

impl DfsClient {
    pub fn new(
        base_url: &str,
        token: String,
        timeout_secs: u64,
        max_retries: u32,
    ) -> Result<Self, CliError> {
        let base_url = Url::parse(base_url).map_err(|e| CliError::InvalidFilter {
            message: format!("invalid --api-url '{base_url}': {e}"),
        })?;
        ensure_secure_api_url(&base_url)?;

        let mut auth_header = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
            CliError::Unauthorized {
                message: "access token contains invalid header characters".to_string(),
            }
        })?;
        auth_header.set_sensitive(true);

        // Single shared HTTP client with TLS + connection pooling; per-request timeouts are
        // applied individually so streaming export bodies are not capped by total request time.
        let http = Client::builder()
            .user_agent(USER_AGENT)
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(timeout_secs.clamp(1, 15)))
            .build()
            .map_err(|e| CliError::Network {
                message: format!("failed to initialize HTTP client: {e}"),
            })?;

        let request_timeout = Duration::from_secs(timeout_secs.max(1));

        Ok(Self {
            http,
            base_url,
            auth_header,
            max_retries,
            request_timeout,
        })
    }

    fn endpoint(&self, segments: &[&str]) -> Result<Url, CliError> {
        let mut url = self.base_url.clone();
        {
            let mut path_segments = url.path_segments_mut().map_err(|_| CliError::Network {
                message: "API base URL cannot be a base".to_string(),
            })?;
            path_segments.pop_if_empty();
            for seg in segments {
                path_segments.push(seg);
            }
        }
        Ok(url)
    }

    /// Executes a safe idempotent GET request with `Retry-After` handling on HTTP 429.
    async fn get_with_retry(
        &self,
        url: Url,
        stderr: &mut impl Write,
    ) -> Result<Response, CliError> {
        let mut attempt: u32 = 0;
        loop {
            let resp = self
                .http
                .get(url.clone())
                .timeout(self.request_timeout)
                .header(AUTHORIZATION, self.auth_header.clone())
                .send()
                .await
                .map_err(|e| CliError::Network {
                    message: sanitize_reqwest_error(e),
                })?;

            if resp.status() == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = parse_retry_after(resp.headers());
                if attempt < self.max_retries {
                    attempt += 1;
                    let delay_secs = retry_after.unwrap_or(1).min(MAX_RETRY_AFTER_SECS);
                    let _ = writeln!(
                        stderr,
                        "rate limited (HTTP 429); retrying in {delay_secs}s (attempt {attempt}/{})",
                        self.max_retries
                    );
                    if delay_secs > 0 {
                        tokio::time::sleep(Duration::from_secs(delay_secs)).await;
                    }
                    continue;
                }
                return Err(parse_api_error(resp).await);
            }

            if !resp.status().is_success() {
                return Err(parse_api_error(resp).await);
            }

            return Ok(resp);
        }
    }

    pub async fn list_datasets(
        &self,
        stderr: &mut impl Write,
    ) -> Result<Vec<DatasetSummary>, CliError> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum DatasetsResponse {
            Array(Vec<DatasetSummary>),
            Wrapped { datasets: Vec<DatasetSummary> },
        }

        let url = self.endpoint(&["v1", "datasets"])?;
        let resp = self.get_with_retry(url, stderr).await?;
        let parsed = resp
            .json::<DatasetsResponse>()
            .await
            .map_err(|e| CliError::Network {
                message: format!("failed to decode datasets response: {e}"),
            })?;
        Ok(match parsed {
            DatasetsResponse::Array(items) => items,
            DatasetsResponse::Wrapped { datasets } => datasets,
        })
    }

    pub async fn describe_dataset(
        &self,
        dataset: &str,
        stderr: &mut impl Write,
    ) -> Result<DatasetSchema, CliError> {
        let url = self.endpoint(&["v1", "datasets", dataset])?;
        let resp = self.get_with_retry(url, stderr).await?;
        resp.json::<DatasetSchema>()
            .await
            .map_err(|e| CliError::Network {
                message: format!("failed to decode dataset schema response: {e}"),
            })
    }

    pub async fn search_directories(
        &self,
        args: &SearchArgs,
        stderr: &mut impl Write,
    ) -> Result<DirectorySearchResponse, CliError> {
        let mut cursor = args.cursor.clone();
        let mut all_rows = Vec::with_capacity(args.limit as usize);
        let mut last_next_cursor;

        let base_search_url = self.endpoint(&["v1", "datasets", &args.dataset, "directories"])?;
        let filter_pairs = args.filters.to_query_pairs();
        let limit_str = args.limit.to_string();

        loop {
            let mut url = base_search_url.clone();
            {
                let mut pairs = url.query_pairs_mut();
                for (k, v) in &filter_pairs {
                    pairs.append_pair(k, v);
                }
                if let Some(sort) = args.sort {
                    pairs.append_pair("sort", sort.as_str());
                }
                pairs.append_pair("limit", &limit_str);
                if let Some(ref c) = cursor {
                    pairs.append_pair("cursor", c);
                }
            }

            let resp = self.get_with_retry(url, stderr).await?;
            let page =
                resp.json::<DirectorySearchResponse>()
                    .await
                    .map_err(|e| CliError::Network {
                        message: format!("failed to decode directory search response: {e}"),
                    })?;

            all_rows.extend(page.rows);
            last_next_cursor = page.next_cursor;

            if !args.all {
                break;
            }
            match &last_next_cursor {
                Some(next) if Some(next) != cursor.as_ref() => {
                    cursor = Some(next.clone());
                }
                _ => break,
            }
        }

        Ok(DirectorySearchResponse {
            rows: all_rows,
            next_cursor: if args.all { None } else { last_next_cursor },
        })
    }

    /// Exports a dataset. Does NOT automatically retry export creation (non-idempotent POST).
    /// Streams the resulting file without buffering the full dataset in memory.
    pub async fn export_dataset(&self, args: &ExportArgs) -> Result<ExportResult, CliError> {
        let url = self.endpoint(&["v1", "datasets", &args.dataset, "export"])?;
        let body = ExportRequestBody {
            format: args.format,
            filters: if args.filters.is_empty() {
                None
            } else {
                Some(&args.filters)
            },
        };

        let resp = tokio::time::timeout(
            self.request_timeout,
            self.http
                .post(url)
                .header(AUTHORIZATION, self.auth_header.clone())
                .json(&body)
                .send(),
        )
        .await
        .map_err(|_| CliError::Network {
            message: format!(
                "timed out after {}s waiting for export response headers",
                self.request_timeout.as_secs()
            ),
        })?
        .map_err(|e| CliError::Network {
            message: sanitize_reqwest_error(e),
        })?;

        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }

        let is_direct_attachment = resp.headers().contains_key(CONTENT_DISPOSITION);
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        let is_json = content_type.contains("application/json");
        let content_len = resp.content_length();

        // If the response is a signed download URL JSON object (`{ "url", "expires_at" }`),
        // either return it (--url-only) or stream-download from the returned URL.
        if is_json && !is_direct_attachment && content_len.map(|n| n <= 65_536).unwrap_or(true) {
            // Peek leading chunks (skipping whitespace-only chunks) to distinguish
            // `{ "url", "expires_at" }` from a direct streamed JSON array `[...]`.
            let expected_bytes = resp.content_length();
            let mut stream = resp.bytes_stream();
            let mut prefix_buf = Vec::new();
            let mut first_non_ws = None;

            while prefix_buf.len() <= 65_536 {
                match stream.next().await {
                    Some(Ok(chunk)) => {
                        if first_non_ws.is_none() {
                            first_non_ws = chunk.iter().copied().find(|b| !b.is_ascii_whitespace());
                        }
                        prefix_buf.extend_from_slice(&chunk);
                        if first_non_ws.is_some() {
                            break;
                        }
                    }
                    Some(Err(e)) => {
                        return Err(CliError::InterruptedDownload {
                            bytes_written: prefix_buf.len() as u64,
                            expected_bytes,
                            reason: sanitize_reqwest_error(e),
                        });
                    }
                    None => break,
                }
            }

            if first_non_ws == Some(b'{') {
                while prefix_buf.len() <= 65_536 {
                    match stream.next().await {
                        Some(Ok(chunk)) => prefix_buf.extend_from_slice(&chunk),
                        Some(Err(e)) => {
                            return Err(CliError::InterruptedDownload {
                                bytes_written: prefix_buf.len() as u64,
                                expected_bytes,
                                reason: sanitize_reqwest_error(e),
                            });
                        }
                        None => break,
                    }
                }

                if prefix_buf.len() <= 65_536 {
                    if let Ok(link) = serde_json::from_slice::<ExportLink>(&prefix_buf) {
                        if args.url_only {
                            return Ok(ExportResult::Link(link));
                        }
                        return self.download_signed_export(args, &link).await;
                    }
                }
            }

            if args.url_only {
                return Err(CliError::Api {
                    status: 200,
                    message: "server streamed export directly instead of returning a download URL"
                        .to_string(),
                });
            }

            return stream_prefixed_to_destination(args, &prefix_buf, stream, expected_bytes).await;
        }

        if args.url_only {
            return Err(CliError::Api {
                status: 200,
                message: "server streamed export directly instead of returning a download URL"
                    .to_string(),
            });
        }

        let expected_bytes = resp.content_length();
        stream_prefixed_to_destination(args, &[], resp.bytes_stream(), expected_bytes).await
    }

    async fn download_signed_export(
        &self,
        args: &ExportArgs,
        link: &ExportLink,
    ) -> Result<ExportResult, CliError> {
        let download_url = Url::parse(&link.url).map_err(|e| CliError::Network {
            message: format!("server returned invalid export download URL: {e}"),
        })?;

        let mut req = self.http.get(download_url.clone());
        // Only attach bearer token if the download URL has the exact same origin as the API;
        // never leak API credentials to third-party object storage hosts.
        if same_origin(&self.base_url, &download_url) {
            req = req.header(AUTHORIZATION, self.auth_header.clone());
        }

        let resp = tokio::time::timeout(self.request_timeout, req.send())
            .await
            .map_err(|_| CliError::Network {
                message: format!(
                    "timed out after {}s waiting for export download headers",
                    self.request_timeout.as_secs()
                ),
            })?
            .map_err(|e| CliError::Network {
                message: sanitize_reqwest_error(e),
            })?;

        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }

        let expected_bytes = resp.content_length();
        stream_prefixed_to_destination(args, &[], resp.bytes_stream(), expected_bytes).await
    }
}

fn ensure_secure_api_url(url: &Url) -> Result<(), CliError> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if is_loopback_host(url) => Ok(()),
        "http" => Err(CliError::InvalidFilter {
            message: format!(
                "refusing to send bearer tokens over insecure HTTP to remote host '{}'; use https://",
                url.host_str().unwrap_or("unknown")
            ),
        }),
        scheme => Err(CliError::InvalidFilter {
            message: format!("unsupported --api-url scheme '{scheme}'; expected https://"),
        }),
    }
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

async fn stream_prefixed_to_destination<S>(
    args: &ExportArgs,
    prefix: &[u8],
    stream: S,
    expected_bytes: Option<u64>,
) -> Result<ExportResult, CliError>
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    let output_target = args.output.as_deref().unwrap_or("-");
    if output_target == "-" {
        let mut stdout = BufWriter::with_capacity(STREAM_WRITE_BUF_CAPACITY, tokio::io::stdout());
        let bytes_written = copy_stream(prefix, stream, expected_bytes, &mut stdout).await?;
        stdout.flush().await?;
        return Ok(ExportResult::StreamedToStdout { bytes_written });
    }

    let dest_path = PathBuf::from(output_target);
    let (tmp_path, file) = create_exclusive_staging_file(&dest_path).await?;

    let result = async {
        let mut writer = BufWriter::with_capacity(STREAM_WRITE_BUF_CAPACITY, file);
        let bytes_written = copy_stream(prefix, stream, expected_bytes, &mut writer).await?;
        writer.flush().await?;
        let file = writer.into_inner();
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(&tmp_path, &dest_path).await?;
        Ok::<u64, CliError>(bytes_written)
    }
    .await;

    match result {
        Ok(bytes_written) => Ok(ExportResult::StreamedToFile(ExportFileResult {
            dataset: args.dataset.clone(),
            format: args.format.as_str().to_string(),
            output: output_target.to_string(),
            bytes_written,
        })),
        Err(err) => {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            Err(err)
        }
    }
}

async fn copy_stream<S, W>(
    prefix: &[u8],
    mut stream: S,
    expected_bytes: Option<u64>,
    writer: &mut W,
) -> Result<u64, CliError>
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut bytes_written: u64 = 0;

    if !prefix.is_empty() {
        writer.write_all(prefix).await?;
        bytes_written += prefix.len() as u64;
    }

    while let Some(item) = stream.next().await {
        let chunk = item.map_err(|e| CliError::InterruptedDownload {
            bytes_written,
            expected_bytes,
            reason: sanitize_reqwest_error(e),
        })?;
        writer.write_all(&chunk).await?;
        bytes_written += chunk.len() as u64;
    }

    if let Some(expected) = expected_bytes {
        if bytes_written < expected {
            return Err(CliError::InterruptedDownload {
                bytes_written,
                expected_bytes: Some(expected),
                reason: "connection closed before Content-Length was received".to_string(),
            });
        }
    }

    Ok(bytes_written)
}

async fn create_exclusive_staging_file(
    dest: &Path,
) -> Result<(PathBuf, tokio::fs::File), CliError> {
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export");

    for _ in 0..16 {
        let mut nonce = [0u8; 8];
        rand::rng().fill_bytes(&mut nonce);
        let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let part_name = format!(".{file_name}.dfs-part-{hex}");
        let candidate = match dest.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(part_name),
            _ => PathBuf::from(part_name),
        };

        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);

        match opts.open(&candidate).await {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(CliError::Io(e)),
        }
    }

    Err(CliError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to create unique export staging file",
    )))
}

pub fn parse_retry_after(headers: &HeaderMap) -> Option<u64> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    if let Ok(when) = httpdate::parse_http_date(raw) {
        let now = SystemTime::now();
        return Some(when.duration_since(now).map(|d| d.as_secs()).unwrap_or(0));
    }
    None
}

async fn parse_api_error(resp: Response) -> CliError {
    let status = resp.status();
    let retry_after = parse_retry_after(resp.headers());
    let body = resp.text().await.unwrap_or_default();

    let parsed = serde_json::from_str::<ApiErrorWrapper>(&body).ok();
    let (code, message, checkout_url) = match parsed {
        Some(wrapper) => {
            if let Some(inner) = wrapper.error {
                (inner.code, inner.message, inner.checkout_url)
            } else {
                (wrapper.code, wrapper.message, wrapper.checkout_url)
            }
        }
        None => (None, None, None),
    };

    let default_msg = status
        .canonical_reason()
        .unwrap_or("request failed")
        .to_string();
    let message = message
        .filter(|m| !m.trim().is_empty())
        .unwrap_or(default_msg);

    match (status, code.as_deref()) {
        (StatusCode::UNAUTHORIZED, _) | (_, Some("unauthorized")) => {
            CliError::Unauthorized { message }
        }
        (StatusCode::PAYMENT_REQUIRED, _) | (_, Some("payment_required")) => {
            CliError::PaymentRequired {
                message,
                checkout_url,
            }
        }
        (StatusCode::NOT_FOUND, _) | (_, Some("not_found")) => CliError::NotFound { message },
        (StatusCode::TOO_MANY_REQUESTS, _) | (_, Some("rate_limited")) => CliError::RateLimited {
            message,
            retry_after_secs: retry_after,
        },
        (StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY, _)
        | (_, Some("invalid_filter")) => CliError::InvalidFilter { message },
        _ => CliError::Api {
            status: status.as_u16(),
            message,
        },
    }
}

fn sanitize_reqwest_error(err: reqwest::Error) -> String {
    // `reqwest::Error` display never prints headers, and stripping query strings prevents
    // leaking signed URL query parameters in diagnostics.
    if let Some(url) = err.url() {
        let mut clean = url.clone();
        clean.set_query(None);
        return format!("{} ({clean})", err.without_url());
    }
    err.to_string()
}
