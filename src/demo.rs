//! Sample data for the tests and `zaws-cli demo`. Nothing here reaches the network or the
//! user's files: the demo answers the dashboard's queries itself and keeps history in memory.
use std::sync::mpsc::{Receiver, Sender};
use std::thread;

use chrono::{Duration, Utc};
use serde_json::json;

use crate::app::{App, Msg};
use crate::cf::{Cloud, D1, Deploy, EnvStats, LogEvent, LogPage};
use crate::config::CHECKS;
use crate::health::{Cache, Probe};
use crate::history::{Round, Store};

/// The tests' dashboard: production healthy for 30 rounds, traffic, a deploy, D1 and two log events.
pub fn sample() -> App {
    let mut app = App::new();
    let probes = |slow: bool| {
        CHECKS
            .iter()
            .map(|&(_, path, expected)| Probe {
                result: Ok((expected, if slow { 2100 } else { 180 })),
                expected,
                locked: false,
                cache: ["/", "/blog"].contains(&path).then_some(Cache::Hit),
                missed_again: false,
                headers_ms: Some(73),
                issue: None,
                content: Default::default(),
            })
            .collect::<Vec<_>>()
    };
    for round in 0..30 {
        for (n, mut probe) in probes(false).into_iter().enumerate() {
            // Earlier rounds vary, so the latency history has a shape; the last one reads 180 ms.
            if round < 29 {
                probe.result = Ok((probe.expected, 110 + (round * 37 + n * 53) as u64 % 150));
            }
            app.update(Msg::Health(0, n, probe));
        }
    }
    let mut stats = EnvStats {
        hourly: (0..24)
            .map(|h| {
                (
                    40.0 + (h as f64 * 0.7).sin() * 30.0 + h as f64 * 3.0,
                    if h == 20 { 4.0 } else { 0.0 },
                )
            })
            .collect(),
        cpu_p50_ms: 2.4,
        cpu_p99_ms: 7.9,
        chart_start: Some(Utc::now() - chrono::Duration::hours(23)),
        deployments_ok: true,
        deployments: vec![Deploy {
            when: Utc::now() - chrono::Duration::minutes(42),
            split: false,
            source: "wrangler".into(),
            version: "0cac24b9".into(),
        }],
        d1: Some(D1 {
            uuid: String::new(),
            size_bytes: 3.2e6,
            cleared: Some(Utc::now() - chrono::Duration::minutes(30)),
            changed: Some(Utc::now() - chrono::Duration::minutes(30)),
        }),
        ..EnvStats::default()
    };
    stats.requests = stats.hourly.iter().map(|h| h.0).sum();
    stats.errors = 4.0;
    stats.requests_today = 980.0;
    app.update(Msg::Cloud(Box::new(Cloud {
        account: String::new(),
        envs: [stats, EnvStats::default()],
        month: crate::cf::Month {
            observed_at: Some(Utc::now()),
            requests: Some(41_000.0),
            cpu_ms: Some(2_300_000.0),
            d1_rows_read: Some(24_000_000.0),
            d1_rows_written: Some(61_000.0),
            d1_storage_bytes: Some(6.4e6),
        },
        problems: vec![],
        traffic_ok: true,
        d1_ok: true,
        month_ok: true,
    })));
    let event = |level: &str,
                 trigger: &str,
                 message: &str,
                 (lat, lon, country): (&str, &str, &str)| LogEvent {
        time: Some(Utc::now()),
        level: level.into(),
        trigger: trigger.into(),
        message: message.into(),
        raw: json!({
            "$metadata": { "level": level, "message": message, "trigger": trigger },
            "$workers": { "event": { "request": { "cf": { "latitude": lat, "longitude": lon, "country": country } } } },
        }),
    };
    app.update(Msg::Logs(
        0,
        Ok(vec![
            event(
                "error",
                "GET /admin",
                "Meta Pixel statistics failed",
                ("37.77", "-122.42", "US"),
            ),
            event("info", "GET /", "ok", ("35.68", "139.69", "JP")),
            event("info", "GET /blog", "ok", ("-23.55", "-46.63", "BR")),
            event("info", "GET /", "ok", ("51.51", "-0.13", "GB")),
        ]),
    ));
    app
}

/// `sample()` plus staging, an older deployment and a week of history with one outage and one gap.
pub fn app() -> App {
    let mut app = sample();
    app.demo = true;
    for (n, &(_, path, expected)) in CHECKS.iter().enumerate() {
        let blog = path == "/blog";
        app.update(Msg::Health(
            1,
            n,
            Probe {
                result: Ok((expected, 240)),
                headers_ms: Some(90),
                expected,
                issue: blog.then(|| "no blog entries".into()),
                content: Default::default(),
                locked: false,
                cache: None,
                missed_again: false,
            },
        ));
    }
    if let Some(cloud) = &mut app.cloud {
        cloud.envs[0].deployments.push(Deploy {
            when: Utc::now() - Duration::days(3),
            split: false,
            source: "wrangler".into(),
            version: "7f3e19d2".into(),
        });
    }
    let store = Store::in_memory();
    let now = Utc::now();
    let mut at = now - Duration::days(7);
    while at < now {
        let ago = now - at;
        // A six-hour gap four days ago, and a 30-minute outage two days ago.
        let closed = ago < Duration::days(4) && ago > Duration::days(4) - Duration::hours(6);
        let down = ago < Duration::days(2) && ago > Duration::days(2) - Duration::minutes(30);
        if !closed {
            let failed = if down {
                vec!["Home down".to_owned()]
            } else {
                vec![]
            };
            let _ = store.add_round(
                0,
                &Round {
                    at,
                    every: 600,
                    checked: 8,
                    failed,
                },
            );
        }
        at += Duration::minutes(10);
    }
    app.archive = Some(store);
    app.notice = Some(("Demo: sample data, no network".into(), 0));
    app
}

