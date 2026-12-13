//! One-shot and headless commands: status, doctor, watch and report.
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc;

use anyhow::Result;
use serde_json::json;

use crate::app::{App, Msg, grade};
use crate::config::{self, CHECKS, ENVS};
use crate::{cf, health, history};

pub fn usage() -> Result<()> {
    eprintln!(
        "usage: zaws-cli [demo | status [--json] | doctor | watch [--notify] | report [--days 1-90]]"
    );
    std::process::exit(64)
}

pub fn open_archive(app: &mut App) {
    match history::path().and_then(|path| history::Store::open(&path)) {
        Ok(store) => app.archive = Some(store),
        Err(err) => app.archive_error = Some(format!("History unavailable: {err:#}")),
    }
}

/// Markdown for both environments over the past `days`, from the local history only.
pub fn report(days: i64) -> Result<()> {
    let store = history::Store::open(&history::path()?)?;
    let to = chrono::Utc::now();
    let from = to - chrono::Duration::days(days);
    println!("# zaws report: past {days} days\n");
    for env in 0..ENVS.len() {
        println!("{}", history::markdown(env, &store.summary(env, from, to)?));
    }
    Ok(())
}

/// The dashboard's probes and Cloudflare refresh without a screen: records history and alerts.
pub fn watch(notify: bool) -> Result<()> {
    let mut app = App::new();
    open_archive(&mut app);
    let (tx, rx) = mpsc::channel();
    // Held so the probe and analytics threads keep their schedules. Logs load once, then stop.
    let mut triggers = Vec::new();
    for (i, env) in ENVS.iter().enumerate() {
        let (go, wait) = mpsc::channel();
        triggers.push(go);
        crate::spawn_health(
            i,
            tx.clone(),
            wait,
            Arc::new(AtomicU64::new(env.probe_every_secs)),
        );
    }
    let (cloud_go, cloud_rx) = mpsc::channel();
    triggers.push(cloud_go);
    crate::spawn_cloud(
        tx,
        cloud_rx,
        mpsc::channel().1,
        mpsc::channel().1,
        mpsc::channel().1,
    );
    match &app.archive_error {
        Some(why) => eprintln!("{why}"),
        None => println!("Recording to {}", history::path()?.display()),
    }
    println!(
        "Watching {}. Ctrl-C stops.",
        ENVS.map(|e| e.name).join(" and ")
    );
    let mut shown_error = app.archive_error.clone();
    for msg in rx {
        if let Msg::Round(env, round) = &msg {
            println!(
                "{} {} {}/{} passed{}",
                round.at.format("%m-%d %H:%M UTC"),
                ENVS[*env].name,
                round.checked as usize - round.failed.len(),
                round.checked,
                if round.failed.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", round.failed.join("; "))
                }
            );
        }
        app.update(msg);
        if app.archive_error != shown_error {
            shown_error = app.archive_error.clone();
            eprintln!(
                "{}",
                shown_error.as_deref().unwrap_or("History saved again")
            );
        }
        for alert in app.alerts.drain(..) {
            println!("! {alert}");
            if notify && !notify_mac(&alert) {
                eprintln!("Could not send a notification (osascript)");
            }
        }
    }
    Ok(())
}

/// The text goes in as an argument, never into the script, so it cannot break out of it.
fn notify_mac(text: &str) -> bool {
    Command::new("osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title \"zaws\"",
            "-e",
            "end run",
            text,
        ])
        .status()
        .is_ok_and(|s| s.success())
}

const GRADES: [&str; 3] = ["All clear", "Degraded", "Trouble"];

