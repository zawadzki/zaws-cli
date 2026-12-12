//! D1 query insights for one database. SQL literals never reach the screen.
use anyhow::{Context, Result};
use ratatui::widgets::TableState;
use serde_json::Value;
use std::collections::HashMap;

use crate::performance::Query;

pub const LIMIT: usize = 1000;
pub const LABELS: [&str; 8] = [
    "Calls",
    "Errors",
    "Read",
    "Written",
    "Read/call",
    "Total ms",
    "p50 ms",
    "p95 ms",
];
/// Many rows read per call, few returned: a likely full scan where an index could help.
const SCAN_PER_CALL: f64 = 100.0;
const SCAN_RATIO: f64 = 10.0;

pub const GRAPHQL: &str = r#"
  query ($account: string!, $db: string!, $from: Time!, $to: Time!, $limit: uint64!) {
    viewer { accounts(filter: { accountTag: $account }) {
      all: d1QueriesAdaptiveGroups(limit: $limit, filter: { databaseId: $db, datetime_geq: $from, datetime_leq: $to }, orderBy: [sum_rowsRead_DESC]) {
        count
        sum { queryDurationMs rowsRead rowsWritten rowsReturned }
        quantiles { queryDurationMsP50 queryDurationMsP95 }
        avg { sampleInterval }
        dimensions { query }
      }
      failed: d1QueriesAdaptiveGroups(limit: $limit, filter: { databaseId: $db, datetime_geq: $from, datetime_leq: $to, error_neq: "" }) {
        count
        dimensions { query }
      }
    } }
  }"#;

pub struct Pattern {
    /// Verb and outer table, such as `SELECT projects`.
    pub label: String,
    /// The statement with literals replaced by `?`.
    pub sql: String,
    pub values: [Option<f64>; 8],
    pub returned: Option<f64>,
}

impl Pattern {
    pub fn scan(&self) -> bool {
        match (self.values[0], self.values[2], self.returned) {
            (Some(calls), Some(read), Some(returned)) if calls > 0.0 => {
                read / calls >= SCAN_PER_CALL && read >= SCAN_RATIO * returned.max(1.0)
            }
            _ => false,
        }
    }
}

#[derive(Default)]
pub struct Report {
    pub patterns: Vec<Pattern>,
    pub partial: Vec<&'static str>,
}

#[derive(Default)]
pub struct View {
    pub pending: Option<Query>,
    pub loading: Option<Query>,
    pub snapshot: Option<(Query, Report)>,
    pub error: Option<String>,
    pub sort: usize,
    pub ascending: bool,
    pub table: TableState,
}

impl View {
    pub fn start(&mut self, query: Query) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|(old, _)| old.env != query.env || old.range != query.range)
        {
            self.snapshot = None;
        }
        self.error = None;
        self.pending = Some(query);
        self.loading = Some(query);
    }

    pub fn finish(&mut self, query: Query, result: Result<Report, String>) {
        if self
            .loading
            .is_none_or(|q| q.generation != query.generation || q.env != query.env)
        {
            return;
        }
        self.loading = None;
        match result {
            Err(why) => self.error = Some(why),
            Ok(report) => {
                self.snapshot = Some((query, report));
                self.sort_patterns();
            }
        }
    }

    pub fn sort_patterns(&mut self) {
        if let Some((_, data)) = &mut self.snapshot {
            let (sort, ascending) = (self.sort, self.ascending);
            data.patterns.sort_by(|a, b| {
                match (a.values[sort], b.values[sort]) {
                    (Some(x), Some(y)) if ascending => x.total_cmp(&y),
                    (Some(x), Some(y)) => y.total_cmp(&x),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    _ => std::cmp::Ordering::Equal,
                }
                .then_with(|| a.sql.cmp(&b.sql))
            });
        }
        self.table.select(Some(0));
    }

    pub fn move_by(&mut self, by: isize) {
        let Some((_, data)) = &self.snapshot else {
            return;
        };
        let index = self
            .table
            .selected()
            .unwrap_or(0)
            .saturating_add_signed(by)
            .min(data.patterns.len().saturating_sub(1));
        self.table.select(Some(index));
    }
}

