//! Compare complete UTC minutes without mixing adjacent Worker deployments.

use std::collections::{BTreeSet, HashSet};

use chrono::{DateTime, Duration, Timelike, Utc};
use serde_json::Value;

use crate::cf::{Deploy, LogEvent, LogPage};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Windows {
    /// Half-open ranges. The minute containing the rollout is excluded.
    pub before: (DateTime<Utc>, DateTime<Utc>),
    pub after: (DateTime<Utc>, DateTime<Utc>),
}

fn minute(t: DateTime<Utc>) -> DateTime<Utc> {
    t.with_second(0).unwrap().with_nanosecond(0).unwrap()
}

impl Windows {
    pub fn new(list: &[Deploy], index: usize, now: DateTime<Utc>) -> Result<Self, &'static str> {
        let selected = list.get(index).ok_or("no deployment")?;
        let previous = list.get(index + 1).ok_or("no earlier deployment")?;
        if selected.split || previous.split {
            return Err("split rollout");
        }
        if selected.version == previous.version {
            return Err("unchanged version");
        }
        let end = minute(selected.when);
        let start = end + Duration::minutes(1);
        let earliest = minute(previous.when) + Duration::minutes(1);
        let latest = index
            .checked_sub(1)
            .map(|i| minute(list[i].when))
            .unwrap_or_else(|| minute(now))
            .min(minute(now));
        let span = (end - earliest).min(latest - start).min(Duration::hours(1));
        if span <= Duration::zero() {
            return Err("no complete minutes on both sides");
        }
        Ok(Self {
            before: (end - span, end),
            after: (start, start + span),
        })
    }
}

#[derive(Default, Debug)]
pub struct Metrics {
    pub requests: Option<f64>,
    pub errors: Option<f64>,
    pub p50_ms: Option<f64>,
    pub p99_ms: Option<f64>,
}

impl Metrics {
    pub fn from_rows(rows: &Value) -> Self {
        // With no dimensions the quantiles describe the entire window.
        let Some([row]) = rows.as_array().map(Vec::as_slice) else {
            return Self::default();
        };
        let sum = &row["sum"];
        let cpu = |key: &str| {
            row["quantiles"][key]
                .as_f64()
                .filter(|v| *v >= 0.0)
                .map(|v| v / 1000.0)
        };
        Self {
            requests: sum["requests"].as_f64().filter(|v| *v >= 0.0),
            errors: sum["errors"].as_f64().filter(|v| *v >= 0.0),
            p50_ms: cpu("cpuTimeP50"),
            p99_ms: cpu("cpuTimeP99"),
        }
    }

    pub fn error_rate(&self) -> Option<f64> {
        let n = self.requests.filter(|n| *n > 0.0)?;
        self.errors
            .filter(|errors| *errors <= n)
            .map(|errors| errors / n)
    }
}

#[derive(Default)]
pub struct Sample {
    pub hits: usize,
    pub recorded: usize,
    pub exceptions: BTreeSet<String>,
    pub events: usize,
}

impl Sample {
    fn collect(events: &[LogEvent], (from, to): (DateTime<Utc>, DateTime<Utc>)) -> Self {
        let mut sample = Self::default();
        let mut seen = HashSet::new();
        for e in events
            .iter()
            .filter(|e| e.time.is_some_and(|t| t >= from && t < to))
        {
            sample.events += 1;
            let workers = &e.raw["$workers"];
            let mut messages = [&workers["exception"], &e.raw["exception"]]
                .into_iter()
                .chain(
                    [&workers["exceptions"], &e.raw["exceptions"]]
                        .into_iter()
                        .filter_map(Value::as_array)
                        .flatten(),
                )
                .filter_map(|v| {
                    v["message"]
                        .as_str()
                        .or_else(|| v.as_str())
                        .or_else(|| v["name"].as_str())
                })
                .peekable();
            let fallback = (messages.peek().is_none() && workers["outcome"] == "exception")
                .then_some(e.message.as_str());
            for message in messages.chain(fallback) {
                if let Some(first) = message
                    .lines()
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "exception" && !s.starts_with("at "))
                {
                    sample.exceptions.insert(first.to_owned());
                }
            }
            let headers = &workers["event"]["response"]["headers"];
            let Some(status) = ["x-opennext-cache", "x-nextjs-cache"]
                .into_iter()
                .find_map(|key| {
                    headers
                        .as_object()?
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(key))?
                        .1
                        .as_str()
                })
            else {
                continue;
            };
            let hit = match status.to_ascii_uppercase().as_str() {
                "HIT" => true,
                "MISS" | "STALE" => false,
                _ => continue,
            };
            if let Some(id) = e.raw["$metadata"]["requestId"]
                .as_str()
                .filter(|id| !id.is_empty())
                && !seen.insert(id)
            {
                continue;
            }
            sample.recorded += 1;
            sample.hits += usize::from(hit);
        }
        sample
    }
}

pub struct Report {
    pub before: Metrics,
    pub after: Metrics,
    pub samples: Result<[Sample; 2], String>,
}

impl Report {
    pub fn new(data: &Value, windows: Windows, logs: Result<LogPage, String>) -> Self {
        let samples = logs.and_then(|page| {
            if page.limited {
                return Err("log sample truncated".into());
            }
            Ok([
                Sample::collect(&page.events, windows.before),
                Sample::collect(&page.events, windows.after),
            ])
        });
        Self {
            before: Metrics::from_rows(&data["before"]),
            after: Metrics::from_rows(&data["after"]),
            samples,
        }
    }

