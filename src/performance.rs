//! Workers Logs aggregates for HTTP invocations. Raw trigger values never reach the table.
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use ratatui::widgets::TableState;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

const TRIGGER: &str = "$metadata.trigger";
const ID: &str = "$metadata.requestId";
const CACHE: &str = "$workers.event.response.headers.x-opennext-cache";
const CPU: &str = "$workers.cpuTimeMs";
const WALL: &str = "$workers.wallTimeMs";
const LIMIT: usize = 2000;
const SLOW: usize = 50;
const MERGED: usize = 12;
pub const LABELS: [&str; 10] = [
    "Requests", "Errors", "CPU sum", "CPU p50", "CPU p95", "CPU p99", "Wall p50", "Wall p95",
    "Wall p99", "Hit rate",
];
const ALIASES: [&str; 7] = [
    "cpu", "cpu50", "cpu95", "cpu99", "wall50", "wall95", "wall99",
];

#[derive(Default)]
pub struct Route {
    pub name: String,
    pub values: [Option<f64>; 10],
}

pub struct Slow {
    pub route: String,
    pub id: String,
    pub wall: f64,
    pub cpu: Option<f64>,
}

#[derive(Default)]
pub struct Report {
    pub routes: Vec<Route>,
    pub slow: Vec<Slow>,
    pub partial: Vec<&'static str>,
}

#[derive(Clone, Copy)]
pub struct Query {
    pub env: usize,
    pub generation: u64,
    pub range: char,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

#[derive(Default)]
pub struct View {
    pub pending: Option<Query>,
    pub loading: Option<Query>,
    pub snapshot: Option<(Query, Report)>,
    pub error: Option<String>,
    pub slow: bool,
    pub sort: usize,
    pub ascending: bool,
    pub routes: TableState,
    pub requests: TableState,
}

impl View {
    pub fn start(&mut self, query: Query) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|(old, _)| old.env != query.env || old.range != query.range)
        {
            self.snapshot = None;
            self.slow = false;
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
                self.sort_routes();
                self.requests.select(Some(0));
            }
        }
    }

    pub fn sort_routes(&mut self) {
        if let Some((_, data)) = &mut self.snapshot {
            data.routes.sort_by(|a, b| {
                match (a.values[self.sort], b.values[self.sort]) {
                    (Some(x), Some(y)) => {
                        if self.ascending {
                            x.total_cmp(&y)
                        } else {
                            y.total_cmp(&x)
                        }
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    _ => std::cmp::Ordering::Equal,
                }
                .then_with(|| a.name.cmp(&b.name))
            });
        }
        self.routes.select(Some(0));
    }

    pub fn move_by(&mut self, by: isize) {
        let Some((_, data)) = &self.snapshot else {
            return;
        };
        let (table, n) = if self.slow {
            (&mut self.requests, data.slow.len())
        } else {
            (&mut self.routes, data.routes.len())
        };
        let index = table
            .selected()
            .unwrap_or(0)
            .saturating_add_signed(by)
            .min(n.saturating_sub(1));
        table.select(Some(index));
    }
}

fn normalize(trigger: &str) -> Option<String> {
    let (method, url) = trigger.split_once(' ')?;
    if !matches!(
        method,
        "GET" | "POST" | "PATCH" | "PUT" | "DELETE" | "HEAD" | "OPTIONS" | "CONNECT" | "TRACE"
    ) {
        return None;
    }
    let url = url.split(['?', '#']).next()?;
    let path = if let Some((_, host)) = url.split_once("://").filter(|_| !url.starts_with('/')) {
        host.find('/').map_or("/", |i| &host[i..])
    } else {
        url
    };
    if !path.starts_with('/') {
        return None;
    }
    let mut parts: Vec<_> = path.split('/').filter(|s| !s.is_empty()).collect();
    let start = usize::from(matches!(parts.first(), Some(&"pl" | &"en")));
    match parts.get(start..)? {
        ["blog" | "portfolio", _, ..] => parts[start + 1] = ":slug",
        ["api", "media", "file", _, ..] => {
            parts.truncate(start + 3);
            parts.push(":file");
        }
        ["_next", "static", _, ..] => {
            parts.truncate(start + 2);
            parts.push(":asset");
        }
        ["cdn-cgi", "image", _, ..] => {
            parts.truncate(start + 2);
            parts.push(":image");
        }
        _ => {}
    }
    for part in &mut parts {
        if part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() >= 16 && part.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
        {
            *part = ":id";
        }
    }
    Some(format!("{method} /{}", parts.join("/")))
}

