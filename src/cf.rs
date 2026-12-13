//! Cloudflare REST and GraphQL calls. Every call is read-only.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Datelike, Duration as Span, Timelike, Utc};
use serde_json::{Value, json};

use crate::config::{ENVS, LOG_LIMIT};
use crate::deployment::{Report, Windows};

const API: &str = "https://api.cloudflare.com/client/v4";

pub struct Client {
    agent: ureq::Agent,
    token: String,
    pub account: String,
    retry_at: std::sync::Mutex<Option<DateTime<Utc>>>,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Deploy {
    pub when: DateTime<Utc>,
    pub split: bool,
    pub source: String,
    pub version: String,
}

#[derive(Clone, Default)]
pub struct D1 {
    pub uuid: String,
    pub size_bytes: f64,
    /// When a publish last cleared the page cache (the `_N_T_/layout` tag).
    pub cleared: Option<DateTime<Utc>>,
    /// The newest published change to anything the public pages read.
    pub changed: Option<DateTime<Utc>>,
}

/// The portfolio's revalidate plugin (src/lib/revalidate.ts) clears the cache when these change.
/// Only projects, posts and pages have drafts. Deletes leave no `updated_at`, so they go unseen.
/// D1 refuses a UNION this long, and a NULL would empty the scalar max(), hence coalesce.
const CACHE_SQL: &str = "SELECT
  (SELECT max(revalidatedAt) FROM revalidations WHERE tag LIKE '%/_N_T_/layout') AS cleared,
  max(
    (SELECT coalesce(max(updated_at), '') FROM projects WHERE _status = 'published'),
    (SELECT coalesce(max(updated_at), '') FROM posts WHERE _status = 'published'),
    (SELECT coalesce(max(updated_at), '') FROM pages WHERE _status = 'published'),
    (SELECT coalesce(max(updated_at), '') FROM open_source),
    (SELECT coalesce(max(updated_at), '') FROM categories),
    (SELECT coalesce(max(updated_at), '') FROM media),
    (SELECT coalesce(max(updated_at), '') FROM homepage),
    (SELECT coalesce(max(updated_at), '') FROM site_settings),
    (SELECT coalesce(max(updated_at), '') FROM seo_settings),
    (SELECT coalesce(max(updated_at), '') FROM analytics_settings)
  ) AS changed";

/// Month-to-date usage of the whole account, which is what the Paid plan's included amounts count.
#[derive(Clone, Default)]
pub struct Month {
    /// End of the query window, independent of the last traffic refresh.
    pub observed_at: Option<DateTime<Utc>>,
    pub requests: Option<f64>,
    pub cpu_ms: Option<f64>,
    pub d1_rows_read: Option<f64>,
    pub d1_rows_written: Option<f64>,
    pub d1_storage_bytes: Option<f64>,
}

impl Month {
    fn from_analytics(data: &Value, end: DateTime<Utc>, storage: Option<f64>) -> Result<Self> {
        // Missing aggregates and partial sums must not become real zeroes.
        let total = |set: &str, field: &str| -> Option<f64> {
            let rows = data[set].as_array().filter(|rows| !rows.is_empty())?;
            rows.iter()
                .map(|row| row["sum"][field].as_f64().filter(|n| *n >= 0.0))
                .sum()
        };
        let month = Self {
            observed_at: Some(end),
            requests: total("workers", "requests"),
            cpu_ms: total("workers", "cpuTimeUs").map(|us| us / 1000.0),
            d1_rows_read: total("d1", "rowsRead"),
            d1_rows_written: total("d1", "rowsWritten"),
            d1_storage_bytes: storage,
        };
        if month.requests.is_none()
            && month.cpu_ms.is_none()
            && month.d1_rows_read.is_none()
            && month.d1_rows_written.is_none()
        {
            bail!("monthly usage unavailable");
        }
        Ok(month)
    }

