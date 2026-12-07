//! zaws: a terminal dashboard for the zawdam.dev portfolio on Cloudflare.
//!
//! Three background workers send messages to the screen loop: page probes (production every
//! 10 minutes, staging every 5 hours),
//! Cloudflare analytics every 60 s and Workers Logs every 30 s. `r` asks all of them to run now.
//! Only the probes load the site; the other two read Cloudflare's API.

mod app;
mod cf;
mod config;
mod health;
mod logo;
mod ui;

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};

use app::{App, Msg, Tab};
use config::ENVS;

/// Waits for the interval or a manual refresh. False when the screen has closed.
fn wait(trigger: &Receiver<()>, every: Duration) -> bool {
    match trigger.recv_timeout(every) {
        Ok(()) | Err(RecvTimeoutError::Timeout) => {
            // Several presses of `r` become one round.
            while trigger.try_recv().is_ok() {}
            true
        }
        Err(RecvTimeoutError::Disconnected) => false,
    }
}

fn spawn_health(tx: Sender<Msg>, trigger: Receiver<()>, staging: Arc<Mutex<Option<String>>>) {
    thread::spawn(move || {
        let agent = health::agent();
        let access = config::access_token();
        let mcp_keys: Vec<_> = ENVS.iter().map(|env| config::mcp_key(env.name)).collect();
        let mut due = [Instant::now(); ENVS.len()];
        loop {
            let _ = tx.send(Msg::Busy(true));
            for (i, env) in ENVS.iter().enumerate() {
                if Instant::now() < due[i] {
                    continue;
                }
                let base = env
                    .url
                    .map(str::to_owned)
                    .or_else(|| staging.lock().ok()?.clone());
                // Only staging sits behind Access; production never gets the token.
                let token = if env.url.is_none() {
                    access.as_ref()
                } else {
                    None
                };
                let Some(base) = base else {
                    // Staging's address isn't known yet; look again shortly, not in 5 hours.
                    due[i] = Instant::now() + Duration::from_secs(15);
                    continue;
                };
                let probes = health::probe_all(&agent, &base, token, mcp_keys[i].as_deref());
                if tx.send(Msg::Health(i, probes)).is_err() {
                    return;
                }
                due[i] = Instant::now() + Duration::from_secs(env.probe_every_secs);
            }
            let _ = tx.send(Msg::Busy(false));
            let next = due
                .iter()
                .min()
                .unwrap()
                .saturating_duration_since(Instant::now());
            match trigger.recv_timeout(next) {
                Ok(()) => {
                    // Several presses of `r` become one round, of every environment.
                    while trigger.try_recv().is_ok() {}
                    due = [Instant::now(); ENVS.len()];
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
}

fn spawn_cloud(
    tx: Sender<Msg>,
    trigger: Receiver<()>,
    logs_trigger: Receiver<()>,
    staging: Arc<Mutex<Option<String>>>,
    health: Sender<()>,
) {
    thread::spawn(move || {
        let Some(token) = config::token() else {
            let _ = tx.send(Msg::NoCloud(
                "No Cloudflare token. Press ? for setup.".into(),
            ));
            return;
        };
        let client = match cf::Client::new(token, config::account_id()) {
            Ok(client) => Arc::new(client),
            Err(err) => {
                let _ = tx.send(Msg::NoCloud(format!("{err:#}")));
                return;
            }
        };

        let (logs_client, logs_tx) = (client.clone(), tx.clone());
        thread::spawn(move || {
            loop {
                let _ = logs_tx.send(Msg::Busy(true));
                for (i, env) in ENVS.iter().enumerate() {
                    let logs = logs_client
                        .logs(env.script)
                        .map_err(|err| format!("{err:#}"));
                    if logs_tx.send(Msg::Logs(i, logs)).is_err() {
                        return;
                    }
                }
                let _ = logs_tx.send(Msg::Busy(false));
                if !wait(&logs_trigger, Duration::from_secs(30)) {
                    return;
                }
            }
        });

        loop {
            let _ = tx.send(Msg::Busy(true));
            let cloud = client.cloud();
            if let Some(sub) = &cloud.subdomain {
                let url = format!("https://{}.{sub}.workers.dev", ENVS[1].script);
                let first = staging
                    .lock()
                    .map(|mut s| s.replace(url).is_none())
                    .unwrap_or(false);
                // Probe staging as soon as its address is known, not at the next round.
                if first {
                    let _ = health.send(());
                }
            }
            let _ = tx.send(Msg::Busy(false));
            if tx.send(Msg::Cloud(Box::new(cloud))).is_err()
                || !wait(&trigger, Duration::from_secs(60))
            {
                return;
            }
        }
    });
}

fn main() -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let staging = Arc::new(Mutex::new(None));
    let (health_go, health_rx) = mpsc::channel();
    let (cloud_go, cloud_rx) = mpsc::channel();
    let (logs_go, logs_rx) = mpsc::channel();
    spawn_health(tx.clone(), health_rx, staging.clone());
    spawn_cloud(tx, cloud_rx, logs_rx, staging, health_go.clone());
    let refresh = [health_go, cloud_go, logs_go];

    let mut app = App::new();
    ratatui::run(|terminal| -> Result<()> {
        while !app.quit {
            while let Ok(msg) = rx.try_recv() {
                app.update(msg);
            }
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            // About ten frames a second keeps the animations smooth and the CPU idle.
            if event::poll(Duration::from_millis(100))?
                && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
            {
                handle_key(&mut app, key.code, key.modifiers, &refresh);
            }
            app.tick = app.tick.wrapping_add(1);
        }
        Ok(())
    })
}

/// Puts text on the clipboard.
/// shortcut: uses macOS pbcopy only; add OSC 52 if zaws runs on another system or over SSH.
fn copy(text: &str) -> bool {
    let Ok(mut child) = Command::new("pbcopy").stdin(Stdio::piped()).spawn() else {
        return false;
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    written && child.wait().is_ok_and(|status| status.success())
}

fn copy_selected(app: &mut App) {
    let message = match app.selected_json() {
        Some(json) if copy(&json) => format!("Copied the event ({} bytes)", json.len()),
        Some(_) => "Could not reach the clipboard (pbcopy)".to_owned(),
        None => "No event selected".to_owned(),
    };
    app.notice = Some((message, app.tick));
}

fn handle_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers, refresh: &[Sender<()>]) {
    if app.help {
        app.help = false;
        return;
    }
    if app.confirm_quit {
        app.confirm_quit = false;
        app.quit = matches!(code, KeyCode::Char('y') | KeyCode::Enter);
        return;
    }
    if app.full_event {
        match code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => app.full_event = false,
            KeyCode::Char('j') | KeyCode::Down => app.scroll = app.scroll.saturating_add(1),
            KeyCode::Char('k') | KeyCode::Up => app.scroll = app.scroll.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => app.scroll = app.scroll.saturating_add(20),
            KeyCode::PageUp => app.scroll = app.scroll.saturating_sub(20),
            KeyCode::Char('g') | KeyCode::Home => app.scroll = 0,
            KeyCode::Char('y') => copy_selected(app),
            _ => {}
        }
        return;
    }
    match code {
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Esc => app.confirm_quit = true,
        KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => app.quit = true,
        KeyCode::Char('?') => app.help = true,
        KeyCode::Tab | KeyCode::BackTab => {
            app.tab = if app.tab == Tab::Overview {
                Tab::Logs
            } else {
                Tab::Overview
            }
        }
        KeyCode::Char('1') => app.tab = Tab::Overview,
        KeyCode::Char('2') => app.tab = Tab::Logs,
        KeyCode::Char('e') => {
            app.env = (app.env + 1) % ENVS.len();
            app.log_table.select(Some(0));
        }
        KeyCode::Char('f') => {
            app.errors_only = !app.errors_only;
            app.log_table.select(Some(0));
        }
        KeyCode::Char('p') => {
            app.hide_probes = !app.hide_probes;
            app.log_table.select(Some(0));
        }
        KeyCode::Char('r') => refresh.iter().for_each(|go| {
            let _ = go.send(());
        }),
        KeyCode::Enter if app.tab == Tab::Logs && app.selected_json().is_some() => {
            app.full_event = true;
            app.scroll = 0;
        }
        KeyCode::Char('y') if app.tab == Tab::Logs => copy_selected(app),
        KeyCode::Char('j') | KeyCode::Down => app.move_selection(1),
        KeyCode::Char('k') | KeyCode::Up => app.move_selection(-1),
        KeyCode::PageDown => app.move_selection(10),
        KeyCode::PageUp => app.move_selection(-10),
        KeyCode::Char('g') | KeyCode::Home => app.log_table.select(Some(0)),
        KeyCode::Char('G') | KeyCode::End => app.move_selection(isize::MAX / 2),
        _ => {}
    }
}
