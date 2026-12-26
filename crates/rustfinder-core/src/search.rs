//! Query parsing + ranking helpers, layered on top of [`crate::index`].
//!
//! The index stores ordinary tokens plus structured tokens (`kind:image`, `tag:red`,
//! `date:YYYY-MM-DD`). This module turns a human query into the list of index tokens to
//! AND together, resolving conveniences like `date:today` against the current clock.

use crate::error::Result;
use crate::index::{IndexReader, SearchHit};
use crate::tags::TagColor;

/// A parsed query: the ordered list of index terms to AND-match.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub terms: Vec<String>,
}

impl Query {
    /// Parse a query string.
    ///
    /// - Bare words/tokens → matched as name tokens.
    /// - `kind:image|video|audio|text|document|code|archive|app|directory|other`
    ///   → the structured `kind:` token.
    /// - `tag:red|orange|yellow|green|blue|purple|gray` → the structured `tag:` token.
    /// - `date:today|thisweek|thismonth|YYYY-MM-DD` → the appropriate `date:` bucket.
    pub fn parse(input: &str) -> Query {
        let mut terms = Vec::new();
        for raw in input.split_whitespace() {
            let tok = raw.to_ascii_lowercase();
            if let Some(rest) = tok.strip_prefix("kind:") {
                terms.push(format!("kind:{}", rest));
            } else if let Some(rest) = tok.strip_prefix("tag:") {
                if let Some(color) = TagColor::from_label(&capitalize(rest)) {
                    terms.push(format!("tag:{}", color.label().to_lowercase()));
                } else {
                    terms.push(format!("tag:{}", rest));
                }
            } else if let Some(rest) = tok.strip_prefix("date:") {
                if let Some(bucket) = resolve_date(rest) {
                    terms.push(bucket);
                }
            } else if let Some(rest) = tok.strip_prefix("name:") {
                terms.push(rest.to_string());
            } else {
                terms.push(tok);
            }
        }
        Query { terms }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
    }
}

/// Resolve a `date:` argument to a concrete bucket token.
fn resolve_date(spec: &str) -> Option<String> {
    match spec {
        "today" => Some(format!("date:{}", crate::date::today_string())),
        "thisweek" => Some(crate::date::week_bucket(crate::date::now_unix())),
        "thismonth" => Some(crate::date::month_bucket(crate::date::now_unix())),
        other if other.len() >= 4 && other.chars().next().unwrap().is_ascii_digit() => {
            Some(format!("date:{}", other))
        }
        _ => None,
    }
}

/// Parse `input` and run it against `reader`.
pub fn run(reader: &IndexReader, input: &str, limit: usize) -> Result<Vec<SearchHit>> {
    let q = Query::parse(input);
    if q.is_empty() {
        return Ok(Vec::new());
    }
    reader.search(&q.terms, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_filters() {
        let q = Query::parse("report kind:pdf tag:red date:today");
        assert!(q.terms.contains(&"report".to_string()));
        assert!(q.terms.contains(&"kind:pdf".to_string()));
        assert!(q.terms.contains(&"tag:red".to_string()));
        assert!(q.terms.iter().any(|t| t.starts_with("date:")));
    }

    #[test]
    fn date_resolves() {
        let q = Query::parse("date:thismonth");
        assert!(q.terms.iter().any(|t| t.starts_with("date:") && t.len() >= "date:YYYY-MM".len()));
    }

    #[test]
    fn thisweek_resolves_to_week_bucket() {
        let q = Query::parse("date:thisweek");
        assert_eq!(q.terms.len(), 1);
        assert!(q.terms[0].starts_with("date:week:"), "got {:?}", q.terms);
        // And it must be the same token the indexer stamps on today's files.
        let expect = crate::date::week_bucket(crate::date::now_unix());
        assert_eq!(q.terms[0], expect);
    }
}
