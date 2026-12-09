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
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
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

fn spawn_health(tx: Sender<Msg>, trigger: Receiver<()>) {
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
                // Only staging sits behind Access; production never gets the token.
                let token = if env.name == "staging" {
                    access.as_ref()
                } else {
                    None
                };
                // One message per probe, so a hanging page does not hold back the others.
                let probes = health::probe_all(&agent, env.url, token, mcp_keys[i].as_deref());
                for (n, probe) in probes.enumerate() {
                    if tx.send(Msg::Health(i, n, probe)).is_err() {
                        return;
                    }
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

fn spawn_cloud(tx: Sender<Msg>, trigger: Receiver<()>, logs_trigger: Receiver<()>) {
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
    let (health_go, health_rx) = mpsc::channel();
    let (cloud_go, cloud_rx) = mpsc::channel();
    let (logs_go, logs_rx) = mpsc::channel();
    spawn_health(tx.clone(), health_rx);
    spawn_cloud(tx, cloud_rx, logs_rx);
    let refresh = [health_go, cloud_go, logs_go];

    let mut app = App::new();
    let started = Instant::now();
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
            // 100 ms per tick whatever the key presses, so animations and notices keep their pace.
            app.tick = (started.elapsed().as_millis() / 100) as u64;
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
    let message = match app.full_event.clone().or_else(|| app.selected_json()) {
        Some(json) if copy(&json) => format!("Copied the event ({} bytes)", json.len()),
        Some(_) => "Could not reach the clipboard (pbcopy)".to_owned(),
        None => "No event selected".to_owned(),
    };
    app.notice = Some((message, app.tick));
}

fn handle_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers, refresh: &[Sender<()>]) {
    if code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL) {
        app.quit = true;
        return;
    }
    if app.help {
        match code {
            KeyCode::Char('j') | KeyCode::Down => {
                app.help_scroll = app.help_scroll.saturating_add(1)
            }
            KeyCode::Char('k') | KeyCode::Up => app.help_scroll = app.help_scroll.saturating_sub(1),
            KeyCode::PageDown => app.help_scroll = app.help_scroll.saturating_add(10),
            KeyCode::PageUp => app.help_scroll = app.help_scroll.saturating_sub(10),
            _ => app.help = false,
        }
        return;
    }
    if app.confirm_quit {
        app.confirm_quit = false;
        app.quit = matches!(code, KeyCode::Char('y') | KeyCode::Enter);
        return;
    }
    if app.full_event.is_some() {
        match code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => app.full_event = None,
            KeyCode::Char('j') | KeyCode::Down => app.scroll = app.scroll.saturating_add(1),
            KeyCode::Char('k') | KeyCode::Up => app.scroll = app.scroll.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => {
                app.scroll = app.scroll.saturating_add(app.page)
            }
            KeyCode::PageUp => app.scroll = app.scroll.saturating_sub(app.page),
            KeyCode::Char('g') | KeyCode::Home => app.scroll = 0,
            // The draw clamps this to the last page.
            KeyCode::Char('G') | KeyCode::End => app.scroll = u16::MAX,
            KeyCode::Char('y') => copy_selected(app),
            _ => {}
        }
        return;
    }
    match code {
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Esc => app.confirm_quit = true,
        KeyCode::Char('?') => {
            app.help = true;
            app.help_scroll = 0;
        }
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
        KeyCode::Enter if app.tab == Tab::Logs => {
            app.full_event = app.selected_json();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn press(app: &mut App, code: KeyCode) {
        handle_key(app, code, KeyModifiers::NONE, &[]);
    }

    #[test]
    fn ctrl_c_quits_from_every_mode() {
        let modes: [fn(&mut App); 4] = [
            |_| {},
            |a| a.help = true,
            |a| a.confirm_quit = true,
            |a| a.full_event = Some("{}".into()),
        ];
        for set in modes {
            let mut app = App::new();
            set(&mut app);
            handle_key(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL, &[]);
            assert!(app.quit);
        }
    }

    #[test]
    fn esc_asks_first() {
        let mut app = App::new();
        press(&mut app, KeyCode::Esc);
        assert!(app.confirm_quit && !app.quit);
        press(&mut app, KeyCode::Char('n'));
        assert!(!app.confirm_quit && !app.quit);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('y'));
        assert!(app.quit);
    }

    #[test]
    fn enter_on_an_empty_list_does_nothing() {
        let mut app = App::new();
        app.tab = Tab::Logs;
        press(&mut app, KeyCode::Enter);
        assert!(app.full_event.is_none());
    }

    #[test]
    fn full_view_pages_by_its_height() {
        let mut app = App::new();
        app.full_event = Some("{}".into());
        app.page = 7;
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.scroll, 7);
        press(&mut app, KeyCode::End);
        assert_eq!(app.scroll, u16::MAX);
    }
}
