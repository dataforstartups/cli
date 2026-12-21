use std::borrow::Cow;
use std::io::Write;

use serde::{Deserialize, Serialize};

use crate::error::CliError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetSummary {
    pub id: String,
    pub title: String,
    pub description: String,
    pub fields: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetSchema {
    pub dataset: String,
    pub fields: Vec<DatasetField>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetField {
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryRow {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub submit_url: Option<String>,
    pub dataset: String,
    pub kind: String,
    pub submit_via: String,
    pub cost: String,
    #[serde(default)]
    pub price_usd: Option<f64>,
    pub link_rel: String,
    #[serde(default)]
    pub requires_account: bool,
    pub requires_backlink: bool,
    #[serde(default)]
    pub requirements: Option<String>,
    #[serde(default = "default_status")]
    pub status: String,
    pub last_verified: String,
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_status() -> String {
    "live".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorySearchResponse {
    pub rows: Vec<DirectoryRow>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportLink {
    pub url: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportFileResult {
    pub dataset: String,
    pub format: String,
    pub output: String,
    pub bytes_written: u64,
}

pub fn write_datasets_list(
    out: &mut impl Write,
    datasets: &[DatasetSummary],
    json: bool,
) -> Result<(), CliError> {
    if json {
        serde_json::to_writer(&mut *out, datasets)?;
        writeln!(out)?;
        return Ok(());
    }

    if datasets.is_empty() {
        writeln!(out, "No datasets available.")?;
        return Ok(());
    }

    let id_w = datasets
        .iter()
        .map(|d| d.id.len())
        .max()
        .unwrap_or(2)
        .max("ID".len());
    let title_w = datasets
        .iter()
        .map(|d| d.title.len())
        .max()
        .unwrap_or(5)
        .max("TITLE".len());

    writeln!(
        out,
        "{:<id_w$}  {:<title_w$}  {:<10}  DESCRIPTION",
        "ID", "TITLE", "UPDATED"
    )?;
    for d in datasets {
        writeln!(
            out,
            "{:<id_w$}  {:<title_w$}  {:<10}  {}",
            d.id, d.title, d.updated_at, d.description
        )?;
    }
    Ok(())
}

pub fn write_dataset_schema(
    out: &mut impl Write,
    schema: &DatasetSchema,
    json: bool,
) -> Result<(), CliError> {
    if json {
        serde_json::to_writer(&mut *out, schema)?;
        writeln!(out)?;
        return Ok(());
    }

    writeln!(out, "Dataset: {}", schema.dataset)?;
    let name_w = schema
        .fields
        .iter()
        .map(|f| f.name.len())
        .max()
        .unwrap_or(5)
        .max("FIELD".len());
    let type_w = schema
        .fields
        .iter()
        .map(|f| f.field_type.len())
        .max()
        .unwrap_or(4)
        .max("TYPE".len());

    writeln!(out, "{:<name_w$}  {:<type_w$}  DETAILS", "FIELD", "TYPE")?;
    for f in &schema.fields {
        match &f.values {
            Some(vals) if !vals.is_empty() => writeln!(
                out,
                "{:<name_w$}  {:<type_w$}  {} [{}]",
                f.name,
                f.field_type,
                f.description,
                vals.join(", ")
            )?,
            _ => writeln!(
                out,
                "{:<name_w$}  {:<type_w$}  {}",
                f.name, f.field_type, f.description
            )?,
        }
    }
    Ok(())
}

pub fn write_directory_search(
    out: &mut impl Write,
    err: &mut impl Write,
    response: &DirectorySearchResponse,
    json: bool,
) -> Result<(), CliError> {
    if json {
        serde_json::to_writer(&mut *out, response)?;
        writeln!(out)?;
        return Ok(());
    }

    if response.rows.is_empty() {
        writeln!(out, "No directories matched the query.")?;
        return Ok(());
    }

    let name_w = response
        .rows
        .iter()
        .map(|r| r.name.len())
        .max()
        .unwrap_or(4)
        .max("NAME".len())
        .min(36);
    let kind_w = response
        .rows
        .iter()
        .map(|r| r.kind.len())
        .max()
        .unwrap_or(4)
        .max("KIND".len());
    let cost_w = response
        .rows
        .iter()
        .map(|r| r.cost.len())
        .max()
        .unwrap_or(4)
        .max("COST".len());
    let via_w = response
        .rows
        .iter()
        .map(|r| r.submit_via.len())
        .max()
        .unwrap_or(10)
        .max("SUBMIT_VIA".len());

    writeln!(
        out,
        "{:<name_w$}  {:<kind_w$}  {:<cost_w$}  {:<via_w$}  {:<10}  URL",
        "NAME", "KIND", "COST", "SUBMIT_VIA", "VERIFIED"
    )?;
    for r in &response.rows {
        let display_name = truncate(&r.name, name_w);
        writeln!(
            out,
            "{:<name_w$}  {:<kind_w$}  {:<cost_w$}  {:<via_w$}  {:<10}  {}",
            display_name, r.kind, r.cost, r.submit_via, r.last_verified, r.url
        )?;
    }

    if let Some(ref cursor) = response.next_cursor {
        writeln!(
            err,
            "more results available; pass --cursor {cursor} or --all to fetch remaining pages"
        )?;
    }
    Ok(())
}

pub fn write_export_link(
    out: &mut impl Write,
    link: &ExportLink,
    json: bool,
) -> Result<(), CliError> {
    if json {
        serde_json::to_writer(&mut *out, link)?;
        writeln!(out)?;
    } else {
        writeln!(out, "{}", link.url)?;
        writeln!(out, "expires_at: {}", link.expires_at)?;
    }
    Ok(())
}

fn truncate(s: &str, max_chars: usize) -> Cow<'_, str> {
    if s.len() <= max_chars || s.chars().count() <= max_chars {
        return Cow::Borrowed(s);
    }
    if max_chars <= 3 {
        return Cow::Owned(s.chars().take(max_chars).collect());
    }
    let mut out = String::with_capacity(max_chars);
    for ch in s.chars().take(max_chars - 3) {
        out.push(ch);
    }
    out.push_str("...");
    Cow::Owned(out)
}