fn calculation(alias: &str, key: &str, operator: &str) -> Value {
    json!({"alias":alias,"operator":operator,"key":key,"keyType":"number"})
}

fn query(base: &Value, groups: &[&str], calcs: Vec<Value>, limit: usize) -> Value {
    let mut body = base.clone();
    body["view"] = json!("calculations");
    body["chartType"] = json!("aggregate");
    body["limit"] = json!(limit);
    let params = &mut body["parameters"];
    params["limit"] = json!(limit);
    params["groupBys"] = groups
        .iter()
        .map(
            |&key| json!({"type":if matches!(key,CPU|WALL) {"number"} else {"string"},"value":key}),
        )
        .collect();
    params["calculations"] = Value::Array(calcs);
    params["filters"].as_array_mut().unwrap().push(
        json!({"key":"$metadata.type","type":"string","operation":"eq","value":"cf-worker-event"}),
    );
    body
}

fn rows<'a>(result: &'a Value, alias: &str) -> Result<&'a [Value]> {
    result["calculations"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| c["alias"] == alias))
        .and_then(|c| c["aggregates"].as_array())
        .map(Vec::as_slice)
        .context("missing performance aggregates")
}

fn group<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row["groups"].as_array()?.iter().find(|g| g["key"] == key)?["value"].as_str()
}
fn value(row: &Value) -> Option<f64> {
    row["value"].as_f64().filter(|n| *n >= 0.0)
}

fn slow_requests(result: &Value) -> Result<Vec<Slow>> {
    let cpu: HashMap<_, _> = rows(result, "cpu")?
        .iter()
        .filter_map(|row| Some((group(row, ID)?, value(row)?)))
        .collect();
    let mut slow: Vec<_> = rows(result, "wall")?
        .iter()
        .filter_map(|row| {
            let id = group(row, ID).filter(|s| !s.trim().is_empty())?;
            Some(Slow {
                route: normalize(group(row, TRIGGER)?)?,
                id: id.into(),
                wall: value(row)?,
                cpu: cpu.get(id).copied(),
            })
        })
        .collect();
    slow.sort_by(|a, b| b.wall.total_cmp(&a.wall));
    Ok(slow)
}

fn counts(result: &Value, cache: bool) -> Result<HashMap<String, (f64, f64)>> {
    let entries = rows(result, "volume")?;
    anyhow::ensure!(entries.len() < LIMIT, "group limit");
    let mut totals = HashMap::new();
    for row in entries {
        let Some(name) = group(row, TRIGGER).and_then(normalize) else {
            continue;
        };
        let n = value(row).context("missing count")?;
        let hit = if cache {
            match group(row, CACHE)
                .unwrap_or_default()
                .to_ascii_uppercase()
                .as_str()
            {
                "HIT" => true,
                "MISS" | "STALE" => false,
                _ => continue,
            }
        } else {
            false
        };
        let entry = totals.entry(name).or_insert((0.0, 0.0));
        entry.0 += n;
        if hit {
            entry.1 += n;
        }
    }
    Ok(totals)
}

fn restrict(body: &mut Value, paths: &[(&str, f64)]) {
    let filters: Vec<_> = paths
        .iter()
        .map(|(path, _)| json!({"key":TRIGGER,"type":"string","operation":"eq","value":path}))
        .collect();
    body["parameters"]["filters"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"group","filterCombination":"or","filters":filters}));
}

