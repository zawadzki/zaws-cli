//! Local history in SQLite: probe rounds, deployments and per-environment snapshots,
//! and what they add up to. No raw logs, page bodies or credentials are stored.
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration as Span, Utc};
use rusqlite::{Connection, params};

use crate::config::ENVS;

const RETENTION_DAYS: i64 = 90;
/// Each entry moves the schema one `user_version` forward. Never edit a shipped entry.
const MIGRATIONS: &[&str] = &["
    CREATE TABLE rounds (at INTEGER NOT NULL, env INTEGER NOT NULL, every INTEGER NOT NULL,
        checked INTEGER NOT NULL, reasons TEXT NOT NULL);
    CREATE INDEX rounds_env_at ON rounds (env, at);
    CREATE TABLE deployments (env INTEGER NOT NULL, version TEXT NOT NULL, at INTEGER NOT NULL,
        PRIMARY KEY (env, version, at));
    CREATE TABLE snapshots (at INTEGER NOT NULL, env INTEGER NOT NULL, requests REAL,
        errors REAL, d1_bytes REAL);
    CREATE INDEX snapshots_env_at ON snapshots (env, at);
"];

/// One pass over an environment's checks.
#[derive(Clone, Debug, PartialEq)]
pub struct Round {
    pub at: DateTime<Utc>,
    /// Seconds until the next pass was due.
    pub every: i64,
    /// Checks that gave a verdict. Pages behind the Access login are left out.
    pub checked: u32,
    /// `label detail` for each failed check.
    pub failed: Vec<String>,
}

impl Round {
    /// None when nothing could be judged.
    pub fn healthy(&self) -> Option<bool> {
        (self.checked > 0).then_some(self.failed.is_empty())
    }
}

pub struct Store(Connection);

pub fn path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("ZAWS_HISTORY") {
        return Ok(path.into());
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join("Library/Application Support/zaws-cli/history.sqlite3"))
}

fn secs(t: DateTime<Utc>) -> i64 {
    t.timestamp()
}
fn time(s: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(s, 0).unwrap_or_default()
}

impl Store {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    /// For the demo and tests: gone when the program ends.
    pub fn in_memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn init(mut db: Connection) -> Result<Self> {
        // The dashboard and `watch` may write at once; WAL lets readers carry on meanwhile.
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let version = usize::try_from(version)?;
        if version > MIGRATIONS.len() {
            bail!("history was written by a newer zaws-cli (schema {version})");
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = db.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", i as i64 + 1)?;
            tx.commit()?;
        }
        let cutoff = secs(Utc::now() - Span::days(RETENTION_DAYS));
        for table in ["rounds", "deployments", "snapshots"] {
            db.execute(&format!("DELETE FROM {table} WHERE at < ?1"), [cutoff])?;
        }
        Ok(Store(db))
    }