    pub fn current_at(&self, now: DateTime<Utc>) -> bool {
        self.observed_at
            .is_some_and(|end| end <= now && end.year() == now.year() && end.month() == now.month())
    }
}

#[derive(Clone, Default)]
pub struct EnvStats {
    /// Requests and errors per hour, oldest first, 24 entries ending with the current hour.
    pub hourly: Vec<(f64, f64)>,
    pub requests: f64,
    pub errors: f64,
    pub requests_today: f64,
    pub cpu_p50_ms: f64,
    pub cpu_p99_ms: f64,
    pub chart_start: Option<DateTime<Utc>>,
    pub deployments: Vec<Deploy>,
    pub deployments_ok: bool,
    pub d1: Option<D1>,
}

impl EnvStats {
    /// A published change newer than both the last clear and the deploy (which starts an empty
    /// cache): the publish hook did not clear it. A minute of slack covers the two clocks.
    pub fn uncleared(&self) -> Option<DateTime<Utc>> {
        let d1 = self.d1.as_ref()?;
        let changed = d1.changed?;
        let last = d1
            .cleared
            .into_iter()
            .chain(Some(self.deployments.first()?.when))
            .max()?;
        (changed - last > Span::seconds(60)).then_some(changed)
    }
}

#[derive(Clone, Default)]
pub struct Cloud {
    /// For dashboard links.
    pub account: String,
    pub envs: [EnvStats; 2],
    pub month: Month,
    /// Parts that failed on the latest refresh. One failing call does not hide the rest.
    pub problems: Vec<String>,
    /// Which parts hold real numbers: loaded now, or kept from an earlier refresh.
    pub traffic_ok: bool,
    /// Whether this refresh supplied D1 and monthly totals. Older values may still be present.
    pub d1_ok: bool,
    pub month_ok: bool,
}

#[derive(Clone)]
pub struct LogEvent {
    pub time: Option<DateTime<Utc>>,
    pub level: String,
    pub trigger: String,
    pub message: String,
    pub raw: Value,
}

impl LogEvent {
    /// Where the visitor was, from Cloudflare's request.cf: (latitude, longitude, country).
    pub fn place(&self) -> Option<(f64, f64, &str)> {
        let cf = &self.raw["$workers"]["event"]["request"]["cf"];
        // Workers Logs sends the coordinates as strings.
        let num = |v: &Value| v.as_f64().or_else(|| v.as_str()?.parse().ok());
        Some((
            num(&cf["latitude"])?,
            num(&cf["longitude"])?,
            cf["country"].as_str().unwrap_or("??"),
        ))
    }
}

fn parse_deployments(result: &Value) -> Result<Vec<Deploy>> {
    let mut list = Vec::new();
    for row in result["deployments"]
        .as_array()
        .context("missing deployments")?
    {
        let when = DateTime::parse_from_rfc3339(
            row["created_on"]
                .as_str()
                .context("missing deployment time")?,
        )?
        .with_timezone(&Utc);
        let versions = row["versions"]
            .as_array()
            .filter(|v| !v.is_empty())
            .context("missing deployment versions")?;
        for version in versions {
            list.push(Deploy {
                when,
                split: versions.len() > 1
                    || version["percentage"].as_f64().is_some_and(|p| p != 100.0),
                version: version["version_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .context("missing version ID")?
                    .into(),
                source: row["source"].as_str().unwrap_or_default().into(),
            });
        }
    }
    // Keep older boundaries too, so the fifth visible version has a baseline.
    list.sort_by_key(|d| std::cmp::Reverse(d.when));
    Ok(list)
}

impl Client {
    pub fn new(token: String, account: Option<String>) -> Result<Self> {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent("zaws-cloudflare-cli")
            .build();
        let mut client = Client {
            agent: config.into(),
            retry_at: Default::default(),
            token,
            account: account.unwrap_or_default(),
        };
        if client.account.is_empty() {
            let accounts = client.get("/accounts")?;
            let list = accounts.as_array().context("no account list")?;
            match list.as_slice() {
                [one] => client.account = one["id"].as_str().unwrap_or_default().to_owned(),
                [] => bail!("The token sees no account."),
                _ => bail!("The token sees several accounts; set CLOUDFLARE_ACCOUNT_ID."),
            }
        }
        Ok(client)
    }

    fn unwrap(path: &str, body: Value) -> Result<Value> {
        if body["success"].as_bool() == Some(true) {
            return Ok(body["result"].clone());
        }
        let message = body["errors"][0]["message"]
            .as_str()
            .unwrap_or("request failed");
        Err(anyhow!("{path}: {message}"))
    }

    fn get(&self, path: &str) -> Result<Value> {
        let mut response = self
            .agent
            .get(format!("{API}{path}"))
            .header("Authorization", format!("Bearer {}", self.token))
            .call()?;
        Self::unwrap(path, response.body_mut().read_json()?)
    }

    fn post(&self, path: &str, body: Value) -> Result<Value> {
        let mut response = self
            .agent
            .post(format!("{API}{path}"))
            .header("Authorization", format!("Bearer {}", self.token))
            .send_json(body)?;
        Self::unwrap(path, response.body_mut().read_json()?)
    }

    fn graphql(&self, query: &str, variables: Value) -> Result<Value> {
        let mut response = self
            .agent
            .post(format!("{API}/graphql"))
            .header("Authorization", format!("Bearer {}", self.token))
            .send_json(json!({ "query": query, "variables": variables }))?;
        let body: Value = response.body_mut().read_json()?;
        if let Some(message) = body["errors"][0]["message"].as_str() {
            bail!("analytics: {message}");
        }
        Ok(body["data"]["viewer"]["accounts"][0].clone())
    }

    /// Everything on the dashboard except logs: traffic, CPU, quotas, D1 and the last deploy.
    pub fn cloud(&self) -> Cloud {
        let mut cloud = Cloud::default();
        let mut problems = Vec::new();

        let mut ok = |result: Result<()>| match result {
            Ok(()) => true,
            Err(err) => {
                problems.push(format!("{err:#}"));
                false
            }
        };
        cloud.traffic_ok = ok(self.traffic(&mut cloud));
        for (i, env) in ENVS.iter().enumerate() {
            let stats = &mut cloud.envs[i];
            stats.deployments_ok = ok(self
                .deployments(env.script)
                .map(|list| stats.deployments = list));
        }
        cloud.d1_ok = ok(self.d1(&mut cloud));
        cloud.month_ok = ok(self.month(&mut cloud));
        cloud.problems = problems;
        cloud.account = self.account.clone();
        cloud
    }

    fn traffic(&self, cloud: &mut Cloud) -> Result<()> {
        let now = Utc::now();
        let hour = now
            .with_minute(0)
            .and_then(|t| t.with_second(0))
            .and_then(|t| t.with_nanosecond(0))
            .unwrap_or(now);
        let start = hour - Span::hours(23);
        let midnight = now.date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc();
        let names: Vec<&str> = ENVS.iter().map(|env| env.script).collect();
        let query = r#"
          query ($account: string!, $names: [string!], $start: string!, $midnight: string!, $end: string!) {
            viewer { accounts(filter: { accountTag: $account }) {
              hourly: workersInvocationsAdaptive(limit: 10000, filter: { scriptName_in: $names, datetime_geq: $start, datetime_leq: $end }) {
                sum { requests errors }
                quantiles { cpuTimeP50 cpuTimeP99 }
                dimensions { datetimeHour scriptName }
              }
              today: workersInvocationsAdaptive(limit: 10000, filter: { datetime_geq: $midnight, datetime_leq: $end }) {
                sum { requests }
                dimensions { scriptName }
              }
            } }
          }"#;
        let data = self.graphql(
            query,
            json!({ "account": self.account, "names": names, "start": start.to_rfc3339(), "midnight": midnight.to_rfc3339(), "end": now.to_rfc3339() }),
        )?;

        for (i, env) in ENVS.iter().enumerate() {
            let stats = &mut cloud.envs[i];
            stats.chart_start = Some(start);
            stats.hourly = vec![(0.0, 0.0); 24];
            let (mut cpu50, mut cpu99, mut weight) = (0.0, 0.0, 0.0);
            for row in data["hourly"].as_array().into_iter().flatten() {
                if row["dimensions"]["scriptName"] != env.script {
                    continue;
                }
                let at = row["dimensions"]["datetimeHour"]
                    .as_str()
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok());
                let Some(slot) = at.map(|t| (t.with_timezone(&Utc) - start).num_hours()) else {
                    continue;
                };
                let requests = row["sum"]["requests"].as_f64().unwrap_or(0.0);
                let errors = row["sum"]["errors"].as_f64().unwrap_or(0.0);
                if let Some(entry) = usize::try_from(slot)
                    .ok()
                    .and_then(|s| stats.hourly.get_mut(s))
                {
                    entry.0 += requests;
                    entry.1 += errors;
                }
                stats.requests += requests;
                stats.errors += errors;
                // Hourly quantiles weighted by traffic: an estimate, not the exact 24-hour quantile.
                // cpuTime is reported in microseconds.
                cpu50 += row["quantiles"]["cpuTimeP50"].as_f64().unwrap_or(0.0) * requests;
                cpu99 += row["quantiles"]["cpuTimeP99"].as_f64().unwrap_or(0.0) * requests;
                weight += requests;
            }
            if weight > 0.0 {
                stats.cpu_p50_ms = cpu50 / weight / 1000.0;
                stats.cpu_p99_ms = cpu99 / weight / 1000.0;
            }
        }
        for row in data["today"].as_array().into_iter().flatten() {
            let requests = row["sum"]["requests"].as_f64().unwrap_or(0.0);
            if let Some(i) = ENVS
                .iter()
                .position(|env| row["dimensions"]["scriptName"] == env.script)
            {
                cloud.envs[i].requests_today += requests;
            }
        }
        Ok(())
    }

    fn deployments(&self, script: &str) -> Result<Vec<Deploy>> {
        let result = self.get(&format!(
            "/accounts/{}/workers/scripts/{script}/deployments",
            self.account
        ))?;
        parse_deployments(&result)
    }

    fn d1(&self, cloud: &mut Cloud) -> Result<()> {
        let list = self.get(&format!(
            "/accounts/{}/d1/database?per_page=100",
            self.account
        ))?;
        let all = list.as_array().context("missing D1 database list")?;
        cloud.month.d1_storage_bytes = all.iter().map(|db| db["file_size"].as_f64()).sum();
        for (i, env) in ENVS.iter().enumerate() {
            if let Some(db) = all.iter().find(|db| db["name"] == env.script) {
                let uuid = db["uuid"].as_str().unwrap_or_default();
                let result = self.post(
                    &format!("/accounts/{}/d1/database/{uuid}/query", self.account),
                    json!({ "sql": CACHE_SQL }),
                )?;
                let row = &result[0]["results"][0];
                cloud.envs[i].d1 = Some(D1 {
                    uuid: uuid.into(),
                    size_bytes: db["file_size"].as_f64().unwrap_or(0.0),
                    cleared: row["cleared"]
                        .as_i64()
                        .and_then(DateTime::from_timestamp_millis),
                    changed: row["changed"]
                        .as_str()
                        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                        .map(|t| t.with_timezone(&Utc)),
                });
            }
        }
        Ok(())
    }

    /// Requests, CPU time and D1 rows since the first of the month (UTC), for the whole account.
    fn month(&self, cloud: &mut Cloud) -> Result<()> {
        let now = Utc::now();
        let first = now.date_naive().with_day(1).unwrap_or(now.date_naive());
        let query = r#"
          query ($account: string!, $start: string!, $end: string!, $first: Date!, $today: Date!) {
            viewer { accounts(filter: { accountTag: $account }) {
              workers: workersInvocationsAdaptive(limit: 10000, filter: { datetime_geq: $start, datetime_leq: $end }) {
                sum { requests cpuTimeUs }
              }
              d1: d1AnalyticsAdaptiveGroups(limit: 10000, filter: { date_geq: $first, date_leq: $today }) {
                sum { rowsRead rowsWritten }
              }
            } }
          }"#;
        let data = self.graphql(
            query,
            json!({
                "account": self.account,
                "start": first.and_hms_opt(0, 0, 0).unwrap().and_utc().to_rfc3339(),
                "end": now.to_rfc3339(),
                "first": first.to_string(),
                "today": now.date_naive().to_string(),
            }),
        )?;
        cloud.month = Month::from_analytics(&data, now, cloud.month.d1_storage_bytes)?;
        Ok(())
    }

    pub fn logs(&self, script: &str) -> Result<Vec<LogEvent>> {
        let now = Utc::now();
        let body = log_body(script, now - Span::hours(24), now, "");
        Ok(collect_pages(body, 1, |body| self.log_page(body))?.events)
    }

    fn log_page(&self, body: Value) -> Result<Value> {
        if let Some(until) = *self.retry_at.lock().unwrap()
            && until > Utc::now()
        {
            return Err(RateLimit(until).into());
        }
        let path = format!(
            "/accounts/{}/workers/observability/telemetry/query",
            self.account
        );
        let mut response = self
            .agent
            .post(format!("{API}{path}"))
            .header("Authorization", format!("Bearer {}", self.token))
            .send_json(body)?;
        if response.status().as_u16() == 429 {
            let delay = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(60)
                .clamp(1, 86400);
            let until = Utc::now() + Span::seconds(delay);
            *self.retry_at.lock().unwrap() = Some(until);
            return Err(RateLimit(until).into());
        }
        Self::unwrap("Workers Logs", response.body_mut().read_json()?)
    }

    pub fn performance(
        &self,
        env: usize,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<crate::performance::Report> {
        let base = log_body(ENVS[env].script, from, to, "");
        crate::performance::load(&base, |body| self.log_page(body))
    }

    /// One small read per token permission the dashboard needs, each judged on its own.
    pub fn permissions(&self) -> [(&'static str, Result<()>); 4] {
        let now = Utc::now();
        let analytics = r#"query ($account: string!, $from: string!, $to: string!) {
            viewer { accounts(filter: { accountTag: $account }) {
              workersInvocationsAdaptive(limit: 1, filter: { datetime_geq: $from, datetime_leq: $to }) { sum { requests } }
            } } }"#;
        let mut logs = log_body(ENVS[0].script, now - Span::minutes(5), now, "");
        logs["limit"] = json!(1);
        [
            (
                "Account Analytics",
                self.graphql(
                    analytics,
                    json!({"account":self.account,"from":(now - Span::minutes(5)).to_rfc3339(),"to":now.to_rfc3339()}),
                )
                .map(drop),
            ),
            (
                "Workers Scripts",
                self.deployments(ENVS[0].script).map(drop),
            ),
            (
                "D1",
                self.get(&format!("/accounts/{}/d1/database", self.account))
                    .map(drop),
            ),
            ("Workers Observability", self.log_page(logs).map(drop)),
        ]
    }

    pub fn d1_queries(
        &self,
        env: usize,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<crate::d1::Report> {
        let list = self.get(&format!(
            "/accounts/{}/d1/database?per_page=100",
            self.account
        ))?;
        let db = list
            .as_array()
            .and_then(|all| all.iter().find(|db| db["name"] == ENVS[env].script))
            .and_then(|db| db["uuid"].as_str())
            .context("D1 database not found")?;
        let data = self.graphql(
            crate::d1::GRAPHQL,
            json!({"account":self.account,"db":db,"from":from.to_rfc3339(),"to":to.to_rfc3339(),
                "limit":crate::d1::LIMIT}),
        )?;
        crate::d1::parse(&data)
    }

    pub fn compare(&self, env: usize, windows: Windows) -> Result<Report> {
        let script = ENVS[env].script;
        let query = r#"
          query ($account: string!, $script: string!, $a: string!, $b: string!, $c: string!, $d: string!) {
            viewer { accounts(filter: { accountTag: $account }) {
              before: workersInvocationsAdaptive(limit: 1, filter: { scriptName: $script, datetime_geq: $a, datetime_lt: $b }) {
                sum { requests errors }
                quantiles { cpuTimeP50 cpuTimeP99 }
              }
              after: workersInvocationsAdaptive(limit: 1, filter: { scriptName: $script, datetime_geq: $c, datetime_lt: $d }) {
                sum { requests errors }
                quantiles { cpuTimeP50 cpuTimeP99 }
              }
            } }
          }"#;
        let data = self.graphql(
            query,
            json!({"account":self.account,"script":script,
            "a":windows.before.0.to_rfc3339(),"b":windows.before.1.to_rfc3339(),
            "c":windows.after.0.to_rfc3339(),"d":windows.after.1.to_rfc3339()}),
        )?;
        let body = log_body(script, windows.before.0, windows.after.1, "");
        let logs = collect_pages(body, HISTORY_PAGES, |body| self.log_page(body))
            .map_err(|e| e.to_string());
        Ok(Report::new(&data, windows, logs))
    }

    pub fn history(&self, query: &LogQuery) -> Result<LogPage> {
        let mut body = log_body(ENVS[query.env].script, query.from, query.to, &query.text);
        for (key, value) in [
            ("$workers.scriptVersion.id", &query.version),
            ("$metadata.requestId", &query.request_id),
        ] {
            if let Some(value) = value {
                body["parameters"]["filters"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({
                        "key":key,"operation":"eq","type":"string","value":value
                    }));
            }
        }
        collect_pages(body, HISTORY_PAGES, |body| self.log_page(body))
    }
}

pub const HISTORY_PAGES: usize = 4;

#[derive(Debug)]
pub struct RateLimit(pub DateTime<Utc>);

impl std::fmt::Display for RateLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Rate limited until {} UTC", self.0.format("%H:%M:%S"))
    }
}
impl std::error::Error for RateLimit {}

#[derive(Clone)]
pub struct LogQuery {
    pub env: usize,
    pub generation: u64,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub text: String,
    pub version: Option<String>,
    pub request_id: Option<String>,
}

pub struct LogPage {
    pub events: Vec<LogEvent>,
    pub limited: bool,
}

fn log_body(script: &str, from: DateTime<Utc>, to: DateTime<Utc>, text: &str) -> Value {
    let mut body = json!({
        "queryId": "zaws-recent-events", "dry": true, "view": "events",
        "limit": LOG_LIMIT,
        "timeframe": { "from": from.timestamp_millis(), "to": to.timestamp_millis() },
        "parameters": {
            "filters": [{ "key": "$metadata.service", "operation": "eq", "type": "string", "value": script }],
        },
    });
    if !text.is_empty() {
        body["parameters"]["needle"] = json!({"value": text, "isRegex": false, "matchCase": false});
    }
    body
}

fn collect_pages(
    mut body: Value,
    pages: usize,
    mut fetch: impl FnMut(Value) -> Result<Value>,
) -> Result<LogPage> {
    let mut events = Vec::new();
    let mut seen = HashSet::new();
    let mut cursors = HashSet::new();
    let mut limited = false;
    for _ in 0..pages {
        let result = fetch(body.clone())?;
        let rows = result["events"]["events"]
            .as_array()
            .context("missing log events")?;
        for row in rows {
            if let Some(id) = event_id(row)
                && !seen.insert(id.to_owned())
            {
                continue;
            }
            events.push(LogEvent::from(row));
        }
        limited = rows.len() >= LOG_LIMIT;
        if !limited {
            break;
        }
        let Some(cursor) = rows.last().and_then(event_id) else {
            break;
        };
        if !cursors.insert(cursor.to_owned()) {
            break;
        }
        body["offset"] = json!(cursor);
        body["offsetDirection"] = json!("next");
    }
    events.sort_by_key(|e| std::cmp::Reverse(e.time));
    Ok(LogPage { events, limited })
}

fn event_id(raw: &Value) -> Option<&str> {
    raw["$metadata"]["id"].as_str().filter(|id| !id.is_empty())
}

impl From<&Value> for LogEvent {
    fn from(raw: &Value) -> Self {
        let meta = &raw["$metadata"];
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let message = [&meta["error"], &meta["message"]]
            .into_iter()
            .map(text)
            .find(|m| !m.is_empty())
            .unwrap_or_else(|| text(&raw["$workers"]["outcome"]));
        LogEvent {
            time: raw["timestamp"]
                .as_i64()
                .and_then(DateTime::from_timestamp_millis),
            level: text(&meta["level"]),
            trigger: text(&meta["trigger"]),
            message,
            raw: raw.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_visitor_place_from_string_coordinates() {
        let event =
            |cf: Value| LogEvent::from(&json!({"$workers":{"event":{"request":{"cf":cf}}}}));
        let place = event(json!({"latitude":"52.15","longitude":"21.0","country":"PL"}));
        assert_eq!(place.place(), Some((52.15, 21.0, "PL")));
        assert_eq!(event(json!({"country":"PL"})).place(), None);
    }

    #[test]
    fn distinguishes_missing_totals_from_zero_and_converts_cpu() {
        let now = Utc::now();
        let data = json!({"workers":[{"sum":{"requests":0,"cpuTimeUs":1200}}],
            "d1":[{"sum":{"rowsRead":2,"rowsWritten":0}},{"sum":{"rowsRead":4}}]});
        let month = Month::from_analytics(&data, now, None).unwrap();
        assert_eq!(month.requests, Some(0.0));
        assert_eq!(month.cpu_ms, Some(1.2));
        assert_eq!(month.d1_rows_read, Some(6.0));
        assert_eq!(month.d1_rows_written, None);
        assert!(Month::from_analytics(&json!({"workers":[],"d1":null}), now, Some(0.0)).is_err());
    }

    #[test]
    fn history_uses_stable_cursors_and_deduplicates_by_event_id() {
        let now = Utc::now();
        let body = log_body("staging", now - Span::hours(1), now, "failure");
        let row = |id: usize| json!({"timestamp":42, "$metadata":{"id":id.to_string(),"message":"failure"}});
        let rows = (0..LOG_LIMIT).map(row).collect::<Vec<_>>();
        let mut calls = 0;
        let result = collect_pages(body.clone(), HISTORY_PAGES, |page| {
            calls += 1;
            assert_eq!(page["timeframe"], body["timeframe"]);
            assert_eq!(page["parameters"]["needle"]["value"], "failure");
            if calls == 1 {
                return Ok(json!({"events":{"events":rows}}));
            }
            assert_eq!(page["offset"], (LOG_LIMIT - 1).to_string());
            Ok(json!({"events":{"events":[row(LOG_LIMIT-1),row(LOG_LIMIT)]}}))
        })
        .unwrap();
        assert_eq!(result.events.len(), LOG_LIMIT + 1);
        assert!(!result.limited);
        let mut calls = 0;
        let result = collect_pages(body, HISTORY_PAGES, |_| {
            calls += 1;
            Ok(json!({"events":{"events":rows}}))
        })
        .unwrap();
        assert!(result.limited);
        assert_eq!(calls, 2);
        assert_eq!(result.events.len(), LOG_LIMIT);
    }

    #[test]
    #[ignore]
    fn live_performance_queries() -> Result<()> {
        let c = Client::new(
            crate::config::token().context("missing Cloudflare token")?,
            crate::config::account_id(),
        )?;
        let now = Utc::now();
        let data = c.performance(0, now - Span::hours(24), now)?;
        println!(
            "{} routes, {} slow requests, partial: {:?}",
            data.routes.len(),
            data.slow.len(),
            data.partial
        );
        println!(
            "Complete timing rows: {}",
            data.routes
                .iter()
                .filter(|r| r.values[3..9].iter().all(Option::is_some))
                .count()
        );
        assert!(data.routes.iter().all(|r| !r.name.contains('?')));
        assert!(
            data.slow
                .windows(2)
                .all(|pair| pair[0].wall >= pair[1].wall)
        );
        if let Some(slow) = data.slow.first() {
            let page = c.history(&LogQuery {
                env: 0,
                generation: 0,
                from: now - Span::hours(24),
                to: now,
                text: String::new(),
                version: None,
                request_id: Some(slow.id.clone()),
            })?;
            assert!(!page.events.is_empty());
            assert!(
                page.events
                    .iter()
                    .all(|e| e.raw["$metadata"]["requestId"] == slow.id)
            );
            println!("Slow request lookup passed");
        }
        for (i, key) in crate::performance::LABELS.iter().enumerate() {
            println!(
                "{key} present: {}",
                data.routes.iter().any(|r| r.values[i].is_some())
            );
        }
        Ok(())
    }

    #[test]
    #[ignore]
    fn live_d1_queries() -> Result<()> {
        let c = Client::new(
            crate::config::token().context("missing Cloudflare token")?,
            crate::config::account_id(),
        )?;
        let now = Utc::now();
        for (env, info) in ENVS.iter().enumerate() {
            let data = c.d1_queries(env, now - Span::hours(24), now)?;
            println!(
                "{}: {} patterns, partial: {:?}",
                info.name,
                data.patterns.len(),
                data.partial
            );
            for p in data.patterns.iter().take(8) {
                println!("  {:<32} {:?} scan={}", p.label, p.values, p.scan());
            }
            // Our own cache check holds a LIKE literal; it must not survive.
            assert!(data.patterns.iter().all(|p| !p.sql.contains('\'')));
        }
        Ok(())
    }

    #[test]
    #[ignore]
    fn live_deployment_queries() -> Result<()> {
        let client = Client::new(
            crate::config::token().context("missing Cloudflare token")?,
            crate::config::account_id(),
        )?;
        let list = client.deployments(ENVS[0].script)?;
        let now = Utc::now();
        let latest = list.first().context("no production deployment")?;
        let page = client.history(&LogQuery {
            env: 0,
            generation: 0,
            from: latest.when.max(now - Span::hours(1)),
            to: now,
            text: String::new(),
            version: Some(latest.version.clone()),
            request_id: None,
        })?;
        assert!(
            page.events
                .iter()
                .all(|e| e.raw["$workers"]["scriptVersion"]["id"] == latest.version)
        );
        let windows = (0..5)
            .find_map(|i| Windows::new(&list, i, now).ok())
            .context("no comparable deployment")?;
        let report = client.compare(0, windows)?;
        println!(
            "Version filter returned events: {}. Request counts available: {} / {}. CPU available: {} / {}.",
            !page.events.is_empty(),
            report.before.requests.is_some(),
            report.after.requests.is_some(),
            report.before.p99_ms.is_some(),
            report.after.p99_ms.is_some()
        );
        if let Err(why) = report.samples {
            println!("Log detail unavailable: {why}");
        }
        Ok(())
    }

    #[test]
    fn deployments_preserve_full_ids_and_split_rollouts() {
        let rows = json!({"deployments":[
            {"created_on":"2026-01-01T00:00:00Z","versions":[{"version_id":"12345678-full"}]},
            {"created_on":"2026-01-02T00:00:00Z","versions":[{"version_id":"x","percentage":10},{"version_id":"y","percentage":90}]}
        ]});
        let list = parse_deployments(&rows).unwrap();
        assert_eq!(list.len(), 3);
        assert!(list[0].split && list[1].split && !list[2].split);
        assert_eq!(list[2].version, "12345678-full");
        assert!(parse_deployments(&json!({"deployments":[{}]})).is_err());
    }

    fn stats(changed: i64, cleared: Option<i64>, deploy: i64) -> EnvStats {
        let at = |m: i64| DateTime::from_timestamp(m * 60, 0).unwrap();
        EnvStats {
            d1: Some(D1 {
                uuid: String::new(),
                size_bytes: 0.0,
                cleared: cleared.map(at),
                changed: Some(at(changed)),
            }),
            deployments: vec![Deploy {
                when: at(deploy),
                ..Deploy::default()
            }],
            ..EnvStats::default()
        }
    }

    #[test]
    fn cache_is_stale_only_after_a_change_nothing_cleared() {
        assert!(
            stats(100, Some(100), 10).uncleared().is_none(),
            "cleared on publish"
        );
        assert!(
            stats(105, Some(100), 10).uncleared().is_some(),
            "publish not cleared"
        );
        assert!(
            stats(105, Some(100), 110).uncleared().is_none(),
            "deploy started afresh"
        );
        assert!(
            stats(105, None, 10).uncleared().is_some(),
            "never cleared since deploy"
        );
        // Within the minute of slack: 60 s is not past it.
        assert!(stats(101, Some(100), 10).uncleared().is_none());
    }
}
