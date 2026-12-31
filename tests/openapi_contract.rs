use assert_cmd::Command;
use predicates::prelude::*;
use sha2::{Digest, Sha256};

use dataforstartups_cli::contract::{
    OPENAPI_SHA256, OPENAPI_SPEC_JSON, OPENAPI_VERSION, OP_DESCRIBE_DATASET, OP_EXPORT_DATASET,
    OP_LIST_DATASETS, OP_QUERY_DATASET, PATH_DESCRIBE_DATASET, PATH_EXPORT_DATASET,
    PATH_LIST_DATASETS, PATH_QUERY_DATASET,
};
use dataforstartups_cli::output::known_columns;

#[test]
fn bundled_openapi_spec_is_pinned_at_build_time() {
    let parsed: serde_json::Value =
        serde_json::from_str(OPENAPI_SPEC_JSON).expect("bundled OpenAPI spec must be valid JSON");

    assert_eq!(parsed["openapi"].as_str(), Some("3.1.0"));
    assert_eq!(parsed["info"]["version"].as_str(), Some(OPENAPI_VERSION));

    let mut hasher = Sha256::new();
    hasher.update(OPENAPI_SPEC_JSON.as_bytes());
    let actual_sha = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert_eq!(actual_sha, OPENAPI_SHA256);

    assert_eq!(
        parsed["paths"][PATH_LIST_DATASETS]["get"]["operationId"].as_str(),
        Some(OP_LIST_DATASETS)
    );
    assert_eq!(
        parsed["paths"][PATH_DESCRIBE_DATASET]["get"]["operationId"].as_str(),
        Some(OP_DESCRIBE_DATASET)
    );
    assert_eq!(
        parsed["paths"][PATH_QUERY_DATASET]["post"]["operationId"].as_str(),
        Some(OP_QUERY_DATASET)
    );
    assert_eq!(
        parsed["paths"][PATH_EXPORT_DATASET]["post"]["operationId"].as_str(),
        Some(OP_EXPORT_DATASET)
    );
}

#[test]
fn every_dataset_of_the_contract_has_table_columns() {
    let parsed: serde_json::Value = serde_json::from_str(OPENAPI_SPEC_JSON).unwrap();
    let ids = parsed["components"]["schemas"]["DatasetSummary"]["properties"]["id"]["enum"]
        .as_array()
        .unwrap();
    assert!(!ids.is_empty());
    for id in ids {
        assert!(known_columns(id.as_str().unwrap()).is_some(), "{id}");
    }
}

#[test]
fn help_and_version_work_offline_with_stable_command_names() {
    Command::cargo_bin("dfs")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("datasets"))
        .stdout(predicate::str::contains("directories"))
        .stdout(predicate::str::contains("login"))
        .stdout(predicate::str::contains("logout"))
        .stdout(predicate::str::contains("--json"));

    Command::cargo_bin("dfs")
        .unwrap()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains("openapi 1.1.0"))
        .stdout(predicate::str::contains("sha256:"));

    Command::cargo_bin("dfs")
        .unwrap()
        .args(["datasets", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("describe"))
        .stdout(predicate::str::contains("query"))
        .stdout(predicate::str::contains("export"));

    Command::cargo_bin("dfs")
        .unwrap()
        .args(["directories", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("search"));
}

#[test]
fn cli_does_not_accept_token_flag_to_protect_shell_history() {
    Command::cargo_bin("dfs")
        .unwrap()
        .args(["--token", "secret-token", "datasets", "list"])
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("unexpected argument '--token'"));
}