/// Stands in for the Cloudflare threads, answering each on-demand query with sample data.
pub fn spawn(
    tx: Sender<Msg>,
    queries: Receiver<crate::Lookup>,
    comparisons: Receiver<crate::CompareQuery>,
    events: Vec<LogEvent>,
) {
    let compare_tx = tx.clone();
    thread::spawn(move || {
        for query in comparisons {
            let row = |n: u64, errors: u64, p50: u64, p99: u64| json!([{"sum":{"requests":n,"errors":errors},"quantiles":{"cpuTimeP50":p50,"cpuTimeP99":p99}}]);
            let data = json!({"before":row(1200, 3, 2100, 6000),"after":row(1150, 18, 2600, 9400)});
            let report = crate::deployment::Report::new(
                &data,
                query.windows,
                Err("Logs are not part of the demo".into()),
            );
            if compare_tx
                .send(Msg::Comparison(query.generation, Ok(Box::new(report))))
                .is_err()
            {
                return;
            }
        }
    });
    thread::spawn(move || {
        for lookup in queries {
            let msg = match lookup {
                crate::Lookup::History(query) => Msg::History(
                    query,
                    Ok(LogPage {
                        events: events.clone(),
                        limited: false,
                    }),
                ),
                crate::Lookup::Performance(query) => Msg::Performance(query, Ok(routes())),
                crate::Lookup::D1(query) => Msg::D1(query, Ok(queries_report())),
            };
            if tx.send(msg).is_err() {
                return;
            }
        }
    });
}

fn routes() -> crate::performance::Report {
    use crate::performance::{Report, Route, Slow};
    let route = |name: &str, values: [f64; 10]| Route {
        name: name.into(),
        values: values.map(|v| (v >= 0.0).then_some(v)),
    };
    Report {
        routes: vec![
            route(
                "GET /",
                [820.0, 0.0, 2050.0, 2.0, 4.0, 9.0, 41.0, 120.0, 310.0, 0.97],
            ),
            route(
                "GET /blog/:slug",
                [
                    430.0, 0.002, 1720.0, 3.0, 6.0, 14.0, 55.0, 190.0, 420.0, 0.91,
                ],
            ),
            route(
                "GET /admin",
                [
                    64.0, 0.03, 2900.0, 31.0, 88.0, 140.0, 260.0, 780.0, 1400.0, -1.0,
                ],
            ),
            route(
                "POST /api/mcp",
                [
                    22.0, 0.0, 510.0, 18.0, 30.0, 44.0, 120.0, 240.0, 300.0, -1.0,
                ],
            ),
        ],
        slow: vec![Slow {
            route: "GET /admin".into(),
            id: "demo-request-1".into(),
            wall: 1400.0,
            cpu: Some(140.0),
        }],
        partial: vec![],
    }
}

fn queries_report() -> crate::d1::Report {
    let row = |q: &str, n: u64, read: u64, returned: u64, ms: f64| {
        json!({"count":n,"sum":{"queryDurationMs":ms,"rowsRead":read,"rowsWritten":0,"rowsReturned":returned},
            "quantiles":{"queryDurationMsP50":ms / n as f64,"queryDurationMsP95":ms / n as f64 * 3.0},
            "avg":{"sampleInterval":1},"dimensions":{"query":q}})
    };
    let data = json!({
        "all": [
            row("select \"id\", \"slug\" from \"projects\" where \"_status\" = 'published'", 469, 189007, 5628, 538.0),
            row("select \"id\" from \"site_settings\" limit 1", 880, 880, 880, 482.0),
            row("SELECT tag, revalidatedAt FROM revalidations WHERE tag IN (?, ?)", 1105, 6630, 0, 213.0),
            row("insert into \"posts\" (\"title\") values (?)", 4, 4, 0, 3.0),
        ],
        "failed": [],
    });
    crate::d1::parse(&data).expect("demo D1 data parses")
}

#[cfg(test)]
mod tests {
    #[test]
    fn demo_has_every_tab_filled_without_network() {
        let app = super::app();
        assert!(app.demo && app.cloud.is_some() && app.archive.is_some());
        let summary = app
            .archive
            .as_ref()
            .unwrap()
            .summary(
                0,
                chrono::Utc::now() - chrono::Duration::days(7),
                chrono::Utc::now(),
            )
            .unwrap();
        assert_eq!(summary.incidents.len(), 1);
        assert_eq!(summary.gaps.len(), 1);
        assert!(super::routes().routes.len() > 2);
        assert!(super::queries_report().patterns.iter().any(|p| p.scan()));
    }
}