/// Replace string, blob and number literals with `?` and collapse whitespace.
/// Double-quoted and bracketed identifiers stay, digits inside names too.
pub fn sanitize(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    let mut prev_word = false;
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                // `''` inside a string is an escaped quote.
                while let Some(c) = chars.next() {
                    if c == '\'' && chars.next_if_eq(&'\'').is_none() {
                        break;
                    }
                }
                if matches!(out.chars().last(), Some('x' | 'X')) && !prev_word_before_blob(&out) {
                    out.pop();
                }
                out.push('?');
                prev_word = false;
            }
            '"' | '`' | '[' => {
                let close = if c == '[' { ']' } else { c };
                out.push(c);
                for c in chars.by_ref() {
                    out.push(c);
                    if c == close {
                        break;
                    }
                }
                prev_word = true;
            }
            c if c.is_ascii_digit() && !prev_word => {
                while chars
                    .next_if(|c| c.is_ascii_alphanumeric() || *c == '.')
                    .is_some()
                {}
                out.push('?');
                prev_word = false;
            }
            c if c.is_whitespace() => {
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
                prev_word = false;
            }
            c => {
                out.push(c);
                // `?1`, `:name1` and `$x1` are parameters, not literals.
                prev_word = c.is_alphanumeric() || matches!(c, '_' | '$' | '?' | ':' | '@');
            }
        }
    }
    out.trim_end().to_owned()
}

