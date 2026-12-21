pub const OPENAPI_SPEC_JSON: &str = include_str!("../openapi/public-v1.json");
pub const OPENAPI_VERSION: &str = env!("DFS_OPENAPI_VERSION");
pub const OPENAPI_SHA256: &str = env!("DFS_OPENAPI_SHA256");

pub const OP_LIST_DATASETS: &str = "list_datasets";
pub const OP_DESCRIBE_DATASET: &str = "describe_dataset";
pub const OP_QUERY_DIRECTORIES: &str = "query_directories";
pub const OP_EXPORT_DATASET: &str = "export_dataset";

pub const PATH_LIST_DATASETS: &str = "/v1/datasets";
pub const PATH_DESCRIBE_DATASET: &str = "/v1/datasets/{dataset}";
pub const PATH_QUERY_DIRECTORIES: &str = "/v1/datasets/{dataset}/directories";
pub const PATH_EXPORT_DATASET: &str = "/v1/datasets/{dataset}/export";

pub const DEFAULT_API_BASE_URL: &str = "https://api.dataforstartups.io";
pub const DEFAULT_OAUTH_AUTHORIZE_URL: &str = "https://app.dataforstartups.io/oauth/authorize";
pub const DEFAULT_OAUTH_TOKEN_URL: &str = "https://api.dataforstartups.io/oauth/token";
pub const DEFAULT_OAUTH_CLIENT_ID: &str = "dfs-cli";

pub fn short_digest() -> &'static str {
    let len = OPENAPI_SHA256.len().min(12);
    &OPENAPI_SHA256[..len]
}