/// Probes both environments and loads Cloudflare once. Returns the exit code: the grade.
pub fn status(as_json: bool) -> i32 {
    let mut app = App::new();
    let access = config::access_token();
    let (probes, cloud) = std::thread::scope(|s| {
        let probes: Vec<_> = ENVS
            .iter()
            .map(|env| {
                let access = (env.name == "staging").then_some(access.as_ref()).flatten();
                s.spawn(move || {
                    let key = config::mcp_key(env.name);
                    health::probe_all(&health::agent(), env.url, access, key.as_deref())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let cloud = s.spawn(|| {
            let token = config::token()
                .ok_or_else(|| "no Cloudflare token (see zaws-cli doctor)".to_owned())?;
            // A token that fails counts like failed stats: never "All clear" on missing numbers.
            Ok(match cf::Client::new(token, config::account_id()) {
                Ok(client) => client.cloud(),
                Err(err) => cf::Cloud {
                    problems: vec![format!("{err:#}")],
                    ..Default::default()
                },
            })
        });
        (
            probes
                .into_iter()
                .map(|p| p.join().unwrap())
                .collect::<Vec<_>>(),
            cloud.join().unwrap(),
        )
    });
    for (env, list) in probes.iter().enumerate() {
        for (n, probe) in list.iter().enumerate() {
            app.update(Msg::Health(env, n, probe.clone()));
        }
    }
    let cloud_note = match cloud {
        Ok(cloud) if cloud.problems.is_empty() => {
            app.update(Msg::Cloud(Box::new(cloud)));
            None
        }
        Ok(cloud) => {
            let note = cloud.problems.join("; ");
            app.update(Msg::Cloud(Box::new(cloud)));
            Some(note)
        }
        Err(why) => Some(why),
    };
    let (score, reasons) = app.health();
    let code = grade(score);
    if as_json {
        let envs: Vec<_> = probes
            .iter()
            .zip(&ENVS)
            .map(|(list, env)| {
                let checks: Vec<_> = list
                    .iter()
                    .zip(CHECKS)
                    .map(|(p, (label, path, _))| {
                        json!({"label":label,"path":path,"ok":p.ok(),"locked":p.locked,
                            "status":p.result.as_ref().ok().map(|r| r.0),
                            "ms":p.result.as_ref().ok().map(|r| r.1),
                            "headers_ms":p.headers_ms,"problem":p.problem()})
                    })
                    .collect();
                json!({"name":env.name,"url":env.url,"checks":checks})
            })
            .collect();
        let out = json!({
            "checked_at": chrono::Utc::now().to_rfc3339(),
            "score": score, "grade": GRADES[code as usize], "exit_code": code,
            "reasons": reasons, "environments": envs,
            "cloudflare": {"ok": cloud_note.is_none(), "problem": cloud_note},
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
        return code;
    }
    println!(
        "Health {score} · {} · {}",
        GRADES[code as usize],
        chrono::Utc::now().format("%Y-%m-%d %H:%M UTC")
    );
    for (list, env) in probes.iter().zip(&ENVS) {
        let judged: Vec<_> = list.iter().zip(CHECKS).filter(|(p, _)| !p.locked).collect();
        let failed: Vec<_> = judged
            .iter()
            .filter_map(|(p, (label, ..))| Some(format!("{label} {}", p.problem()?)))
            .collect();
        let locked = list.len() - judged.len();
        println!(
            "{:<11} {}/{} passed{}{}",
            env.name,
            judged.len() - failed.len(),
            judged.len(),
            if locked > 0 {
                format!(" · {locked} behind Access")
            } else {
                String::new()
            },
            if failed.is_empty() {
                String::new()
            } else {
                format!(" · {}", failed.join("; "))
            }
        );
    }
    println!(
        "{:<11} {}",
        "Cloudflare",
        cloud_note.as_deref().unwrap_or("stats loaded")
    );
    for reason in &reasons {
        println!("  · {reason}");
    }
    code
}

/// Where a secret comes from and how long it is. The value itself is never printed.
fn source(var: &str, value: &str) -> String {
    let from = if std::env::var(var).is_ok_and(|v| !v.trim().is_empty()) {
        var
    } else {
        "Keychain"
    };
    format!("from {from} ({} characters)", value.len())
}

/// Checks credentials, token permissions and local storage. Exit code 1 when a check fails.
pub fn doctor() -> i32 {
    let mut failed = false;
    let mut line = |ok: Option<bool>, what: &str, detail: &str| {
        let mark = match ok {
            Some(true) => "✓",
            Some(false) => {
                failed = true;
                "✗"
            }
            None => "–",
        };
        println!("{mark} {what:<24} {detail}");
    };
    line(
        None,
        "Terminal graphics",
        if crate::kitty::detect() {
            "Kitty graphics: the map and Traffic chart draw in pixels"
        } else {
            "braille: no Kitty graphics reply (ZAWS_GRAPHICS=kitty forces pixels)"
        },
    );
    match config::token() {
        None => line(
            Some(false),
            "Cloudflare token",
            "missing: set CLOUDFLARE_API_TOKEN or add it to the Keychain (README, Cloudflare token)",
        ),
        Some(token) => {
            line(
                Some(true),
                "Cloudflare token",
                &source("CLOUDFLARE_API_TOKEN", &token),
            );
            match cf::Client::new(token, config::account_id()) {
                Err(err) => line(Some(false), "Account", &format!("{err:#}")),
                Ok(client) => {
                    let tail = client
                        .account
                        .get(client.account.len().saturating_sub(4)..)
                        .unwrap_or("");
                    line(Some(true), "Account", &format!("…{tail}"));
                    for (name, result) in client.permissions() {
                        match result {
                            Ok(()) => line(Some(true), name, "readable"),
                            Err(err) => line(Some(false), name, &format!("{err:#}")),
                        }
                    }
                }
            }
        }
    }
    let staging = &ENVS[1];
    match config::access_token() {
        None => line(
            None,
            "Access service token",
            "not set: staging pages behind the login stay neutral",
        ),
        Some(access) => {
            let probe = health::probe(&health::agent(), staging.url, "/", 200, Some(&access), None);
            match probe.result {
                _ if probe.locked => line(
                    Some(false),
                    "Access service token",
                    "staging still shows the Access login",
                ),
                Ok((status, _)) => line(
                    Some(true),
                    "Access service token",
                    &format!("staging answered HTTP {status}"),
                ),
                Err(err) => line(
                    Some(false),
                    "Access service token",
                    &format!("staging unreachable: {err}"),
                ),
            }
        }
    }
    for env in &ENVS {
        let what = format!("MCP key ({})", env.name);
        let Some(key) = config::mcp_key(env.name) else {
            line(None, &what, "not set: the MCP check expects 401");
            continue;
        };
        let access = config::access_token().filter(|_| env.name == "staging");
        let probe = health::probe(
            &health::agent(),
            env.url,
            config::MCP_PATH,
            200,
            access.as_ref(),
            Some(&key),
        );
        let detail = source(&format!("ZAWS_MCP_KEY_{}", env.name.to_uppercase()), &key);
        match probe.problem() {
            None => line(Some(true), &what, &format!("{detail}, tools listed")),
            Some(problem) => line(Some(false), &what, &format!("{detail}, {problem}")),
        }
    }
    // main already refused an invalid file, so only presence is left to report.
    match config::config_path().filter(|p| p.exists()) {
        Some(path) => line(Some(true), "Thresholds", &path.display().to_string()),
        None => line(None, "Thresholds", "no file: defaults (README, Thresholds)"),
    }
    match history::path().and_then(|path| history::Store::open(&path).map(|_| path)) {
        Ok(path) => line(Some(true), "History", &path.display().to_string()),
        Err(err) => line(Some(false), "History", &format!("{err:#}")),
    }
    i32::from(failed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn secrets_show_only_their_source_and_length() {
        let shown = super::source("ZAWS_TEST_UNSET_VARIABLE", "s3cr3t-value");
        assert_eq!(shown, "from Keychain (12 characters)");
        assert!(!shown.contains("s3cr3t"));
    }
}