    pub fn enough(&self, minimum: u64) -> bool {
        [&self.before, &self.after]
            .iter()
            .all(|m| m.requests.is_some_and(|v| v >= minimum as f64 && v > 0.0))
    }

    pub fn warnings(&self, minimum: u64) -> Vec<&'static str> {
        let mut warnings = Vec::new();
        if !self.enough(minimum) {
            return warnings;
        }
        if let (Some(a), Some(b)) = (self.before.error_rate(), self.after.error_rate())
            && (b - a) * 100.0 >= 1.0 - 1e-10
        {
            warnings.push("error rate");
        }
        if let (Some(a), Some(b)) = (self.before.p99_ms, self.after.p99_ms)
            && b >= a * 1.25
            && b - a >= 1.0
        {
            warnings.push("CPU p99");
        }
        if let Ok([a, b]) = &self.samples
            && a.recorded >= minimum as usize
            && b.recorded >= minimum as usize
            && 100.0 * a.hits as f64 / a.recorded as f64 - 100.0 * b.hits as f64 / b.recorded as f64
                >= 10.0
        {
            warnings.push("cache hit rate");
        }
        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(m: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(m * 60 + 20, 0).unwrap()
    }
    fn deploy(m: i64) -> Deploy {
        Deploy {
            when: at(m),
            version: m.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn clips_both_windows_at_neighboring_deployments_and_now() {
        let list = [deploy(110), deploy(100), deploy(60)];
        let w = Windows::new(&list, 1, at(200)).unwrap();
        assert_eq!(w.before, (minute(at(91)), minute(at(100))));
        assert_eq!(w.after, (minute(at(101)), minute(at(110))));
        let w = Windows::new(&list, 0, at(114)).unwrap();
        assert_eq!(w.before.1 - w.before.0, Duration::minutes(3));
        assert_eq!(w.after.1, minute(at(114)));
        assert!(Windows::new(&list, 2, at(200)).is_err());
        assert!(Windows::new(&list, 0, at(111)).is_err());
        assert!(Windows::new(&[deploy(110), deploy(109)], 0, at(200)).is_err());
        let mut mixed = list;
        mixed[1].split = true;
        assert!(Windows::new(&mixed, 0, at(200)).is_err());
        assert!(Windows::new(&mixed, 1, at(200)).is_err());
    }

    #[test]
    fn log_comparison_skips_rollout_duplicates_and_partial_pages() {
        let w = Windows::new(&[deploy(100), deploy(1)], 0, at(200)).unwrap();
        let event = |time: i64, id: &str, status: &str, message: &str| {
            LogEvent::from(&json!({
                "timestamp":at(time).timestamp_millis(),"$metadata":{"requestId":id},
                "$workers":{"exceptions":[{"message":"common"},{"message":message}],
                    "event":{"response":{"headers":{"X-OpenNext-Cache":status}}}}
            }))
        };
        let events = vec![
            event(99, "a", "HIT", "old"),
            event(99, "a", "HIT", "old"),
            event(100, "b", "MISS", "during"),
            event(101, "c", "MISS", "new"),
            event(161, "d", "HIT", "outside"),
        ];
        let data = json!({"before":[{"sum":{"requests":100}}],"after":[{"sum":{"requests":100}}]});
        let report = Report::new(
            &data,
            w,
            Ok(LogPage {
                events: events.clone(),
                limited: false,
            }),
        );
        let [a, b] = report.samples.as_ref().unwrap();
        assert_eq!((a.recorded, a.hits, b.recorded, b.hits), (1, 1, 1, 0));
        assert_eq!(
            b.exceptions.difference(&a.exceptions).collect::<Vec<_>>(),
            ["new"]
        );
        assert_eq!(report.warnings(1), ["cache hit rate"]);
        assert!(report.warnings(2).is_empty());
        let partial = Report::new(
            &data,
            w,
            Ok(LogPage {
                events,
                limited: true,
            }),
        );
        assert!(partial.samples.is_err() && partial.warnings(1).is_empty());
        assert_eq!(partial.before.requests, Some(100.0));
    }

    #[test]
    fn quiet_or_missing_windows_cannot_trigger_warnings() {
        let w = Windows::new(&[deploy(100), deploy(1)], 0, at(200)).unwrap();
        assert_eq!(w.after.1 - w.after.0, Duration::hours(1));
        let row = |n: u64, errors: u64, cpu: u64| json!([{"sum":{"requests":n,"errors":errors},"quantiles":{"cpuTimeP99":cpu}}]);
        for before in [json!([]), json!(null), row(0, 0, 0), row(9, 0, 1000)] {
            let r = Report::new(
                &json!({"before":before,"after":row(100,50,9000)}),
                w,
                Err("no logs".into()),
            );
            assert!(!r.enough(10) && r.warnings(10).is_empty());
        }
        let r = Report::new(
            &json!({"before":row(100,0,1000),"after":row(100,5,9000)}),
            w,
            Err("no logs".into()),
        );
        assert_eq!(r.warnings(100), ["error rate", "CPU p99"]);
        assert!(r.warnings(101).is_empty());
        assert_eq!(r.after.p99_ms, Some(9.0));
        assert!(r.after.p50_ms.is_none());
    }
}
