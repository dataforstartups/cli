use std::io::Write;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::CliError;
use crate::query::Record;

/// Longer cells are cut, except in the last column.
const MAX_CELL_CHARS: usize = 36;
/// How many columns a dataset this version does not know gets.
const MAX_GUESSED_COLUMNS: usize = 6;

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
    datasets: &[Record],
    json: bool,
) -> Result<(), CliError> {
    if json {
        return write_json(out, datasets);
    }
    if datasets.is_empty() {
        writeln!(out, "No datasets available.")?;
        return Ok(());
    }
    Table::new(&["id", "title", "access", "updated_at", "description"]).write_rows(out, datasets)
}

pub fn write_dataset_schema(
    out: &mut impl Write,
    schema: &Record,
    json: bool,
) -> Result<(), CliError> {
    if json {
        return write_json(out, schema);
    }

    writeln!(out, "Dataset: {}", cell(schema.get("dataset")))?;
    if let Some(access) = schema.get("access") {
        writeln!(out, "Access: {}", cell(Some(access)))?;
    }

    let fields: Vec<Record> = schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|field| {
            let mut details = cell(field.get("description"));
            if let Some(values) = field.get("values") {
                details = format!("{details} [{}]", cell(Some(values)));
            }
            Record::from_iter([
                ("field".to_string(), Value::from(cell(field.get("name")))),
                ("type".to_string(), Value::from(cell(field.get("type")))),
                ("details".to_string(), Value::from(details)),
            ])
        })
        .collect();
    Table::new(&["field", "type", "details"]).write_rows(out, &fields)
}

pub fn write_export_link(
    out: &mut impl Write,
    link: &ExportLink,
    json: bool,
) -> Result<(), CliError> {
    if json {
        return write_json(out, link);
    }
    writeln!(out, "{}", link.url)?;
    writeln!(out, "expires_at: {}", link.expires_at)?;
    Ok(())
}

fn write_json<T: Serialize + ?Sized>(out: &mut impl Write, value: &T) -> Result<(), CliError> {
    serde_json::to_writer(&mut *out, value)?;
    writeln!(out)?;
    Ok(())
}

/// The columns people look at first. `--json` has every field.
pub fn known_columns(dataset: &str) -> Option<&'static [&'static str]> {
    Some(match dataset {
        "mac-app-directories"
        | "design-directories"
        | "mcp-directories"
        | "startup-directories" => &[
            "name",
            "kind",
            "cost",
            "submit_via",
            "domain_rating",
            "last_verified",
            "url",
        ],
        "x-launches" => &[
            "product",
            "handle",
            "launch_type",
            "posted_on",
            "likes",
            "views",
            "post_url",
        ],
        "startup-credits" | "oss-perks" => &[
            "provider",
            "program",
            "category",
            "value_text",
            "last_verified",
            "url",
        ],
        "ambassador-programs" => &[
            "company",
            "program",
            "program_type",
            "status",
            "last_verified",
            "url",
        ],
        "founder-posts" => &[
            "author",
            "platform",
            "topic",
            "hook",
            "posted_on",
            "likes",
            "vs_usual",
            "post_url",
        ],
        "ugc-posts" => &[
            "brand",
            "platform",
            "style",
            "opening_line",
            "posted_on",
            "views",
            "likes",
        ],
        "angel-investors" => &[
            "name",
            "location",
            "stages",
            "check_size",
            "pitch_route",
            "url",
        ],
        _ => return None,
    })
}

/// The first short fields of a row, with its link last.
fn guess_columns(row: &Record) -> Vec<&str> {
    let is_link = |name: &str| name == "url" || name.ends_with("_url");
    let mut columns: Vec<&str> = row
        .iter()
        .filter(|(name, value)| {
            !is_link(name) && !value.is_object() && cell(Some(value)).len() <= MAX_CELL_CHARS
        })
        .map(|(name, _)| name.as_str())
        .take(MAX_GUESSED_COLUMNS)
        .collect();
    columns.extend(row.keys().map(String::as_str).find(|name| is_link(name)));
    columns
}

/// Writes pages one by one: as a table, or as one JSON document over all of them.
pub struct PagePrinter<'a> {
    dataset: &'a str,
    json: bool,
    table: Option<Table>,
    extra: Record,
    pages: usize,
    rows: usize,
}

impl<'a> PagePrinter<'a> {
    pub fn new(dataset: &'a str, json: bool) -> Self {
        Self {
            dataset,
            json,
            table: None,
            extra: Record::new(),
            pages: 0,
            rows: 0,
        }
    }

