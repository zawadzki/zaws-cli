//! Cloudflare REST and GraphQL calls. Every call is read-only.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Datelike, Duration as Span, Timelike, Utc};
use serde_json::{Value, json};

use crate::config::{ENVS, LOG_LIMIT};

const API: &str = "https://api.cloudflare.com/client/v4";

pub struct Client {
    agent: ureq::Agent,
    token: String,
    pub account: String,
}

#[derive(Clone, Default)]
pub struct Deploy {
    pub when: Option<DateTime<Utc>>,
    pub source: String,
    pub version: String,
}

#[derive(Clone, Default)]
pub struct D1 {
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
    pub requests: f64,
    pub cpu_ms: f64,
    pub d1_rows_read: f64,
    pub d1_rows_written: f64,
    pub d1_storage_bytes: f64,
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
    pub deploy: Option<Deploy>,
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
            .chain(self.deploy.as_ref()?.when)
            .max()?;
        (changed - last > Span::seconds(60)).then_some(changed)
    }
}

#[derive(Clone, Default)]
pub struct Cloud {
    pub envs: [EnvStats; 2],
    pub month: Month,
    /// Parts that failed on the latest refresh. One failing call does not hide the rest.
    pub problems: Vec<String>,
    /// Which parts hold real numbers: loaded now, or kept from an earlier refresh.
    pub traffic_ok: bool,
    pub deploys_ok: bool,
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

impl Client {
    pub fn new(token: String, account: Option<String>) -> Result<Self> {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent("zaws-cloudflare-cli")
            .build();
        let mut client = Client {
            agent: config.into(),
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
        cloud.deploys_ok = true;
        for (i, env) in ENVS.iter().enumerate() {
            let deploy = self.deploy(env.script).map(|d| cloud.envs[i].deploy = d);
            cloud.deploys_ok &= ok(deploy);
        }
        cloud.d1_ok = ok(self.d1(&mut cloud));
        cloud.month_ok = ok(self.month(&mut cloud));
        cloud.problems = problems;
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

    fn deploy(&self, script: &str) -> Result<Option<Deploy>> {
        let result = self.get(&format!(
            "/accounts/{}/workers/scripts/{script}/deployments",
            self.account
        ))?;
        let Some(latest) = result["deployments"]
            .as_array()
            .and_then(|list| list.first())
        else {
            return Ok(None);
        };
        Ok(Some(Deploy {
            when: latest["created_on"]
                .as_str()
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.with_timezone(&Utc)),
            source: latest["source"].as_str().unwrap_or("").to_owned(),
            version: latest["versions"][0]["version_id"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(8)
                .collect(),
        }))
    }

    fn d1(&self, cloud: &mut Cloud) -> Result<()> {
        let list = self.get(&format!(
            "/accounts/{}/d1/database?per_page=100",
            self.account
        ))?;
        let all = list.as_array().cloned().unwrap_or_default();
        cloud.month.d1_storage_bytes = all.iter().filter_map(|db| db["file_size"].as_f64()).sum();
        for (i, env) in ENVS.iter().enumerate() {
            if let Some(db) = all.iter().find(|db| db["name"] == env.script) {
                let uuid = db["uuid"].as_str().unwrap_or_default();
                let result = self.post(
                    &format!("/accounts/{}/d1/database/{uuid}/query", self.account),
                    json!({ "sql": CACHE_SQL }),
                )?;
                let row = &result[0]["results"][0];
                cloud.envs[i].d1 = Some(D1 {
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
        let total = |set: &str, field: &str| -> f64 {
            data[set]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| row["sum"][field].as_f64())
                .sum()
        };
        cloud.month.requests = total("workers", "requests");
        cloud.month.cpu_ms = total("workers", "cpuTimeUs") / 1000.0;
        cloud.month.d1_rows_read = total("d1", "rowsRead");
        cloud.month.d1_rows_written = total("d1", "rowsWritten");
        Ok(())
    }

    /// The newest `LOG_LIMIT` Workers Logs events of the last 24 hours. Cloudflare asks for the Workers
    /// Observability Write permission even for this read-only query.
    pub fn logs(&self, script: &str) -> Result<Vec<LogEvent>> {
        let now = Utc::now().timestamp_millis();
        let body = json!({
            "queryId": "zaws-recent-events",
            "dry": true,
            "view": "events",
            "limit": LOG_LIMIT,
            "timeframe": { "from": now - 24 * 3600 * 1000, "to": now },
            "parameters": {
                "filters": [{ "key": "$metadata.service", "operation": "eq", "type": "string", "value": script }],
            },
        });
        let result = self.post(
            &format!(
                "/accounts/{}/workers/observability/telemetry/query",
                self.account
            ),
            body,
        )?;
        let mut events: Vec<LogEvent> = result["events"]["events"]
            .as_array()
            .into_iter()
            .flatten()
            .map(LogEvent::from)
            .collect();
        events.sort_by_key(|e| std::cmp::Reverse(e.time));
        Ok(events)
    }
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

    fn stats(changed: i64, cleared: Option<i64>, deploy: i64) -> EnvStats {
        let at = |m: i64| DateTime::from_timestamp(m * 60, 0).unwrap();
        EnvStats {
            d1: Some(D1 {
                size_bytes: 0.0,
                cleared: cleared.map(at),
                changed: Some(at(changed)),
            }),
            deploy: Some(Deploy {
                when: Some(at(deploy)),
                ..Deploy::default()
            }),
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