/// Combine server-side frequency counts for smaller groups. A partial distribution
/// cannot identify even the median reliably, so require the full route count.
fn merge_histograms(routes: &mut [Route], result: &Value) -> Result<()> {
    let mut groups: HashMap<String, Vec<([f64; 2], f64)>> = HashMap::new();
    for row in rows(result, "volume")? {
        let Some(name) = group(row, TRIGGER).and_then(normalize) else {
            continue;
        };
        let timing = |key: &str| {
            row["groups"].as_array()?.iter().find(|g| g["key"] == key)?["value"].as_f64()
        };
        if let (Some(cpu), Some(wall), Some(n)) = (timing(CPU), timing(WALL), value(row)) {
            groups.entry(name).or_default().push(([cpu, wall], n));
        }
    }
    for route in routes {
        let Some(bins) = groups.get_mut(&route.name) else {
            continue;
        };
        let total: f64 = bins.iter().map(|(_, n)| n).sum();
        if total <= 0.0 || route.values[0] != Some(total) {
            continue;
        }
        for field in 0..2 {
            bins.sort_by(|a, b| a.0[field].total_cmp(&b.0[field]));
            for (i, p) in [0.50, 0.95, 0.99].into_iter().enumerate() {
                let mut rank = (total * p).ceil();
                for (times, count) in bins.iter() {
                    rank -= count;
                    if rank <= 0.0 {
                        route.values[3 + field * 3 + i] = Some(times[field]);
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn load(base: &Value, mut fetch: impl FnMut(Value) -> Result<Value>) -> Result<Report> {
    let count = json!({"operator":"count","alias":"volume"});
    let mut calcs = vec![count.clone(), calculation("cpu", CPU, "sum")];
    for (alias, op) in ALIASES[1..]
        .iter()
        .zip(["median", "p95", "p99"].into_iter().cycle())
    {
        calcs.push(calculation(
            alias,
            if alias.starts_with("cpu") { CPU } else { WALL },
            op,
        ));
    }
    let mut main = query(base, &[TRIGGER], calcs.clone(), LIMIT);
    main["parameters"]["orderBy"] = json!({"value":"volume","order":"desc"});
    let data = fetch(main)?;
    let mut report = Report::default();
    let volumes = rows(&data, "volume")?;
    if volumes.len() >= LIMIT {
        report.partial.push("top 2000 triggers");
    }
    let mut members: BTreeMap<String, Vec<(&str, f64)>> = BTreeMap::new();
    for row in volumes {
        let Some(trigger) = group(row, TRIGGER) else {
            continue;
        };
        if let Some(name) = normalize(trigger) {
            members
                .entry(name)
                .or_default()
                .push((trigger, value(row).context("missing request count")?));
        }
    }
    if members.is_empty() {
        return Ok(report);
    }
    let timings = ALIASES.map(|alias| {
        rows(&data, alias)
            .unwrap_or_default()
            .iter()
            .filter_map(|r| Some((group(r, TRIGGER)?, value(r)?)))
            .collect::<HashMap<_, _>>()
    });
    let mut failures = query(base, &[TRIGGER], vec![count.clone()], LIMIT);
    failures["parameters"]["filters"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"group","filterCombination":"or","filters":[
            {"kind":"group","filterCombination":"and","filters":[
                {"key":"$workers.outcome","operation":"neq","type":"string","value":"ok"},
                {"key":"$workers.outcome","operation":"neq","type":"string","value":"canceled"}
            ]},
            {"key":"$workers.event.response.status","operation":"gte","type":"number","value":500}
        ]}));
    let errors = fetch(failures).and_then(|r| counts(&r, false));
    if errors.is_err() {
        report.partial.push("errors unavailable");
    }
    let cache =
        fetch(query(base, &[TRIGGER, CACHE], vec![count], LIMIT)).and_then(|r| counts(&r, true));
    if cache.is_err() {
        report.partial.push("cache unavailable");
    }
    let mut slow = query(
        base,
        &[TRIGGER, ID],
        vec![
            calculation("wall", WALL, "max"),
            calculation("cpu", CPU, "max"),
        ],
        SLOW,
    );
    slow["parameters"]["orderBy"] = json!({"value":"wall","order":"desc"});
    match fetch(slow).and_then(|r| slow_requests(&r)) {
        Ok(list) => report.slow = list,
        Err(_) => report.partial.push("slow requests unavailable"),
    }
    for (name, paths) in &members {
        let volume: f64 = paths.iter().map(|(_, n)| n).sum();
        let mut values = [None; 10];
        values[0] = Some(volume);
        if volume > 0.0 && volumes.len() < LIMIT {
            values[1] = errors
                .as_ref()
                .ok()
                .map(|map| map.get(name).map_or(0.0, |e| e.0) / volume)
                .filter(|r| *r <= 1.0);
        }
        values[2] = paths
            .iter()
            .map(|(path, _)| timings[0].get(path).copied())
            .sum();
        if paths.len() == 1 {
            for i in 1..7 {
                values[i + 2] = timings[i].get(paths[0].0).copied();
            }
        }
        values[9] = cache
            .as_ref()
            .ok()
            .and_then(|c| c.get(name))
            .filter(|(n, _)| *n > 0.0)
            .map(|(n, hits)| hits / n);
        report.routes.push(Route {
            name: name.clone(),
            values,
        });
    }
    report
        .routes
        .sort_by(|a, b| b.values[0].partial_cmp(&a.values[0]).unwrap());
    // Percentiles cannot be added or averaged. Ask for the union of each busy group's paths.
    let mut tail = Vec::new();
    let mut volume = 0.0;
    let mut batched = 0;
    for route in report.routes.iter().rev() {
        let paths = &members[&route.name];
        let count = route.values[0].unwrap_or_default();
        if paths.len() > 1 && tail.len() + paths.len() <= 64 && volume + count < LIMIT as f64 {
            tail.extend_from_slice(paths);
            volume += count;
            batched += 1;
        }
    }
    if batched > 1 {
        let mut body = query(
            base,
            &[TRIGGER, CPU, WALL],
            vec![json!({"operator":"count","alias":"volume"})],
            LIMIT,
        );
        restrict(&mut body, &tail);
        // Missing or incomplete distributions fall back to a direct group query below.
        if let Ok(result) = fetch(body) {
            let _ = merge_histograms(&mut report.routes, &result);
        }
    }
    let mut budget = MERGED;
    for route in &mut report.routes {
        let paths = &members[&route.name];
        if paths.len() < 2 {
            continue;
        }
        if route.values[3..9].iter().all(Option::is_some) {
            continue;
        }
        if paths.len() > 64 || budget == 0 {
            continue;
        }
        budget -= 1;
        let mut body = query(base, &[], calcs.clone(), 1);
        restrict(&mut body, paths);
        let Ok(result) = fetch(body) else {
            continue;
        };
        let matched = rows(&result, "volume")
            .ok()
            .and_then(|r| r.first())
            .and_then(value);
        if matched != route.values[0] {
            continue;
        }
        for (i, key) in ALIASES.iter().enumerate().skip(1) {
            route.values[i + 2] = rows(&result, key)
                .ok()
                .and_then(|r| r.first())
                .and_then(value);
        }
    }
    if report
        .routes
        .iter()
        .any(|r| members[&r.name].len() > 1 && r.values[3..9].contains(&None))
    {
        report.partial.push("some merged timings unavailable");
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_metrics_sort_last_in_both_directions() {
        let now = Utc::now();
        let q = Query {
            env: 0,
            generation: 1,
            range: '2',
            from: now - chrono::Duration::hours(1),
            to: now,
        };
        let mut view = View::default();
        view.start(q);
        let routes = [None, Some(0.0), Some(2.0)]
            .into_iter()
            .map(|n| {
                let mut r = Route::default();
                r.values[0] = n;
                r
            })
            .collect();
        view.finish(
            q,
            Ok(Report {
                routes,
                ..Default::default()
            }),
        );
        assert_eq!(
            view.snapshot.as_ref().unwrap().1.routes[0].values[0],
            Some(2.0)
        );
        view.ascending = true;
        view.sort_routes();
        let rows = &view.snapshot.as_ref().unwrap().1.routes;
        assert_eq!(rows[0].values[0], Some(0.0));
        assert_eq!(rows[2].values[0], None);
    }

    #[test]
    fn merged_timings_require_complete_frequency_counts() {
        let bin = |name: &str, cpu: u64, wall: u64, n: u64| {
            json!({"groups":[
            {"key":TRIGGER,"value":name},{"key":CPU,"value":cpu},{"key":WALL,"value":wall}],"value":n})
        };
        let data = json!({"calculations":[{"alias":"volume","aggregates":[
            bin("GET /blog/a",0,200,9),bin("GET /blog/b",3,10,1)
        ]}]});
        let mut routes = [Route {
            name: "GET /blog/:slug".into(),
            ..Default::default()
        }];
        routes[0].values[0] = Some(11.);
        merge_histograms(&mut routes, &data).unwrap();
        assert!(routes[0].values[3].is_none());
        routes[0].values[0] = Some(10.);
        merge_histograms(&mut routes, &data).unwrap();
        assert_eq!(
            routes[0].values[3..9],
            [
                Some(0.),
                Some(3.),
                Some(3.),
                Some(200.),
                Some(200.),
                Some(200.)
            ]
        );
    }

    #[test]
    fn normalizes_paths_and_preserves_methods() {
        for (trigger, key) in [
            (
                "GET https://example.test/blog/sample?private=1",
                "GET /blog/:slug",
            ),
            ("POST /api/items/123?name=a", "POST /api/items/:id"),
            ("GET /pl/portfolio/work/", "GET /pl/portfolio/:slug"),
            (
                "GET /_next/static/chunks/secret.js",
                "GET /_next/static/:asset",
            ),
            (
                "GET /item/12345678-0000-0000-0000-000000000000",
                "GET /item/:id",
            ),
        ] {
            assert_eq!(normalize(trigger).as_deref(), Some(key));
        }
        assert!(normalize("scheduled").is_none());
    }

    #[test]
    fn aggregates_merge_by_key_and_requery_combined_percentiles() {
        let first = "GET /blog/a";
        let second = "GET /blog/b";
        let row = |path: &str, n: u64| json!({"groups":[{"key":TRIGGER,"value":path}],"value":n});
        let tagged = |path: &str, key: &str, v: &str, n: u64| json!({"groups":[{"key":TRIGGER,"value":path},{"key":key,"value":v}],"value":n});
        let mut replies = [
            json!({"calculations":[
                {"alias":"volume","aggregates":[row(first,7),row(second,3),row("GET /",2)]},
                {"alias":"cpu","aggregates":[row(second,12),row(first,0)]},
                {"alias":"cpu99","aggregates":[row(first,1),row(second,100)]}
            ]}),
            json!({"calculations":[{"alias":"volume","aggregates":[row(second,2)]}]}),
            json!({"calculations":[{"alias":"volume","aggregates":[tagged(first,CACHE,"HIT",3),tagged(second,CACHE,"MISS",1)]}]}),
            json!({"calculations":[{"alias":"wall","aggregates":[tagged(first,ID,"req",150)]},{"alias":"cpu","aggregates":[tagged(first,ID,"req",0)]}]}),
            json!({"calculations":[{"alias":"volume","aggregates":[{"value":10}]},{"alias":"cpu99","aggregates":[{"value":93}]}]}),
        ].into_iter();
        let data = load(&json!({"parameters":{"filters":[]}}), |body| {
            assert_eq!(body["view"], "calculations");
            if replies.len() == 1 {
                assert_eq!(
                    body["parameters"]["filters"][1]["filters"]
                        .as_array()
                        .unwrap()
                        .len(),
                    2
                );
            }
            Ok(replies.next().unwrap())
        })
        .unwrap();
        assert_eq!(data.routes.len(), 2);
        let blog = &data.routes[0];
        assert_eq!(blog.name, "GET /blog/:slug");
        assert_eq!(
            blog.values,
            [
                Some(10.),
                Some(0.2),
                Some(12.),
                None,
                None,
                Some(93.),
                None,
                None,
                None,
                Some(0.75)
            ]
        );
        assert_eq!(data.routes[1].values[1], Some(0.));
        assert_eq!(data.routes[1].values[2], None);
        assert_eq!(data.slow[0].cpu, Some(0.));
        assert_eq!(data.slow[0].id, "req");
        assert_eq!(data.slow[0].route, blog.name);
    }
}
