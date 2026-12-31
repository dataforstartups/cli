//! Queries for every dataset: the types of filters, and paging that never drops a row.

use std::io::Write;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use crate::client::DfsClient;
use crate::error::CliError;
use crate::output::PagePrinter;

/// A JSON object as the API sent it, so fields this version does not know are kept.
pub type Record = Map<String, Value>;

/// The datasets `dfs directories search` can read without asking the API what they are.
pub const DIRECTORY_DATASETS: [&str; 4] = [
    "mac-app-directories",
    "design-directories",
    "mcp-directories",
    "startup-directories",
];

// A filter name has the same type in every dataset that has it.
const NUMBER_FILTERS: [&str; 6] = [
    "min_domain_rating",
    "min_likes",
    "min_monthly_visits",
    "min_value_usd",
    "min_views",
    "min_vs_usual",
];
const BOOLEAN_FILTERS: [&str; 6] = [
    "has_on_screen_text",
    "has_transcript",
    "has_video",
    "requires_backlink",
    "requires_partner",
    "shows_product",
];
const STRING_FILTERS: [&str; 34] = [
    "audience_size",
    "based_in",
    "benefits",
    "brand",
    "category",
    "company",
    "cost",
    "format",
    "from_date",
    "goal",
    "handle",
    "hook_type",
    "industry",
    "invests_in",
    "kind",
    "language",
    "launch_type",
    "link_rel",
    "network",
    "perk_type",
    "pitch_route",
    "platform",
    "portfolio",
    "posted_by",
    "program_type",
    "provider",
    "sectors",
    "stages",
    "status",
    "style",
    "submit_via",
    "topic",
    "verified_after",
    "video_style",
];

#[derive(Debug, Serialize)]
pub struct QueryRequest<'a> {
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub filters: Record,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<&'a str>,
    pub limit: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct QueryPage {
    pub rows: Vec<Record>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// Everything else in the answer, such as `preview_limited`.
    #[serde(flatten)]
    pub extra: Record,
}

/// Prints each page as soon as it is there. Every row counts towards the month, so when a later
/// page fails the rows before it stay printed, with the cursor to go on from.
pub async fn run_query(
    client: &DfsClient,
    dataset: &str,
    mut request: QueryRequest<'_>,
    all: bool,
    json: bool,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<(), CliError> {
    let mut printer = PagePrinter::new(dataset, json);
    loop {
        let page = match client.query_page(dataset, &request, err).await {
            Ok(page) => page,
            Err(failure) => {
                // The failure decides the exit code, also when stdout is closed by now.
                let _ = printer.finish(out, err, request.cursor.as_deref(), true);
                return Err(failure);
            }
        };
        let QueryPage {
            rows,
            next_cursor,
            extra,
        } = page;
        printer.write_page(out, &rows, extra)?;

        // The same cursor again would fetch, and count, the same rows forever.
        if !all || next_cursor.is_none() || next_cursor == request.cursor {
            return printer.finish(out, err, next_cursor.as_deref(), false);
        }
        request.cursor = next_cursor;
    }
}

/// Adds `--filter key=value` pairs, each with the JSON type the API expects.
pub fn add_filters(filters: &mut Record, pairs: &[(String, String)]) -> Result<(), CliError> {
    for (name, raw) in pairs {
        let value = filter_value(name, raw)?;
        if filters.insert(name.clone(), value).is_some() {
            return Err(CliError::InvalidFilter {
                message: format!("filter '{name}' is set more than once"),
            });
        }
    }
    Ok(())
}

fn filter_value(name: &str, raw: &str) -> Result<Value, CliError> {
    let known = |names: &[&str]| names.contains(&name);
    let invalid = |expected: &str| CliError::InvalidFilter {
        message: format!("filter '{name}' expects {expected}, got '{raw}'"),
    };

    if known(&NUMBER_FILTERS) {
        return parse_number(raw)
            .map(Value::Number)
            .map_err(|_| invalid("a number"));
    }
    if known(&BOOLEAN_FILTERS) {
        return raw
            .parse()
            .map(Value::Bool)
            .map_err(|_| invalid("true or false"));
    }
    if known(&STRING_FILTERS) {
        return Ok(Value::from(raw));
    }

    // A filter newer than this version: only names that say so are numbers.
    if name.starts_with("min_") || name.starts_with("max_") {
        if let Ok(number) = parse_number(raw) {
            return Ok(Value::Number(number));
        }
    }
    Ok(match raw {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => Value::from(raw),
    })
}

pub fn parse_number(raw: &str) -> Result<Number, String> {
    if let Ok(whole) = raw.parse::<u64>() {
        return Ok(whole.into());
    }
    raw.parse()
        .ok()
        .and_then(Number::from_f64)
        .ok_or_else(|| format!("expected a number, got '{raw}'"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filters_get_the_type_the_api_expects() {
        for (name, raw, expected) in [
            ("min_likes", "1000", json!(1000)),
            ("min_vs_usual", "2.5", json!(2.5)),
            ("has_video", "true", json!(true)),
            // Strings stay strings, whatever they look like.
            ("brand", "1000", json!("1000")),
            ("handle", "true", json!("true")),
            ("from_date", "2026-12-01", json!("2026-12-01")),
            ("video_style", "3", json!("3")),
            // Filters newer than this version.
            ("min_upvotes", "7", json!(7)),
            ("max_age", "new", json!("new")),
            ("is_hiring", "false", json!(false)),
            ("batch", "2026", json!("2026")),
        ] {
            assert_eq!(filter_value(name, raw).unwrap(), expected, "{name}={raw}");
        }
    }

    #[test]
    fn wrong_and_repeated_filters_are_refused() {
        for (name, raw) in [
            ("min_likes", "many"),
            ("min_likes", "NaN"),
            ("has_video", "yes"),
        ] {
            assert!(filter_value(name, raw).is_err(), "{name}={raw}");
        }
        let twice = [
            ("cost".to_string(), "free".to_string()),
            ("cost".to_string(), "paid".to_string()),
        ];
        assert!(add_filters(&mut Record::new(), &twice).is_err());
    }
}