    pub fn add_round(&self, env: usize, round: &Round) -> Result<()> {
        self.0.execute(
            "INSERT INTO rounds (at, env, every, checked, reasons) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                secs(round.at),
                env as i64,
                round.every,
                round.checked,
                round.failed.join("\n")
            ],
        )?;
        Ok(())
    }

    pub fn add_snapshot(
        &self,
        at: DateTime<Utc>,
        env: usize,
        stats: &crate::cf::EnvStats,
    ) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO snapshots (at, env, requests, errors, d1_bytes) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                secs(at),
                env as i64,
                stats.requests,
                stats.errors,
                stats.d1.as_ref().map(|d| d.size_bytes)
            ],
        )?;
        for d in &stats.deployments {
            tx.execute(
                "INSERT OR IGNORE INTO deployments (env, version, at) VALUES (?1, ?2, ?3)",
                params![env as i64, d.version, secs(d.when)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn summary(&self, env: usize, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Summary> {
        // Rounds just before the window may still cover its start.
        let mut stmt = self.0.prepare(
            "SELECT at, every, checked, reasons FROM rounds
             WHERE env = ?1 AND at >= ?2 - 2 * every AND at < ?3 ORDER BY at",
        )?;
        let rounds = stmt
            .query_map(params![env as i64, secs(from), secs(to)], |r| {
                let reasons: String = r.get(3)?;
                Ok(Round {
                    at: time(r.get(0)?),
                    every: r.get(1)?,
                    checked: r.get(2)?,
                    failed: reasons.lines().map(str::to_owned).collect(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut summary = summarize(&rounds, from, to);
        let mut stmt = self.0.prepare(
            "SELECT at, version FROM deployments WHERE env = ?1 AND at >= ?2 AND at < ?3 ORDER BY at",
        )?;
        summary.deployments = stmt
            .query_map(params![env as i64, secs(from), secs(to)], |r| {
                Ok((time(r.get(0)?), r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let size = |order: &str| -> Result<Option<f64>> {
            Ok(self
                .0
                .query_row(
                    &format!(
                        "SELECT d1_bytes FROM snapshots WHERE env = ?1 AND at >= ?2 AND at < ?3
                         AND d1_bytes IS NOT NULL ORDER BY at {order} LIMIT 1"
                    ),
                    params![env as i64, secs(from), secs(to)],
                    |r| r.get(0),
                )
                .ok())
        };
        summary.d1 = size("ASC")?.zip(size("DESC")?);
        Ok(summary)
    }
}

#[derive(Debug, PartialEq)]
pub struct Incident {
    pub start: DateTime<Utc>,
    /// None while it is still failing.
    pub end: Option<DateTime<Utc>>,
    /// Monitoring stopped before recovery was seen, so `end` is only the last failed observation.
    pub cut: bool,
    pub reasons: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub healthy: Span,
    pub unhealthy: Span,
    pub gaps: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    pub incidents: Vec<Incident>,
    pub deployments: Vec<(DateTime<Utc>, String)>,
    /// D1 size at the first and last snapshot in the window.
    pub d1: Option<(f64, f64)>,
}

impl Summary {
    pub fn uptime(&self) -> Option<f64> {
        let observed = (self.healthy + self.unhealthy).num_seconds();
        (observed > 0).then(|| self.healthy.num_seconds() as f64 / observed as f64)
    }

    /// Mean time from the first failed round to the first passing one, for finished incidents.
    pub fn recovery(&self) -> Option<Span> {
        let done: Vec<_> = self
            .incidents
            .iter()
            .filter(|i| !i.cut)
            .filter_map(|i| Some(i.end? - i.start))
            .collect();
        (!done.is_empty())
            .then(|| done.iter().fold(Span::zero(), |a, b| a + *b) / done.len() as i32)
    }
}

/// A round vouches for the time until the next one, at most twice its interval. The rest is a gap,
/// never counted as healthy. An incident runs from the first failed round to the next passing one.
pub fn summarize(rounds: &[Round], from: DateTime<Utc>, to: DateTime<Utc>) -> Summary {
    let mut s = Summary {
        from,
        to,
        ..Default::default()
    };
    let mut cursor = from;
    let mut open: Option<Incident> = None;
    for (i, r) in rounds.iter().enumerate() {
        let next = rounds.get(i + 1).map(|n| n.at);
        let reach = r.at + Span::seconds(2 * r.every);
        let end = next.map_or(reach, |n| n.min(reach)).min(to);
        let start = r.at.max(from);
        let Some(ok) = r.healthy() else {
            continue;
        };
        if end > start {
            if start > cursor {
                s.gaps.push((cursor, start));
            }
            if ok {
                s.healthy += end - start;
            } else {
                s.unhealthy += end - start;
            }
            cursor = cursor.max(end);
        }
        if ok {
            if let Some(mut incident) = open.take() {
                incident.end = Some(r.at);
                s.incidents.push(incident);
            }
            continue;
        }
        let incident = open.get_or_insert_with(|| Incident {
            start: r.at,
            end: None,
            cut: false,
            reasons: Vec::new(),
        });
        for reason in &r.failed {
            if !incident.reasons.contains(reason) {
                incident.reasons.push(reason.clone());
            }
        }
        // No round followed in time: recovery, if any, went unseen.
        if next.is_none_or(|n| n > reach) && reach < to {
            incident.end = Some(reach);
            incident.cut = true;
            s.incidents.extend(open.take());
        }
    }
    s.incidents.extend(open);
    if cursor < to {
        s.gaps.push((cursor, to));
    }
    s.incidents
        .retain(|i| i.start < to && i.end.is_none_or(|end| end > from));
    s
}

/// Alerts once per confirmed degradation (two failed rounds in a row) and once on its recovery.
#[derive(Default)]
pub struct Notifier {
    streak: [u32; 2],
    alerted: [bool; 2],
}

impl Notifier {
    pub fn see(&mut self, env: usize, round: &Round) -> Option<String> {
        let name = ENVS[env].name;
        match round.healthy()? {
            false => {
                self.streak[env] += 1;
                (self.streak[env] >= 2 && !std::mem::replace(&mut self.alerted[env], true))
                    .then(|| format!("{name} degraded: {}", round.failed.join("; ")))
            }
            true => {
                self.streak[env] = 0;
                std::mem::take(&mut self.alerted[env]).then(|| format!("{name} recovered"))
            }
        }
    }
}

pub fn duration(span: Span) -> String {
    let m = span.num_minutes();
    match m {
        ..1 => format!("{}s", span.num_seconds().max(0)),
        1..60 => format!("{m}m"),
        60..1440 => format!("{}h {:02}m", m / 60, m % 60),
        _ => format!("{}d {}h", m / 1440, m % 1440 / 60),
    }
}

pub fn markdown(env: usize, s: &Summary) -> String {
    let t = |t: DateTime<Utc>| t.format("%m-%d %H:%M").to_string();
    let mut out = format!(
        "## {}\n\n{} – {} UTC ({})\n\n",
        ENVS[env].name,
        t(s.from),
        t(s.to),
        duration(s.to - s.from)
    );
    let observed = s.healthy + s.unhealthy;
    out += &match s.uptime() {
        Some(u) => format!(
            "- Observed uptime: {:.2}% over {} observed\n",
            u * 100.0,
            duration(observed)
        ),
        None => "- Observed uptime: no observations\n".into(),
    };
    let gap_total = s.gaps.iter().fold(Span::zero(), |a, (x, y)| a + (*y - *x));
    out += &format!(
        "- Monitoring gaps: {} totalling {}\n",
        s.gaps.len(),
        duration(gap_total)
    );
    out += &format!(
        "- Incidents: {}{}\n",
        s.incidents.len(),
        s.recovery().map_or(String::new(), |r| format!(
            ", mean recovery {}",
            duration(r)
        ))
    );
    if let Some((first, last)) = s.d1 {
        out += &format!("- D1 size: {:.2} MB → {:.2} MB\n", first / 1e6, last / 1e6);
    }
    if !s.incidents.is_empty() {
        out += "\n### Incidents\n\n| Start (UTC) | Duration | Reasons |\n| --- | --- | --- |\n";
        for i in s.incidents.iter().rev() {
            let length = match (i.end, i.cut) {
                (None, _) => format!("ongoing, {}", duration(s.to - i.start)),
                (Some(end), true) => format!("≥ {}, monitoring stopped", duration(end - i.start)),
                (Some(end), false) => duration(end - i.start),
            };
            out += &format!("| {} | {length} | {} |\n", t(i.start), i.reasons.join("; "));
        }
    }
    let mut gaps: Vec<_> = s.gaps.iter().collect();
    gaps.sort_by_key(|(a, b)| std::cmp::Reverse(*b - *a));
    if !gaps.is_empty() {
        out += "\n### Largest gaps\n\n";
        for (a, b) in gaps.into_iter().take(5) {
            out += &format!("- {} – {} ({})\n", t(*a), t(*b), duration(*b - *a));
        }
    }
    if !s.deployments.is_empty() {
        out += "\n### Deployments\n\n";
        for (at, version) in s.deployments.iter().rev() {
            out += &format!("- {} · {}\n", t(*at), version.get(..8).unwrap_or(version));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(min: i64) -> DateTime<Utc> {
        time(1_800_000_000) + Span::minutes(min)
    }
    fn round(min: i64, failed: &[&str]) -> Round {
        Round {
            at: at(min),
            every: 600,
            checked: 8,
            failed: failed.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn counts_gaps_and_never_treats_unobserved_time_as_healthy() {
        let mut locked = round(20, &[]);
        locked.checked = 0;
        // Rounds every 10 minutes, a locked round, then nothing for an hour.
        let rounds = [round(0, &[]), round(10, &[]), locked, round(90, &[])];
        let s = summarize(&rounds, at(0), at(100));
        assert_eq!(s.healthy, Span::minutes(20 + 10));
        assert_eq!(s.unhealthy, Span::zero());
        assert_eq!(s.gaps, [(at(20), at(90))]);
        assert_eq!(s.uptime(), Some(1.0));
        assert!(summarize(&[], at(0), at(10)).uptime().is_none());
    }

    #[test]
    fn incidents_track_recovery_flapping_and_lost_monitoring() {
        let rounds = [
            round(0, &["Blog down"]),
            round(10, &["Blog down", "MCP HTTP 500"]),
            round(20, &[]),
            round(30, &["Home down"]),
            round(40, &[]),
            // A failure, then the dashboard closed for hours.
            round(50, &["Home down"]),
            round(300, &["Home down"]),
        ];
        let s = summarize(&rounds, at(0), at(310));
        assert_eq!(s.incidents.len(), 4);
        assert_eq!(s.incidents[0].end, Some(at(20)));
        assert_eq!(s.incidents[0].reasons, ["Blog down", "MCP HTTP 500"]);
        assert_eq!(
            (s.incidents[2].end, s.incidents[2].cut),
            (Some(at(70)), true)
        );
        assert_eq!(s.incidents[3].end, None);
        assert_eq!(s.recovery(), Some(Span::minutes(15)));
        assert_eq!(s.unhealthy, Span::minutes(20 + 10 + 20 + 10));
        let text = markdown(0, &s);
        assert!(
            text.contains("ongoing") && text.contains("monitoring stopped"),
            "{text}"
        );
    }

    #[test]
    fn alerts_once_per_confirmed_outage_and_on_recovery() {
        let mut n = Notifier::default();
        assert_eq!(n.see(0, &round(0, &["Home down"])), None);
        assert_eq!(n.see(0, &round(0, &[])), None);
        assert_eq!(n.see(0, &round(0, &["Home down"])), None);
        assert!(
            n.see(0, &round(0, &["Home down"]))
                .unwrap()
                .contains("degraded: Home down")
        );
        assert_eq!(n.see(0, &round(0, &["Home down"])), None);
        assert_eq!(n.see(1, &round(0, &["Blog down"])), None);
        let mut locked = round(0, &[]);
        locked.checked = 0;
        assert_eq!(n.see(0, &locked), None);
        assert_eq!(
            n.see(0, &round(0, &[])).as_deref(),
            Some("production recovered")
        );
        assert_eq!(n.see(0, &round(0, &[])), None);
    }

    #[test]
    fn stores_reads_back_and_shares_the_file() {
        let dir = std::env::temp_dir().join(format!("zaws-history-{}", std::process::id()));
        let file = dir.join("h.sqlite3");
        let a = Store::open(&file).unwrap();
        let b = Store::open(&file).unwrap();
        let now = Utc::now();
        a.add_round(
            0,
            &Round {
                at: now - Span::minutes(5),
                ..round(0, &["Home down"])
            },
        )
        .unwrap();
        let mut stats = crate::cf::EnvStats::default();
        stats.deployments.push(crate::cf::Deploy {
            when: now - Span::minutes(3),
            version: "0123456789".into(),
            ..Default::default()
        });
        a.add_snapshot(now, 0, &stats).unwrap();
        a.add_snapshot(now, 0, &stats).unwrap();
        let s = b
            .summary(0, now - Span::hours(1), now + Span::seconds(1))
            .unwrap();
        assert_eq!(s.incidents.len(), 1);
        assert_eq!(s.deployments.len(), 1);
        assert!(
            b.summary(1, now - Span::hours(1), now)
                .unwrap()
                .uptime()
                .is_none()
        );
        // Reopening runs no migration twice; a newer schema is refused.
        drop((a, b));
        let c = Store::open(&file).unwrap();
        c.0.pragma_update(None, "user_version", 99).unwrap();
        drop(c);
        assert!(Store::open(&file).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