/// `x'00'` is a blob literal only when the `x` stands alone.
fn prev_word_before_blob(out: &str) -> bool {
    out.chars()
        .rev()
        .nth(1)
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// The statement's verb and the first table named outside parentheses.
pub fn label(sql: &str) -> String {
    let mut depth = 0i32;
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in sql.chars() {
        if c == '"' {
            quoted = !quoted;
            continue;
        }
        if !quoted && matches!(c, '(' | ')' | ' ' | ',' | ';') {
            if !word.is_empty() {
                words.push((depth, std::mem::take(&mut word)));
            }
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        words.push((depth, word));
    }
    let verb = words
        .first()
        .map(|(_, w)| w.to_ascii_uppercase())
        .unwrap_or_default();
    let table = |outer: bool| {
        words.windows(2).find_map(|pair| {
            let [(d, key), (_, name)] = pair else {
                return None;
            };
            ((*d == 0 || !outer)
                && ["from", "into", "update", "table"]
                    .iter()
                    .any(|k| key.eq_ignore_ascii_case(k))
                && !name.eq_ignore_ascii_case("if"))
            .then(|| name.clone())
        })
    };
    // A statement made only of subqueries is named after its first inner table.
    table(true)
        .or_else(|| table(false))
        .map_or(verb.clone(), |table| format!("{verb} {table}"))
}

fn number(row: &Value, path: [&str; 2]) -> Option<f64> {
    row[path[0]][path[1]].as_f64().filter(|n| *n >= 0.0)
}

pub fn parse(data: &Value) -> Result<Report> {
    let all = data["all"]
        .as_array()
        .context("missing D1 query insights")?;
    let mut report = Report::default();
    if all.len() >= LIMIT {
        report.partial.push("top 1000 queries");
    }
    if all.iter().any(|row| {
        row["avg"]["sampleInterval"]
            .as_f64()
            .is_some_and(|s| s > 1.0)
    }) {
        report.partial.push("estimated from samples");
    }
    let failed: Option<HashMap<String, f64>> = data["failed"].as_array().map(|rows| {
        let mut map = HashMap::new();
        for row in rows {
            let sql = sanitize(row["dimensions"]["query"].as_str().unwrap_or_default());
            *map.entry(sql).or_default() += row["count"].as_f64().unwrap_or(0.0);
        }
        map
    });
    if failed.is_none() {
        report.partial.push("errors unavailable");
    }
    // Statements that differ only in literals share a pattern. Their quantiles cannot be merged.
    let mut index: HashMap<String, usize> = HashMap::new();
    for row in all {
        let Some(raw) = row["dimensions"]["query"].as_str() else {
            continue;
        };
        let sql = sanitize(raw);
        let calls = row["count"].as_f64();
        let sums = [
            number(row, ["sum", "rowsRead"]),
            number(row, ["sum", "rowsWritten"]),
            number(row, ["sum", "queryDurationMs"]),
            number(row, ["sum", "rowsReturned"]),
        ];
        let add = |a: Option<f64>, b: Option<f64>| Some(a? + b?);
        if let Some(&i) = index.get(&sql) {
            let p = &mut report.patterns[i];
            p.values[0] = add(p.values[0], calls);
            p.values[2] = add(p.values[2], sums[0]);
            p.values[3] = add(p.values[3], sums[1]);
            p.values[5] = add(p.values[5], sums[2]);
            p.returned = add(p.returned, sums[3]);
            p.values[6] = None;
            p.values[7] = None;
            continue;
        }
        index.insert(sql.clone(), report.patterns.len());
        report.patterns.push(Pattern {
            label: label(&sql),
            values: [
                calls,
                None,
                sums[0],
                sums[1],
                None,
                sums[2],
                number(row, ["quantiles", "queryDurationMsP50"]),
                number(row, ["quantiles", "queryDurationMsP95"]),
            ],
            returned: sums[3],
            sql,
        });
    }
    for p in &mut report.patterns {
        let Some(calls) = p.values[0].filter(|n| *n > 0.0) else {
            continue;
        };
        p.values[4] = p.values[2].map(|read| read / calls);
        p.values[1] = failed
            .as_ref()
            .map(|map| map.get(&p.sql).copied().unwrap_or(0.0) / calls)
            .map(|share| share.min(1.0));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strips_literals_but_keeps_identifiers() {
        let sql = "SELECT  \"t2\".id, x'00ff' FROM [tab1]\n WHERE tag LIKE '%/it''s' AND n = 42 AND f = -1.5e3 AND col3 IN (?1, 7)";
        assert_eq!(
            sanitize(sql),
            "SELECT \"t2\".id, ? FROM [tab1] WHERE tag LIKE ? AND n = ? AND f = -? AND col3 IN (?1, ?)"
        );
        assert!(!sanitize("SELECT 'secret@example.com'").contains("secret"));
        assert_eq!(sanitize("SELECT max(x) FROM y"), "SELECT max(x) FROM y");
    }

    #[test]
    fn labels_by_outer_table() {
        assert_eq!(
            label(
                "select \"id\", (select json(\"a\") from \"projects_rels\" where 1) from \"projects\" where ?"
            ),
            "SELECT projects"
        );
        assert_eq!(
            label("INSERT INTO revalidations (tag) VALUES (?)"),
            "INSERT revalidations"
        );
        assert_eq!(label("update \"posts\" set x = ?"), "UPDATE posts");
        assert_eq!(
            label("ALTER TABLE revalidations ADD COLUMN stale"),
            "ALTER revalidations"
        );
        assert_eq!(label("PRAGMA optimize"), "PRAGMA");
        assert_eq!(
            label("SELECT (SELECT max(a) FROM revalidations) AS cleared"),
            "SELECT revalidations"
        );
    }

    #[test]
    fn merges_literal_variants_and_flags_scans() {
        let row = |q: &str, n: f64, read: f64, returned: f64| {
            json!({"count":n,"sum":{"queryDurationMs":n,"rowsRead":read,"rowsWritten":0,"rowsReturned":returned},
                "quantiles":{"queryDurationMsP50":1.0,"queryDurationMsP95":2.0},"avg":{"sampleInterval":1},
                "dimensions":{"query":q}})
        };
        let data = json!({
            "all":[row("SELECT * FROM a WHERE id = 1", 10.0, 5000.0, 10.0),
                   row("SELECT * FROM a WHERE id = 2", 10.0, 5000.0, 10.0),
                   json!({"count":4,"sum":{},"quantiles":{},"avg":{"sampleInterval":3},"dimensions":{"query":"SELECT * FROM b"}})],
            "failed":[{"count":5,"dimensions":{"query":"SELECT * FROM a WHERE id = 9"}}]});
        let report = parse(&data).unwrap();
        let [a, b] = &report.patterns[..] else {
            panic!("expected two patterns")
        };
        assert_eq!(a.values[0], Some(20.0));
        assert_eq!(a.values[1], Some(0.25));
        assert_eq!(a.values[4], Some(500.0));
        assert_eq!((a.values[6], a.values[7]), (None, None));
        assert!(a.scan());
        // Missing sums stay missing, not zero.
        assert_eq!(
            (b.values[2], b.values[4], b.values[1]),
            (None, None, Some(0.0))
        );
        assert!(!b.scan());
        assert_eq!(report.partial, ["estimated from samples"]);
        let errors = parse(&json!({"all":[], "failed":null})).unwrap();
        assert_eq!(errors.partial, ["errors unavailable"]);
        assert!(parse(&json!({})).is_err());
    }
}
