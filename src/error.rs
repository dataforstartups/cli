use serde::Serialize;
use thiserror::Error;

pub const EXIT_OK: i32 = 0;
pub const EXIT_GENERAL: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_UNAUTHORIZED: i32 = 3;
pub const EXIT_PAYMENT_REQUIRED: i32 = 4;
pub const EXIT_RATE_LIMITED: i32 = 5;
pub const EXIT_NOT_FOUND: i32 = 6;
pub const EXIT_NETWORK: i32 = 7;
pub const EXIT_AUTH_FLOW: i32 = 8;

#[derive(Debug, Error)]
pub enum CliError {
    #[error("unauthorized: {message}")]
    Unauthorized { message: String },

    #[error("insufficient scope: {message}")]
    InsufficientScope { message: String },

    #[error("payment required: {message}")]
    PaymentRequired {
        message: String,
        checkout_url: Option<String>,
        resets_at: Option<String>,
    },

    #[error("row limit reached: {message}")]
    RowLimitReached {
        message: String,
        checkout_url: Option<String>,
        resets_at: Option<String>,
    },

    #[error("not found: {message}")]
    NotFound { message: String },

    #[error("invalid filter: {message}")]
    InvalidFilter { message: String },

    #[error("rate limited: {message}")]
    RateLimited {
        message: String,
        retry_after_secs: Option<u64>,
    },

    #[error("download interrupted after {bytes_written} bytes{}: {reason}", expected_bytes.map(|n| format!(" (expected {n} bytes)")).unwrap_or_default())]
    InterruptedDownload {
        bytes_written: u64,
        expected_bytes: Option<u64>,
        reason: String,
    },

    #[error("network error: {message}")]
    Network { message: String },

    /// Every other answer of the API. `code` is its own, also when this version does not know it.
    #[error("API error (HTTP {status}): {message}")]
    Api {
        status: u16,
        code: Option<String>,
        message: String,
        checkout_url: Option<String>,
        resets_at: Option<String>,
    },

    #[error("authentication flow error: {message}")]
    AuthFlow { message: String },

    #[error("credential store error: {message}")]
    CredentialStore { message: String },

    #[error("non-interactive mode: {message}")]
    NonInteractive { message: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Serialize)]
struct JsonErrorEnvelope<'a> {
    error: JsonErrorBody<'a>,
}

#[derive(Debug, Serialize)]
struct JsonErrorBody<'a> {
    code: &'a str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkout_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resets_at: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes_written: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_bytes: Option<u64>,
    exit_code: i32,
}

impl CliError {
    pub fn exit_code(&self) -> i32 {
        match self {
            CliError::Unauthorized { .. } | CliError::InsufficientScope { .. } => EXIT_UNAUTHORIZED,
            CliError::PaymentRequired { .. } | CliError::RowLimitReached { .. } => {
                EXIT_PAYMENT_REQUIRED
            }
            CliError::RateLimited { .. } => EXIT_RATE_LIMITED,
            CliError::NotFound { .. } => EXIT_NOT_FOUND,
            CliError::InvalidFilter { .. } => EXIT_USAGE,
            CliError::InterruptedDownload { .. } | CliError::Network { .. } => EXIT_NETWORK,
            CliError::AuthFlow { .. }
            | CliError::CredentialStore { .. }
            | CliError::NonInteractive { .. } => EXIT_AUTH_FLOW,
            CliError::Api { status, .. } => match status {
                400 | 422 => EXIT_USAGE,
                401 => EXIT_UNAUTHORIZED,
                402 => EXIT_PAYMENT_REQUIRED,
                404 => EXIT_NOT_FOUND,
                429 => EXIT_RATE_LIMITED,
                _ => EXIT_GENERAL,
            },
            CliError::Io(_) | CliError::Json(_) => EXIT_GENERAL,
        }
    }

    pub fn code(&self) -> &str {
        match self {
            CliError::Unauthorized { .. } => "unauthorized",
            CliError::InsufficientScope { .. } => "insufficient_scope",
            CliError::PaymentRequired { .. } => "payment_required",
            CliError::RowLimitReached { .. } => "row_limit_reached",
            CliError::NotFound { .. } => "not_found",
            CliError::InvalidFilter { .. } => "invalid_filter",
            CliError::RateLimited { .. } => "rate_limited",
            CliError::InterruptedDownload { .. } => "interrupted_download",
            CliError::Network { .. } => "network_error",
            CliError::Api { code, .. } => code.as_deref().unwrap_or("api_error"),
            CliError::AuthFlow { .. } => "auth_flow_error",
            CliError::CredentialStore { .. } => "credential_store_error",
            CliError::NonInteractive { .. } => "non_interactive",
            CliError::Io(_) => "io_error",
            CliError::Json(_) => "json_error",
        }
    }

    pub fn format_stderr(&self, json: bool) -> String {
        let (checkout_url, resets_at) = match self {
            CliError::PaymentRequired {
                checkout_url,
                resets_at,
                ..
            }
            | CliError::RowLimitReached {
                checkout_url,
                resets_at,
                ..
            }
            | CliError::Api {
                checkout_url,
                resets_at,
                ..
            } => (checkout_url.as_deref(), resets_at.as_deref()),
            _ => (None, None),
        };
        let retry_after_secs = match self {
            CliError::RateLimited {
                retry_after_secs, ..
            } => *retry_after_secs,
            _ => None,
        };

        if json {
            let (bytes_written, expected_bytes) = match self {
                CliError::InterruptedDownload {
                    bytes_written,
                    expected_bytes,
                    ..
                } => (Some(*bytes_written), *expected_bytes),
                _ => (None, None),
            };
            let envelope = JsonErrorEnvelope {
                error: JsonErrorBody {
                    code: self.code(),
                    message: self.to_string(),
                    checkout_url,
                    resets_at,
                    retry_after_secs,
                    bytes_written,
                    expected_bytes,
                    exit_code: self.exit_code(),
                },
            };
            return serde_json::to_string(&envelope).unwrap_or_else(|_| format!("error: {self}"));
        }

        let mut out = format!("error: {self}");
        match self {
            CliError::Unauthorized { .. } => {
                out.push_str("\nhint: run `dfs login` or set the DFS_TOKEN environment variable.");
            }
            CliError::InsufficientScope { .. } => {
                out.push_str(
                    "\nhint: run `dfs login` again to get a token with this scope. If DFS_TOKEN is set, it is used instead: replace or unset it.",
                );
            }
            CliError::Api {
                code: Some(code), ..
            } => out.push_str(&format!("\ncode: {code}")),
            _ => {}
        }
        if let Some(secs) = retry_after_secs {
            out.push_str(&format!("\nhint: retry after {secs}s."));
        }
        if let Some(url) = checkout_url {
            out.push_str(&format!("\ncheckout: {url}"));
        }
        if let Some(at) = resets_at {
            out.push_str(&format!("\nresets_at: {at}"));
        }
        out
    }
}
