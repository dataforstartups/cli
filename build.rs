use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

fn main() {
    let spec_path = Path::new("openapi/public-v1.json");
    println!("cargo:rerun-if-changed={}", spec_path.display());

    let raw = fs::read_to_string(spec_path).unwrap_or_else(|e| {
        panic!(
            "failed to read bundled OpenAPI spec at {}: {e}",
            spec_path.display()
        )
    });

    let parsed: serde_json::Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("bundled OpenAPI spec is not valid JSON: {e}"));

    let version = parsed
        .pointer("/info/version")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    let digest = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    println!("cargo:rustc-env=DFS_OPENAPI_VERSION={version}");
    println!("cargo:rustc-env=DFS_OPENAPI_SHA256={digest}");
}
