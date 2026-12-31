use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::Number;

use crate::contract::{
    DEFAULT_API_BASE_URL, DEFAULT_OAUTH_CLIENT_ID, OPENAPI_SHA256, OPENAPI_VERSION,
};
use crate::error::CliError;
use crate::query::{parse_number, Record};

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
    about = "Search and download the DataForStartups datasets",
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
    /// List, describe, query and export datasets
    Datasets(DatasetsArgs),

    /// Search the directory datasets with a flag for each filter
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
        /// Dataset identifier (e.g. mac-app-directories, startup-credits)
        dataset: String,
    },

    /// Query the rows of any dataset (every row counts towards your month)
    Query(QueryArgs),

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
    /// Search a directory dataset (every row counts towards your month)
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
    /// What the directory lists (e.g. "launch platform")
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,

    /// Lowest Ahrefs Domain Rating (0-100)
    #[arg(long, value_parser = parse_number)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_domain_rating: Option<Number>,

    /// Lowest number of monthly visits
    #[arg(long, value_parser = parse_number)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_monthly_visits: Option<Number>,

    /// Return rows verified after this ISO date (YYYY-MM-DD)
    #[arg(long, value_parser = validate_iso_date)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_after: Option<String>,
}

impl FilterArgs {
    pub fn to_record(&self) -> Result<Record, CliError> {
        Ok(serde_json::from_value(serde_json::to_value(self)?)?)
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

    #[command(flatten)]
    pub paging: PagingArgs,
}

#[derive(Debug, Args)]
pub struct QueryArgs {
    /// Dataset identifier (e.g. startup-credits, x-launches, angel-investors)
    pub dataset: String,

    /// Filter as key=value; repeat it for more, and all have to match
    #[arg(long = "filter", value_name = "KEY=VALUE", value_parser = parse_filter)]
    pub filters: Vec<(String, String)>,

    /// Sort order; each dataset has its own (see https://dataforstartups.io/docs/apis)
    #[arg(long)]
    pub sort: Option<String>,

    #[command(flatten)]
    pub paging: PagingArgs,
}

#[derive(Debug, Args)]
pub struct PagingArgs {
    /// Number of rows per page (1-100)
    #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u16).range(1..=100))]
    pub limit: u16,

    /// Pagination cursor returned as next_cursor by a previous page
    #[arg(long)]
    pub cursor: Option<String>,

    /// Follow next_cursor to the last page; rows are printed as they arrive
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

    /// Only print the download URL (15 minutes, 3 downloads) instead of streaming the file
    #[arg(long)]
    pub url_only: bool,

    /// Filter as key=value for any dataset; repeat it for more, and all have to match
    #[arg(long = "filter", value_name = "KEY=VALUE", value_parser = parse_filter)]
    pub raw_filters: Vec<(String, String)>,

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

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SortOrder {
    Name,
    #[value(name = "last_verified")]
    LastVerified,
    #[value(name = "domain_rating")]
    DomainRating,
    #[value(name = "monthly_visits")]
    MonthlyVisits,
}

impl SortOrder {
    pub fn as_str(&self) -> &'static str {
        match self {
            SortOrder::Name => "name",
            SortOrder::LastVerified => "last_verified",
            SortOrder::DomainRating => "domain_rating",
            SortOrder::MonthlyVisits => "monthly_visits",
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
    Unknown,
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkRelFilter {
    Dofollow,
    Nofollow,
    Ugc,
    Sponsored,
    None,
    Mixed,
    Conditional,
    Unknown,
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
    Unknown,
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    Live,
    Paused,
    Dead,
}

fn parse_filter(input: &str) -> Result<(String, String), String> {
    match input.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.to_string(), value.to_string())),
        _ => Err(format!("expected key=value, got '{input}'")),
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
