use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;

use crate::contract::{
    DEFAULT_API_BASE_URL, DEFAULT_OAUTH_CLIENT_ID, OPENAPI_SHA256, OPENAPI_VERSION,
};

fn long_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        let digest = &OPENAPI_SHA256[..OPENAPI_SHA256.len().min(12)];
        format!(
            "{} (openapi {} sha256:{})",
            env!("CARGO_PKG_VERSION"),
            OPENAPI_VERSION,
            digest
        )
    })
}

#[derive(Debug, Parser)]
#[command(
    name = "dfs",
    about = "DataForStartups CLI for dataset discovery, directory search, and streaming exports",
    version = env!("CARGO_PKG_VERSION"),
    long_version = long_version(),
    propagate_version = true
)]
pub struct Cli {
    /// Emit machine-readable JSON to stdout (and structured JSON errors to stderr)
    #[arg(long, global = true)]
    pub json: bool,

    /// Base URL for the DataForStartups API
    #[arg(
        long,
        global = true,
        env = "DFS_API_URL",
        default_value = DEFAULT_API_BASE_URL
    )]
    pub api_url: String,

    /// Disable interactive prompts and browser launches (also active when stdin is not a TTY)
    #[arg(
        long,
        global = true,
        env = "DFS_NO_INPUT",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub no_input: bool,

    /// Maximum number of retries on HTTP 429 rate limits for safe read operations
    #[arg(long, global = true, default_value_t = 3)]
    pub max_retries: u32,

    /// HTTP request timeout in seconds (does not cap streaming export body transfer)
    #[arg(long, global = true, default_value_t = 30)]
    pub timeout: u64,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Discover, describe, and export datasets
    Datasets(DatasetsArgs),

    /// Search directory listings inside a dataset
    Directories(DirectoriesArgs),

    /// Authenticate with DataForStartups via browser OAuth (PKCE)
    Login(LoginArgs),

    /// Remove stored credentials from the system credential store
    Logout,
}

#[derive(Debug, Args)]
pub struct DatasetsArgs {
    #[command(subcommand)]
    pub command: DatasetsCommand,
}

#[derive(Debug, Subcommand)]
pub enum DatasetsCommand {
    /// List available datasets
    List,

    /// Describe fields and enum values of a dataset
    Describe {
        /// Dataset identifier (e.g. mac-app-directories, startup-directories)
        dataset: String,
    },

    /// Export a dataset as CSV or JSON (streams without buffering the full dataset)
    Export(ExportArgs),
}

#[derive(Debug, Args)]
pub struct DirectoriesArgs {
    #[command(subcommand)]
    pub command: DirectoriesCommand,
}

#[derive(Debug, Subcommand)]
pub enum DirectoriesCommand {
    /// Search directory rows in a dataset with filters, sorting, and cursor pagination
    Search(SearchArgs),
}

#[derive(Debug, Clone, Default, Args, Serialize)]
pub struct FilterArgs {
    /// Directory kind valid for the selected dataset
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,

    /// Listing cost filter
    #[arg(long, value_enum)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostFilter>,

    /// Link rel attribute filter
    #[arg(long, value_enum)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_rel: Option<LinkRelFilter>,

    /// Submission method filter
    #[arg(long, value_enum)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submit_via: Option<SubmitViaFilter>,

    /// Whether the free listing asks for a backlink (true or false)
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires_backlink: Option<bool>,

    /// Submission status filter
    #[arg(long, value_enum)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusFilter>,

    /// Return rows verified after this ISO date (YYYY-MM-DD)
    #[arg(long, value_parser = validate_iso_date)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_after: Option<String>,
}

impl FilterArgs {
    pub fn is_empty(&self) -> bool {
        self.kind.is_none()
            && self.cost.is_none()
            && self.link_rel.is_none()
            && self.submit_via.is_none()
            && self.requires_backlink.is_none()
            && self.status.is_none()
            && self.verified_after.is_none()
    }

    pub fn to_query_pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = Vec::new();
        if let Some(ref kind) = self.kind {
            pairs.push(("kind", kind.clone()));
        }
        if let Some(cost) = self.cost {
            pairs.push(("cost", cost.as_str().to_string()));
        }
        if let Some(link_rel) = self.link_rel {
            pairs.push(("link_rel", link_rel.as_str().to_string()));
        }
        if let Some(submit_via) = self.submit_via {
            pairs.push(("submit_via", submit_via.as_str().to_string()));
        }
        if let Some(requires_backlink) = self.requires_backlink {
            pairs.push(("requires_backlink", requires_backlink.to_string()));
        }
        if let Some(status) = self.status {
            pairs.push(("status", status.as_str().to_string()));
        }
        if let Some(ref verified_after) = self.verified_after {
            pairs.push(("verified_after", verified_after.clone()));
        }
        pairs
    }
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Dataset identifier (e.g. mac-app-directories, design-directories, mcp-directories, startup-directories)
    pub dataset: String,

    #[command(flatten)]
    pub filters: FilterArgs,

    /// Sort order of returned rows
    #[arg(long, value_enum)]
    pub sort: Option<SortOrder>,

    /// Number of rows per page (1-100)
    #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u16).range(1..=100))]
    pub limit: u16,

    /// Pagination cursor returned as next_cursor by a previous page
    #[arg(long)]
    pub cursor: Option<String>,

    /// Automatically follow next_cursor to fetch all pages
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Args)]
pub struct ExportArgs {
    /// Dataset identifier
    pub dataset: String,