    pub fn write_page(
        &mut self,
        out: &mut impl Write,
        rows: &[Record],
        extra: Record,
    ) -> Result<(), CliError> {
        if self.json {
            if self.pages == 0 {
                write!(out, "{{\"rows\":[")?;
            }
            for (i, row) in rows.iter().enumerate() {
                if self.rows + i > 0 {
                    write!(out, ",")?;
                }
                serde_json::to_writer(&mut *out, row)?;
            }
        } else if let Some(first) = rows.first() {
            let dataset = self.dataset;
            self.table
                .get_or_insert_with(|| match known_columns(dataset) {
                    Some(columns) => Table::new(columns),
                    None => Table::new(&guess_columns(first)),
                })
                .write_rows(out, rows)?;
        }
        out.flush()?;
        self.pages += 1;
        self.rows += rows.len();
        self.extra.extend(extra);
        Ok(())
    }

    /// `failed` means that the page at `next_cursor` could not be fetched.
    pub fn finish(
        &mut self,
        out: &mut impl Write,
        err: &mut impl Write,
        next_cursor: Option<&str>,
        failed: bool,
    ) -> Result<(), CliError> {
        if self.pages == 0 {
            return Ok(());
        }
        if self.json {
            write!(out, "],\"next_cursor\":")?;
            serde_json::to_writer(&mut *out, &next_cursor)?;
            for (name, value) in &self.extra {
                write!(out, ",")?;
                serde_json::to_writer(&mut *out, name)?;
                write!(out, ":")?;
                serde_json::to_writer(&mut *out, value)?;
            }
            writeln!(out, "}}")?;
            out.flush()?;
            return Ok(());
        }

        if self.rows == 0 && next_cursor.is_none() {
            writeln!(out, "No rows matched the query.")?;
            out.flush()?;
        }
        if self.extra.get("preview_limited") == Some(&Value::Bool(true)) {
            writeln!(
                err,
                "note: the Free plan gets only the first 25 rows of this dataset."
            )?;
        }
        match next_cursor {
            Some(cursor) if failed => writeln!(
                err,
                "stopped after {} rows; pass --cursor {cursor} to go on from there",
                self.rows
            )?,
            Some(cursor) => writeln!(
                err,
                "more results available; pass --cursor {cursor} for the next page or --all for every page"
            )?,
            None => {}
        }
        Ok(())
    }
}

/// A text table that can grow: widths only get larger, so later pages need no new header.
struct Table {
    columns: Vec<String>,
    widths: Vec<usize>,
    has_header: bool,
}

impl Table {
    fn new(columns: &[&str]) -> Self {
        Self {
            columns: columns.iter().map(|name| name.to_string()).collect(),
            widths: columns.iter().map(|name| name.chars().count()).collect(),
            has_header: false,
        }
    }

    fn write_rows(&mut self, out: &mut impl Write, rows: &[Record]) -> Result<(), CliError> {
        let last = self.columns.len().saturating_sub(1);
        let lines: Vec<Vec<String>> = rows
            .iter()
            .map(|row| {
                let mut cells: Vec<String> = self
                    .columns
                    .iter()
                    .map(|name| cell(row.get(name)))
                    .collect();
                for text in cells.iter_mut().take(last) {
                    truncate(text);
                }
                cells
            })
            .collect();
        for line in &lines {
            for (width, text) in self.widths.iter_mut().zip(line) {
                *width = (*width).max(text.chars().count());
            }
        }

        if !self.has_header {
            let header: Vec<String> = self.columns.iter().map(|c| c.to_uppercase()).collect();
            self.write_line(out, &header)?;
            self.has_header = true;
        }
        for line in &lines {
            self.write_line(out, line)?;
        }
        Ok(())
    }

    fn write_line(&self, out: &mut impl Write, cells: &[String]) -> Result<(), CliError> {
        if let Some((last, others)) = cells.split_last() {
            for (text, width) in others.iter().zip(&self.widths) {
                write!(out, "{text:<width$}  ")?;
            }
            writeln!(out, "{last}")?;
        }
        Ok(())
    }
}

/// One line of plain text. Rows hold text from the web, so control characters are dropped.
fn cell(value: Option<&Value>) -> String {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text
            .split(|c: char| c.is_whitespace() || c.is_control())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| cell(Some(item)))
            .collect::<Vec<_>>()
            .join(", "),
        Some(other) => other.to_string(),
    };
    if text.is_empty() {
        "-".to_string()
    } else {
        text
    }
}

fn truncate(text: &mut String) {
    if text.chars().count() <= MAX_CELL_CHARS {
        return;
    }
    if let Some((end, _)) = text.char_indices().nth(MAX_CELL_CHARS - 3) {
        text.truncate(end);
        text.push_str("...");
    }
}