    /// Export file format
    #[arg(long, short = 'f', value_enum, default_value_t = ExportFormat::Csv)]
    pub format: ExportFormat,

    /// Output file path (use '-' or omit to stream to stdout)
    #[arg(long, short = 'o')]
    pub output: Option<String>,

    /// Only print the signed download URL and expiry instead of streaming the file
    #[arg(long)]
    pub url_only: bool,

    #[command(flatten)]
    pub filters: FilterArgs,
}

#[derive(Debug, Args)]
pub struct LoginArgs {
    /// Override OAuth authorization endpoint URL
    #[arg(long, env = "DFS_OAUTH_AUTHORIZE_URL")]
    pub auth_url: Option<String>,

    /// Override OAuth token endpoint URL
    #[arg(long, env = "DFS_OAUTH_TOKEN_URL")]
    pub token_url: Option<String>,

    /// OAuth public client identifier
    #[arg(
        long,
        env = "DFS_OAUTH_CLIENT_ID",
        default_value = DEFAULT_OAUTH_CLIENT_ID
    )]
    pub client_id: String,

    /// OAuth scopes requested during login
    #[arg(long, default_value = "datasets:read datasets:export")]
    pub scope: String,

    /// Do not attempt to open the system browser automatically (print the URL to stderr)
    #[arg(long)]
    pub no_browser: bool,

    /// Local loopback port for the OAuth callback server (0 selects an ephemeral port)
    #[arg(long, default_value_t = 0)]
    pub callback_port: u16,

    /// Maximum seconds to wait for the OAuth callback
    #[arg(long, default_value_t = 180)]
    pub callback_timeout: u64,
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Csv,
    Json,
}

impl ExportFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Json => "json",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    Name,
    #[value(name = "last_verified")]
    LastVerified,
}

impl SortOrder {
    pub fn as_str(&self) -> &'static str {
        match self {
            SortOrder::Name => "name",
            SortOrder::LastVerified => "last_verified",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CostFilter {
    Free,
    Paid,
    #[value(name = "free_and_paid")]
    FreeAndPaid,
}

impl CostFilter {
    pub fn as_str(&self) -> &'static str {
        match self {
            CostFilter::Free => "free",
            CostFilter::Paid => "paid",
            CostFilter::FreeAndPaid => "free_and_paid",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkRelFilter {
    Dofollow,
    Nofollow,
    Ugc,
    Sponsored,
    None,
    Unknown,
}

impl LinkRelFilter {
    pub fn as_str(&self) -> &'static str {
        match self {
            LinkRelFilter::Dofollow => "dofollow",
            LinkRelFilter::Nofollow => "nofollow",
            LinkRelFilter::Ugc => "ugc",
            LinkRelFilter::Sponsored => "sponsored",
            LinkRelFilter::None => "none",
            LinkRelFilter::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmitViaFilter {
    Form,
    #[value(name = "pull_request")]
    PullRequest,
    Issue,
    Cli,
    Email,
    Launch,
    Application,
    Account,
}

impl SubmitViaFilter {
    pub fn as_str(&self) -> &'static str {
        match self {
            SubmitViaFilter::Form => "form",
            SubmitViaFilter::PullRequest => "pull_request",
            SubmitViaFilter::Issue => "issue",
            SubmitViaFilter::Cli => "cli",
            SubmitViaFilter::Email => "email",
            SubmitViaFilter::Launch => "launch",
            SubmitViaFilter::Application => "application",
            SubmitViaFilter::Account => "account",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    Live,
    Paused,
    Dead,
}

impl StatusFilter {
    pub fn as_str(&self) -> &'static str {
        match self {
            StatusFilter::Live => "live",
            StatusFilter::Paused => "paused",
            StatusFilter::Dead => "dead",
        }
    }
}

fn validate_iso_date(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(format!(
            "expected ISO date YYYY-MM-DD (e.g. 2026-12-21), got '{input}'"
        ));
    }
    let year: u16 = input[0..4]
        .parse()
        .map_err(|_| format!("invalid year in ISO date '{input}'"))?;
    let month: u8 = input[5..7]
        .parse()
        .map_err(|_| format!("invalid month in ISO date '{input}'"))?;
    let day: u8 = input[8..10]
        .parse()
        .map_err(|_| format!("invalid day in ISO date '{input}'"))?;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 1970 {
        return Err(format!(
            "out-of-range ISO date '{input}'; expected YYYY-MM-DD"
        ));
    }
    Ok(input.to_string())
}
