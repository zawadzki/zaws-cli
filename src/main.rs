//! zaws: a terminal dashboard for the zawdam.dev portfolio on Cloudflare.
//!
//! Background workers send messages to the screen loop: page probes for production
//! (every 10 minutes) and for staging (every 5 hours), each on its own interval that `p` steps
//! through, Cloudflare analytics every 60 s and Workers Logs every 30 s. `r` asks all of them to run now.
//! Only probes load the site. Historical queries run on demand on a separate thread.

mod app;
mod cf;
mod cli;
mod config;
mod content;
mod d1;
mod demo;
mod deployment;
mod export;
mod health;
mod history;
mod kitty;
mod logo;
mod palette;
mod performance;
mod ui;
mod usage;

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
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

/// Like `wait`, but re-reads the interval each second, so a new one from `p` applies at once.
fn wait_probe(trigger: &Receiver<()>, every: &AtomicU64) -> bool {
    let start = Instant::now();
    loop {
        let left =
            Duration::from_secs(every.load(Ordering::Relaxed)).saturating_sub(start.elapsed());
        if left.is_zero() {
            return true;
        }
        match trigger.recv_timeout(left.min(Duration::from_secs(1))) {
            Ok(()) => {
                // Several presses of `r` become one round.
                while trigger.try_recv().is_ok() {}
                return true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

/// Probes one environment's pages, each environment on its own thread and interval.
fn spawn_health(i: usize, tx: Sender<Msg>, trigger: Receiver<()>, every: Arc<AtomicU64>) {
    thread::spawn(move || {
        let agent = health::agent();
        let env = &ENVS[i];
        // Only staging sits behind Access; production never gets the token.
        let access = (env.name == "staging").then(config::access_token).flatten();
        let mcp_key = config::mcp_key(env.name);
        loop {
            let _ = tx.send(Msg::Busy(true));
            let mut round = history::Round {
                at: chrono::Utc::now(),
                every: every.load(Ordering::Relaxed) as i64,
                checked: 0,
                failed: Vec::new(),
            };
            // One message per probe, so a hanging page does not hold back the others.
            let probes = health::probe_all(&agent, env.url, access.as_ref(), mcp_key.as_deref());
            for (n, probe) in probes.enumerate() {
                if !probe.locked {
                    round.checked += 1;
                    if let Some(problem) = probe.problem() {
                        round
                            .failed
                            .push(format!("{} {problem}", config::CHECKS[n].0));
                    }
                }
                if tx.send(Msg::Health(i, n, probe)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::Round(i, round));
            let _ = tx.send(Msg::Busy(false));
            if !wait_probe(&trigger, &every) {
                return;
            }
        }
    });
}

enum Lookup {
    History(cf::LogQuery),
    Performance(performance::Query),
    D1(performance::Query),
}

struct CompareQuery {
    env: usize,
    generation: u64,
    windows: deployment::Windows,
}

fn spawn_cloud(
    tx: Sender<Msg>,
    trigger: Receiver<()>,
    logs_trigger: Receiver<()>,
    queries: Receiver<Lookup>,
    comparisons: Receiver<CompareQuery>,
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

        let (compare_client, compare_tx) = (client.clone(), tx.clone());
        thread::spawn(move || {
            while let Ok(first) = comparisons.recv() {
                let query = comparisons.try_iter().last().unwrap_or(first);
                let result = compare_client
                    .compare(query.env, query.windows)
                    .map(Box::new)
                    .map_err(|e| e.to_string());
                if compare_tx
                    .send(Msg::Comparison(query.generation, result))
                    .is_err()
                {
                    break;
                }
            }
        });

        let (history_client, history_tx) = (client.clone(), tx.clone());
        thread::spawn(move || {
            while let Ok(mut query) = queries.recv() {
                if let Some(latest) = queries.try_iter().last() {
                    query = latest;
                }
                let message = match query {
                    Lookup::History(query) => {
                        let result = history_client.history(&query);
                        Msg::History(query, result)
                    }
                    Lookup::Performance(query) => {
                        let result = history_client
                            .performance(query.env, query.from, query.to)
                            .map_err(|e| e.to_string());
                        Msg::Performance(query, result)
                    }
                    Lookup::D1(query) => {
                        let result = history_client
                            .d1_queries(query.env, query.from, query.to)
                            .map_err(|e| format!("{e:#}"));
                        Msg::D1(query, result)
                    }
                };
                if history_tx.send(message).is_err() {
                    break;
                }
            }
        });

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
    // A broken file stops every command: silently ignored limits would mislead.
    if let Err(why) = config::load_thresholds() {
        eprintln!("Invalid thresholds file, {why}");
        std::process::exit(78);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] => dashboard(false),
        ["demo"] => dashboard(true),
        ["watch"] => cli::watch(false),
        ["watch", "--notify"] => cli::watch(true),
        ["report"] => cli::report(7),
        ["report", "--days", n] => match n.parse() {
            Ok(days @ 1..=90) => cli::report(days),
            _ => cli::usage(),
        },
        ["status"] => std::process::exit(cli::status(false)),
        ["status", "--json"] => std::process::exit(cli::status(true)),
        ["doctor"] => std::process::exit(cli::doctor()),
        _ => cli::usage(),
    }
}

fn dashboard(demo: bool) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let (prod_go, prod_rx) = mpsc::channel();
    let (staging_go, staging_rx) = mpsc::channel();
    let (cloud_go, cloud_rx) = mpsc::channel();
    let (logs_go, logs_rx) = mpsc::channel();
    let probe_every = ENVS
        .each_ref()
        .map(|env| Arc::new(AtomicU64::new(env.probe_every_secs)));
    let (query_tx, queries) = mpsc::channel();
    let (compare_tx, comparisons) = mpsc::channel();
    let mut app = if demo {
        let app = demo::app();
        let events = app.logs[0].clone().unwrap_or_default();
        demo::spawn(tx, queries, comparisons, events);
        app
    } else {
        for (i, rx) in [prod_rx, staging_rx].into_iter().enumerate() {
            spawn_health(i, tx.clone(), rx, probe_every[i].clone());
        }
        spawn_cloud(tx, cloud_rx, logs_rx, queries, comparisons);
        let mut app = App::new();
        cli::open_archive(&mut app);
        app
    };
    // In the demo nothing listens: `r` does nothing.
    let refresh = [prod_go, staging_go, cloud_go, logs_go];
    let started = Instant::now();
    if kitty::detect() {
        kitty::enable();
    }
    ratatui::run(|terminal| -> Result<()> {
        while !app.quit {
            while let Ok(msg) = rx.try_recv() {
                app.update(msg);
            }
            // Alerts already showed as a notice; only `watch` sends them on.
            app.alerts.clear();
            if let Some(view) = &mut app.deployment
                && std::mem::take(&mut view.pending)
                && let Ok(windows) = view.windows
                && compare_tx
                    .send(CompareQuery {
                        env: app.env,
                        generation: view.generation,
                        windows,
                    })
                    .is_err()
            {
                view.report = Some(Err("Cloudflare unavailable".into()));
            }
            if let Some(query) = app.performance.pending.take()
                && query_tx.send(Lookup::Performance(query)).is_err()
            {
                app.performance
                    .finish(query, Err("Cloudflare unavailable".into()));
            }
            if let Some(query) = app.d1.pending.take()
                && query_tx.send(Lookup::D1(query)).is_err()
            {
                app.d1.finish(query, Err("Cloudflare unavailable".into()));
            }
            if let Some(query) = app.pending.take()
                && query_tx.send(Lookup::History(query)).is_err()
            {
                app.close_history();
                app.notice = Some(("Cloudflare unavailable".into(), app.tick));
            }
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            kitty::flush(terminal.backend_mut())?;
            // About ten frames a second keeps the animations smooth and the CPU idle.
            if event::poll(Duration::from_millis(100))?
                && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
            {
                handle_key(&mut app, key.code, key.modifiers, &refresh, &probe_every);
            }
            // 100 ms per tick whatever the key presses, so animations and notices keep their pace.
            app.tick = (started.elapsed().as_millis() / 100) as u64;
        }
        kitty::clear(terminal.backend_mut())?;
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

fn handle_key(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
    refresh: &[Sender<()>],
    probe_every: &[Arc<AtomicU64>; 2],
) {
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
    if app.tab == Tab::Overview
        && let Some(index) = app.deployment_index()
        && !matches!(code, KeyCode::Char('?' | 'q'))
    {
        match code {
            KeyCode::Esc | KeyCode::Char('D' | '1') => app.deployment = None,
            KeyCode::Char('j') | KeyCode::Down if index + 1 < app.deployments().len().min(5) => {
                app.select_deployment(index + 1)
            }
            KeyCode::Char('k') | KeyCode::Up if index > 0 => app.select_deployment(index - 1),
            KeyCode::PageUp | KeyCode::PageDown => {
                if let Some(view) = &mut app.deployment {
                    view.scroll = if code == KeyCode::PageDown {
                        view.scroll.saturating_add(5)
                    } else {
                        view.scroll.saturating_sub(5)
                    };
                }
            }
            KeyCode::Char('r') => app.select_deployment(index),
            KeyCode::Enter => app.open_version_logs(),
            KeyCode::Char('e') => {
                app.switch_environment();
                app.select_deployment(0);
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('2') => {
                app.deployment = None;
                app.tab = Tab::Logs;
            }
            _ => {}
        }
        return;
    }
    if app.show_usage && !matches!(code, KeyCode::Char('?' | 'r' | 'q')) {
        match code {
            KeyCode::Esc | KeyCode::Char('u' | '1') => app.show_usage = false,
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('2') => {
                app.show_usage = false;
                app.tab = Tab::Logs;
            }
            _ => {}
        }
        return;
    }
    if let Some(table) = &mut app.comparison
        && !matches!(code, KeyCode::Char('?' | 'r' | 'q'))
    {
        match code {
            KeyCode::Esc | KeyCode::Char('v' | '1') => app.comparison = None,
            KeyCode::Char('j') | KeyCode::Down => table.select_next(),
            KeyCode::Char('k') | KeyCode::Up => table.select_previous(),
            KeyCode::Char('g') | KeyCode::Home => table.select_first(),
            KeyCode::Char('G') | KeyCode::End => table.select_last(),
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('2') => {
                app.comparison = None;
                app.tab = Tab::Logs;
            }
            _ => {}
        }
        return;
    }
    if let Some(export) = app.export.take() {
        if code == KeyCode::Enter {
            let message = match export.save(std::path::Path::new(".")) {
                Ok(()) => format!("Saved ./{}", export.name),
                Err(err) => format!("Export failed: {err}"),
            };
            app.notice = Some((message, app.tick));
        }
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
    if let Some(input) = &mut app.search_input {
        match code {
            KeyCode::Esc => app.search_input = None,
            KeyCode::Enter => {
                let query = app.search_input.take().unwrap();
                app.set_search(query);
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) => input.push(c),
            _ => {}
        }
        return;
    }
    if let Some((input, selected)) = &mut app.palette {
        let hits = palette::find(input);
        match code {
            KeyCode::Esc => app.palette = None,
            KeyCode::Up => *selected = selected.saturating_sub(1),
            KeyCode::Down => *selected = (*selected + 1).min(hits.len().saturating_sub(1)),
            KeyCode::Backspace => {
                input.pop();
                *selected = 0;
            }
            KeyCode::Char(c) => {
                input.push(c);
                *selected = 0;
            }
            KeyCode::Enter => {
                let keys = hits.get(*selected).map_or("", |&i| palette::COMMANDS[i].1);
                app.palette = None;
                for key in keys.chars() {
                    handle_key(
                        app,
                        KeyCode::Char(key),
                        KeyModifiers::NONE,
                        refresh,
                        probe_every,
                    );
                }
            }
            _ => {}
        }
        return;
    }
    if code == KeyCode::Char(':') {
        app.palette = Some((String::new(), 0));
        return;
    }
    if code == KeyCode::Char('o') {
        let message = match app.dashboard_url() {
            Some(url)
                if Command::new("open")
                    .arg(&url)
                    .status()
                    .is_ok_and(|s| s.success()) =>
            {
                "Opened the Cloudflare dashboard".into()
            }
            Some(url) => format!("Could not open {url}"),
            None => "Dashboard link needs Cloudflare data".into(),
        };
        app.notice = Some((message, app.tick));
        return;
    }
    if app.time_picker {
        match code {
            KeyCode::Esc => app.time_picker = false,
            KeyCode::Char(range @ ('1' | '2' | '3' | 'd')) => app.run_history(range),
            _ => {}
        }
        return;
    }
    if app.tab == Tab::Performance && !matches!(code, KeyCode::Char('q' | '?')) {
        let view = &mut app.performance;
        match code {
            KeyCode::Char('1') | KeyCode::Esc => app.tab = Tab::Overview,
            KeyCode::Char('2') | KeyCode::BackTab => app.tab = Tab::Logs,
            KeyCode::Char('4') | KeyCode::Tab => app.open_d1(),
            KeyCode::Char('t') => app.time_picker = true,
            KeyCode::Char('d') => app.run_history('d'),
            KeyCode::Char('r' | 'e') => {
                let range = view
                    .loading
                    .or_else(|| view.snapshot.as_ref().map(|(q, _)| *q))
                    .map_or('2', |q| q.range);
                if code == KeyCode::Char('e') {
                    app.switch_environment();
                }
                app.run_history(range);
            }
            KeyCode::Char('s') | KeyCode::Right | KeyCode::Left if !view.slow => {
                let count = performance::LABELS.len();
                view.sort = (view.sort + if code == KeyCode::Left { count - 1 } else { 1 }) % count;
                view.sort_routes();
            }
            KeyCode::Char('S') if !view.slow => {
                view.ascending = !view.ascending;
                view.sort_routes();
            }
            KeyCode::Char('w') => view.slow = !view.slow,
            KeyCode::Enter | KeyCode::Char('i') if view.slow => app.open_slow_request(),
            KeyCode::Char('j') | KeyCode::Down => view.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => view.move_by(-1),
            KeyCode::PageUp => view.move_by(-10),
            KeyCode::PageDown => view.move_by(10),
            KeyCode::Char('g') | KeyCode::Home => view.move_by(isize::MIN),
            KeyCode::Char('G') | KeyCode::End => view.move_by(isize::MAX),
            _ => {}
        }
        return;
    }
    if app.tab == Tab::D1 && !matches!(code, KeyCode::Char('q' | '?')) {
        let view = &mut app.d1;
        match code {
            KeyCode::Char('1') | KeyCode::Esc => app.tab = Tab::Overview,
            KeyCode::Char('2') => app.tab = Tab::Logs,
            KeyCode::Char('3') | KeyCode::BackTab => app.open_performance(),
            KeyCode::Char('5') | KeyCode::Tab => app.open_history(),
            KeyCode::Char('t') => app.time_picker = true,
            KeyCode::Char('d') => app.run_history('d'),
            KeyCode::Char('r' | 'e') => {
                let range = view
                    .loading
                    .or_else(|| view.snapshot.as_ref().map(|(q, _)| *q))
                    .map_or('3', |q| q.range);
                if code == KeyCode::Char('e') {
                    app.switch_environment();
                }
                app.run_history(range);
            }
            KeyCode::Char('s') | KeyCode::Right | KeyCode::Left => {
                let count = d1::LABELS.len();
                view.sort = (view.sort + if code == KeyCode::Left { count - 1 } else { 1 }) % count;
                view.sort_patterns();
            }
            KeyCode::Char('S') => {
                view.ascending = !view.ascending;
                view.sort_patterns();
            }
            KeyCode::Char('j') | KeyCode::Down => view.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => view.move_by(-1),
            KeyCode::PageUp => view.move_by(-10),
            KeyCode::PageDown => view.move_by(10),
            KeyCode::Char('g') | KeyCode::Home => view.move_by(isize::MIN),
            KeyCode::Char('G') | KeyCode::End => view.move_by(isize::MAX),
            _ => {}
        }
        return;
    }
    if app.tab == Tab::History && !matches!(code, KeyCode::Char('q' | '?')) {
        match code {
            KeyCode::Char('1') | KeyCode::Tab | KeyCode::Esc => app.tab = Tab::Overview,
            KeyCode::Char('2') => app.tab = Tab::Logs,
            KeyCode::Char('3') => app.open_performance(),
            KeyCode::Char('4') | KeyCode::BackTab => app.open_d1(),
            KeyCode::Char('w') => {
                app.history_days = if app.history_days == 7 { 30 } else { 7 };
                app.load_history();
            }
            KeyCode::Char('r') => app.load_history(),
            KeyCode::Char('e') => app.switch_environment(),
            KeyCode::Char('j') | KeyCode::Down => app.history_scroll += 1,
            KeyCode::Char('k') | KeyCode::Up => {
                app.history_scroll = app.history_scroll.saturating_sub(1)
            }
            KeyCode::PageDown => app.history_scroll += 10,
            KeyCode::PageUp => app.history_scroll = app.history_scroll.saturating_sub(10),
            KeyCode::Char('g') | KeyCode::Home => app.history_scroll = 0,
            KeyCode::Char('G') | KeyCode::End => app.history_scroll = u16::MAX,
            _ => {}
        }
        return;
    }
    match code {
        KeyCode::Char('D') if app.tab == Tab::Overview => app.select_deployment(0),
        KeyCode::Char('u') if app.tab == Tab::Overview => app.show_usage = true,
        KeyCode::Char('v') if app.tab == Tab::Overview => {
            app.comparison = Some(ratatui::widgets::TableState::new().with_selected(Some(0)));
        }
        KeyCode::Char('x') if app.tab == Tab::Logs => {
            app.export = export::Export::prepare(app.env_name(), &app.visible_logs());
            if app.export.is_none() {
                app.notice = Some(("No events to export".into(), app.tick));
            }
        }
        KeyCode::Esc if app.request.is_some() => app.close_request(),
        KeyCode::Esc if app.history.is_some() => app.close_history(),
        KeyCode::Char('r') if app.history.is_some() => app.retry_history(),
        KeyCode::Char('/') if app.history.is_some() => {}
        KeyCode::Char(' ' | 'l')
            if app.tab == Tab::Logs && app.history.is_none() && app.request.is_none() =>
        {
            if code == KeyCode::Char(' ') {
                app.toggle_pause();
            } else {
                app.follow = !app.follow;
                if app.follow {
                    app.paused = None;
                    app.log_table.select(Some(0));
                }
            }
        }
        KeyCode::Char('t' | 'd')
            if app.tab == Tab::Logs
                && app.request.is_none()
                && app.group.is_none()
                && app.history.is_none() =>
        {
            if code == KeyCode::Char('d') {
                app.run_history('d');
            } else {
                app.time_picker = true;
            }
        }
        KeyCode::Char('i' | 'f' | 'p' | '/' | 'n' | 'N') if app.request.is_some() => {}
        KeyCode::Char('i') if app.tab == Tab::Logs => app.inspect_request(),
        KeyCode::Char('c') if app.tab == Tab::Logs => {
            let message = match app.selected_request_id() {
                Some(id) if copy(id) => "Copied request ID",
                Some(_) => "Could not reach the clipboard (pbcopy)",
                None => "No request ID",
            };
            app.notice = Some((message.into(), app.tick));
        }
        KeyCode::Char('/') if app.tab == Tab::Logs => app.search_input = Some(String::new()),
        KeyCode::Char('n' | 'N') if app.tab == Tab::Logs => {
            app.next_match(code == KeyCode::Char('N'))
        }
        KeyCode::Esc if app.tab == Tab::Logs && !app.search.is_empty() => {
            app.set_search(String::new())
        }
        KeyCode::Esc if app.group.is_some() => app.leave_logs(),
        KeyCode::Char('f' | 'p') if app.group.is_some() => {}
        KeyCode::Enter if app.tab == Tab::Overview => app.open_group(),
        KeyCode::Char('z') if app.tab == Tab::Overview => {
            app.zoom = app
                .zoom
                .map_or(Some(0), |i| Some(i + 1).filter(|&n| n < ui::ZOOM.len()));
        }
        KeyCode::Esc if app.tab == Tab::Overview && app.zoom.is_some() => app.zoom = None,
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Esc => app.confirm_quit = true,
        KeyCode::Char('?') => {
            app.help = true;
            app.help_scroll = 0;
        }
        KeyCode::Char('3') => app.open_performance(),
        KeyCode::Char('4') => app.open_d1(),
        KeyCode::Char('5') => app.open_history(),
        KeyCode::Tab if app.tab == Tab::Overview => app.tab = Tab::Logs,
        KeyCode::BackTab if app.tab == Tab::Logs => app.leave_logs(),
        KeyCode::BackTab => app.open_history(),
        KeyCode::Tab => app.open_performance(),
        KeyCode::Char('1') => app.leave_logs(),
        KeyCode::Char('2') => app.tab = Tab::Logs,
        KeyCode::Char('e') => app.switch_environment(),
        KeyCode::Char('f') => {
            app.errors_only = !app.errors_only;
            app.log_table.select(Some(0));
        }
        KeyCode::Char('p') => {
            // Logs: our own probes; Overview: the shown environment's probe interval.
            if app.tab == Tab::Logs {
                app.hide_probes = !app.hide_probes;
                app.log_table.select(Some(0));
            } else {
                let step = &mut app.probe_step[app.env];
                *step = (*step + 1) % config::PROBE_STEPS.len();
                let (secs, label) = config::PROBE_STEPS[*step];
                probe_every[app.env].store(secs, Ordering::Relaxed);
                let name = ENVS[app.env].name;
                app.notice = Some((format!("Probing {name} every {label}"), app.tick));
            }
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
        KeyCode::Char('g') | KeyCode::Home => app.move_selection(isize::MIN),
        KeyCode::Char('G') | KeyCode::End => app.move_selection(isize::MAX / 2),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every() -> [Arc<AtomicU64>; 2] {
        [(); 2].map(|_| Arc::new(AtomicU64::new(0)))
    }

    fn press(app: &mut App, code: KeyCode) {
        handle_key(app, code, KeyModifiers::NONE, &[], &every());
    }

    #[test]
    fn search_combines_filters_and_wraps() {
        use serde_json::json;
        let mut app = App::new();
        app.tab = Tab::Logs;
        let event = |level: &str, id: &str| {
            cf::LogEvent::from(&json!({
                "$metadata":{"level":level,"requestId":id,"message":"Timeout"},
                "$workers":{"exception":{"stack":"at query"},"event":{"request":{"url":"/blog"}}}
            }))
        };
        app.logs[0] = Some(vec![
            event("error", "A1"),
            event("info", "B2"),
            event("error", "C3"),
        ]);
        press(&mut app, KeyCode::Char('f'));
        for (query, count) in [("A1", 1), ("BLOG", 2), ("query", 2), ("timeout", 2)] {
            for c in format!("/{query}").chars() {
                press(&mut app, KeyCode::Char(c));
            }
            press(&mut app, KeyCode::Enter);
            assert_eq!(app.visible_logs().len(), count);
        }
        press(&mut app, KeyCode::Char('N'));
        assert_eq!(app.log_table.selected(), Some(1));
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.log_table.selected(), Some(0));
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.search, "timeout");
        press(&mut app, KeyCode::Esc);
        assert!(app.search.is_empty() && !app.confirm_quit && !app.quit);
    }

    #[test]
    fn request_context_survives_refresh_and_stays_in_one_environment() {
        use serde_json::json;
        let mut app = App::new();
        app.tab = Tab::Logs;
        let event = |id: &str, level: &str, message: &str| {
            cf::LogEvent::from(&json!({
                "$metadata":{"level":level,"requestId":id,"message":message}
            }))
        };
        let mut events = vec![
            event("a", "error", "at run"),
            event("b", "error", "failed"),
            event("a", "error", "failed"),
            event("a", "info", "start"),
        ];
        app.update(Msg::Logs(0, Ok(events.clone())));
        app.update(Msg::Logs(1, Ok(vec![event("a", "info", "staging")])));
        app.errors_only = true;
        app.set_search("failed".into());
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('i'));
        assert_eq!(
            app.visible_logs()
                .iter()
                .map(|e| e.message.as_str())
                .collect::<Vec<_>>(),
            ["start", "failed", "at run"]
        );
        press(&mut app, KeyCode::Enter);
        assert!(app.full_event.as_ref().unwrap().contains("start"));
        press(&mut app, KeyCode::Esc);
        app.update(Msg::Logs(0, Err("offline".into())));
        assert_eq!(app.selected_request_id(), Some("a"));
        events.insert(0, event("c", "error", "failed"));
        app.update(Msg::Logs(0, Ok(events)));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.log_table.selected(), Some(2));
        assert_eq!(app.selected_request_id(), Some("a"));
        press(&mut app, KeyCode::Char('i'));
        app.update(Msg::Logs(0, Ok(vec![event("", "error", "failed")])));
        assert!(app.visible_logs().is_empty());
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('i'));
        assert!(app.request.is_none());
        assert_eq!(app.log_table.selected(), Some(0));
    }

    #[test]
    fn overview_groups_restore_filters_and_selection_after_reordering() {
        use serde_json::json;
        let mut app = App::new();
        let event = |message: &str, id: &str| {
            cf::LogEvent::from(&json!({
                "$metadata":{"level":"error","requestId":id,"message":message}
            }))
        };
        let mut probe = event(" second ", "probe");
        probe.raw["$workers"]["event"]["request"]["headers"]["user-agent"] =
            json!(config::PROBE_USER_AGENT);
        let mut events = vec![
            event("first", "1"),
            event("first", "2"),
            event("first", "3"),
            event("second\ncontext", "4"),
            probe,
            event("at run", "4"),
        ];
        app.update(Msg::Logs(0, Ok(events.clone())));
        app.errors_only = true;
        app.set_search("first".into());
        app.log_table.select(Some(1));
        assert_eq!(app.error_groups().len(), 2);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert!(app.tab == Tab::Logs);
        assert_eq!(app.visible_logs().len(), app.error_groups()[1].count);
        assert_eq!(app.visible_logs().len(), 2);
        press(&mut app, KeyCode::Char('i'));
        assert_eq!(app.visible_logs().len(), 2);
        press(&mut app, KeyCode::Esc);
        events.insert(0, event("second", "5"));
        events.insert(0, event("second", "6"));
        events.insert(0, event("first", "7"));
        events.insert(0, event("second", "8"));
        app.update(Msg::Logs(0, Ok(events)));
        assert_eq!(app.selected_request_id(), Some("4"));
        press(&mut app, KeyCode::Esc);
        assert!(app.tab == Tab::Overview && app.hide_probes && app.errors_only);
        assert_eq!(app.group_index(&app.error_groups()), 0);
        assert_eq!(app.search, "first");
        assert_eq!(app.selected_request_id(), Some("2"));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('i'));
        press(&mut app, KeyCode::Char('e'));
        assert!(app.request.is_none() && app.group.is_none() && app.visible_logs().is_empty());
    }

    #[test]
    fn history_ignores_late_results_after_switching_environments() {
        let mut app = App::new();
        app.tab = Tab::Logs;
        app.set_search("failed".into());
        press(&mut app, KeyCode::Char('t'));
        press(&mut app, KeyCode::Char('1'));
        let first = app.pending.take().unwrap();
        assert_eq!((first.to - first.from).num_minutes(), 15);
        assert_eq!(first.text, "failed");
        press(&mut app, KeyCode::Char('e'));
        assert!(app.history.is_none());
        for range in ['2', '3'] {
            press(&mut app, KeyCode::Char('t'));
            press(&mut app, KeyCode::Char(range));
            let query = app.pending.take().unwrap();
            assert_eq!(
                (query.to - query.from).num_hours(),
                if range == '2' { 1 } else { 24 }
            );
            app.update(Msg::History(first.clone(), Err(anyhow::anyhow!("old"))));
            assert!(app.history.as_ref().unwrap().loading);
            press(&mut app, KeyCode::Esc);
            press(&mut app, KeyCode::Char('e'));
        }
        app.update(Msg::NoCloud("No token".into()));
        press(&mut app, KeyCode::Char('t'));
        press(&mut app, KeyCode::Char('3'));
        assert!(app.pending.is_none() && app.history.is_none());
    }

    #[test]
    fn follow_and_pause_only_affect_the_live_list() {
        let mut app = App::new();
        app.tab = Tab::Logs;
        let events = |n: usize| {
            (1..=n)
                .rev()
                .map(|i| {
                    cf::LogEvent::from(&serde_json::json!({
                        "$metadata":{"requestId":i.to_string()}
                    }))
                })
                .collect()
        };
        app.update(Msg::Logs(0, Ok(events(1))));
        press(&mut app, KeyCode::Char('l'));
        app.update(Msg::Logs(0, Ok(events(2))));
        assert_eq!(app.selected_request_id(), Some("2"));
        press(&mut app, KeyCode::Char(' '));
        app.update(Msg::Logs(0, Ok(events(3))));
        assert_eq!(app.visible_logs().len(), 2);
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.selected_request_id(), Some("3"));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char(' '));
        app.update(Msg::Logs(0, Ok(events(4))));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.selected_request_id(), Some("2"));
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Char('e'));
        assert!(app.paused.is_none() && !app.follow && app.visible_logs().is_empty());
    }

    #[test]
    fn version_logs_keep_full_ids_and_restore_filters() {
        let mut app = App::new();
        app.search = "old".into();
        app.errors_only = true;
        let mut cloud = cf::Cloud::default();
        let now = chrono::Utc::now();
        cloud.envs[0].deployments_ok = true;
        cloud.envs[0].deployments = (1..=6)
            .map(|i| cf::Deploy {
                when: now - chrono::Duration::hours(i),
                version: format!("version-{i}-full"),
                ..Default::default()
            })
            .collect();
        app.update(Msg::Cloud(Box::new(cloud)));
        press(&mut app, KeyCode::Char('D'));
        let first = app.deployment.as_ref().unwrap().generation;
        press(&mut app, KeyCode::Down);
        app.update(Msg::Comparison(first, Err("late".into())));
        assert!(app.deployment.as_ref().unwrap().report.is_none());
        press(&mut app, KeyCode::Enter);
        let query = app.pending.take().unwrap();
        assert_eq!(query.version.as_deref(), Some("version-2-full"));
        assert_eq!(query.from, now - chrono::Duration::hours(2));
        assert!(query.to < now - chrono::Duration::hours(1));
        assert!(
            app.tab == Tab::Logs && query.text.is_empty() && !app.errors_only && !app.hide_probes
        );
        press(&mut app, KeyCode::Esc);
        assert!(
            app.tab == Tab::Overview && app.errors_only && app.hide_probes && app.search == "old"
        );
        assert_eq!(app.deployment_index(), Some(1));
        for _ in 0..6 {
            press(&mut app, KeyCode::Down);
        }
        assert_eq!(app.deployment_index(), Some(4));
        press(&mut app, KeyCode::Char('e'));
        assert!(app.deployment.is_none() && app.env == 1);
        press(&mut app, KeyCode::Char('D'));
        assert!(app.deployment.is_none());
    }

    #[test]
    fn demo_fills_every_tab_at_both_widths() {
        let mut app = demo::app();
        let (tx, rx) = mpsc::channel();
        let (query_tx, queries) = mpsc::channel();
        let (compare_tx, comparisons) = mpsc::channel();
        demo::spawn(tx, queries, comparisons, vec![]);
        let checks: [(char, &[&str]); 5] = [
            ('1', &["DEMO", "Pages", "Traffic"]),
            ('2', &["Logs"]),
            ('3', &["GET /blog/:slug", "Wall p50/95/99"]),
            ('4', &["! SELECT projects"]),
            ('5', &["Observed uptime", "Home down", "Largest gaps"]),
        ];
        for (key, expected) in checks {
            press(&mut app, KeyCode::Char(key));
            if let Some(q) = app.performance.pending.take() {
                query_tx.send(Lookup::Performance(q)).unwrap();
                app.update(rx.recv().unwrap());
            }
            if let Some(q) = app.d1.pending.take() {
                query_tx.send(Lookup::D1(q)).unwrap();
                app.update(rx.recv().unwrap());
            }
            for (w, h) in [(60, 30), (135, 45)] {
                let screen = ui::tests::render_at(&mut app, w, h);
                for text in expected {
                    if w > 100 || !["DEMO", "Traffic", "Wall p50/95/99"].contains(text) {
                        assert!(screen.contains(text), "{key}: {text} missing in {screen}");
                    }
                }
            }
        }
        // Deployment comparison answers from sample data too.
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char('D'));
        let view = app.deployment.as_mut().unwrap();
        assert!(std::mem::take(&mut view.pending));
        compare_tx
            .send(CompareQuery {
                env: 0,
                generation: view.generation,
                windows: view.windows.unwrap(),
            })
            .unwrap();
        app.update(rx.recv().unwrap());
        assert!(matches!(
            app.deployment.as_ref().unwrap().report,
            Some(Ok(_))
        ));
    }

    /// Every tab of the demo at a half-screen size and two narrower ones: each part of the
    /// header and footer fits whole, and values are never clipped.
    #[test]
    fn layout_fits_half_screen_and_narrow_terminals() {
        let mut app = demo::app();
        app.notice = None;
        let (tx, rx) = mpsc::channel();
        let (query_tx, queries) = mpsc::channel();
        demo::spawn(tx, queries, mpsc::channel().1, vec![]);
        for (w, h) in [(85, 44), (72, 40), (60, 30)] {
            for key in ['1', '2', '3', '4', '5'] {
                press(&mut app, KeyCode::Char(key));
                if let Some(q) = app.performance.pending.take() {
                    query_tx.send(Lookup::Performance(q)).unwrap();
                    app.update(rx.recv().unwrap());
                }
                if let Some(q) = app.d1.pending.take() {
                    query_tx.send(Lookup::D1(q)).unwrap();
                    app.update(rx.recv().unwrap());
                }
                let screen = ui::tests::render_at(&mut app, w, h);
                let lines: Vec<&str> = screen.lines().collect();
                let (header, footer) = (lines[0], lines[lines.len() - 1]);
                for n in ["1", "2", "3", "4", "5", "production", "● 95"] {
                    assert!(header.contains(n), "{w}/{key}: {n} missing in {header:?}");
                }
                // The tab strip does not change width between tabs.
                assert_eq!(header.find("DEMO"), {
                    let first = ui::tests::render_at(&mut demo::app(), w, h);
                    first.lines().next().unwrap().find("DEMO")
                });
                // Whole hints only, then a gap before the times.
                assert!(
                    footer.contains("  pages ") || footer.contains("  stats "),
                    "{footer:?}"
                );
                if key == '1' {
                    assert!(
                        screen.contains("180 ms") && !screen.contains(" 80 ms"),
                        "{screen}"
                    );
                    // The Status heartbeat row is gone: the logo sits right on the text.
                    let at = lines
                        .iter()
                        .position(|l| l.contains("probes passed"))
                        .unwrap();
                    let above: String = lines[at - 1].chars().take(w as usize / 2).collect();
                    assert!(!above.contains(['▁', '▃', '█']), "{screen}");
                    assert!(footer.contains("? help"), "{footer:?}");
                }
            }
        }
        press(&mut app, KeyCode::Char('1'));
        let screen = ui::tests::render_at(&mut app, 85, 44);
        for text in [
            "180 ms HIT",
            "0cac24b9",
            "→ month end",
            "in zawdam-portfolio",
            "no blog",
            "Meta Pixel statis…",
        ] {
            assert!(screen.contains(text), "{text} missing at 85×44: {screen}");
        }
        press(&mut app, KeyCode::Char('5'));
        let screen = ui::tests::render_at(&mut app, 85, 44);
        assert!(screen.contains("20m        Home down"), "{screen}");
    }

    #[test]
    fn palette_runs_the_selected_commands_keys() {
        let mut app = App::new();
        let type_in = |app: &mut App, text: &str| {
            press(app, KeyCode::Char(':'));
            text.chars().for_each(|c| press(app, KeyCode::Char(c)));
        };
        type_in(&mut app, "sw env");
        press(&mut app, KeyCode::Enter);
        assert!(app.palette.is_none() && app.env == 1);
        type_in(&mut app, "d");
        press(&mut app, KeyCode::Down);
        let screen = ui::tests::render_at(&mut app, 80, 24);
        assert!(
            screen.contains("Commands") && screen.contains("Deployments") && screen.contains(":d")
        );
        press(&mut app, KeyCode::Esc);
        assert!(app.palette.is_none() && !app.confirm_quit);
        type_in(&mut app, "hist");
        press(&mut app, KeyCode::Enter);
        assert!(app.tab == Tab::History);
        // Typing q filters; it does not quit.
        type_in(&mut app, "qx");
        assert!(!app.quit);
        press(&mut app, KeyCode::Enter);
        assert!(!app.quit && app.palette.is_none());
    }

    #[test]
    fn zoom_steps_through_overview_panels_and_escape_restores() {
        let mut app = App::new();
        let mut seen = Vec::new();
        for _ in 0..ui::ZOOM.len() {
            press(&mut app, KeyCode::Char('z'));
            seen.push(ui::ZOOM[app.zoom.unwrap()]);
            // Each panel takes the whole tab, even one a short terminal drops.
            let screen = ui::tests::render_at(&mut app, 80, 14);
            assert!(screen.contains(seen.last().unwrap()), "{screen}");
        }
        assert_eq!(seen, ui::ZOOM);
        press(&mut app, KeyCode::Char('z'));
        assert_eq!(app.zoom, None);
        press(&mut app, KeyCode::Char('z'));
        press(&mut app, KeyCode::Esc);
        assert!(app.zoom.is_none() && !app.confirm_quit);
        press(&mut app, KeyCode::Esc);
        assert!(app.confirm_quit);
    }

    #[test]
    fn dashboard_links_follow_the_tab_and_environment() {
        let mut app = App::new();
        assert_eq!(app.dashboard_url(), None);
        let mut cloud = cf::Cloud {
            account: "acc".into(),
            ..Default::default()
        };
        cloud.envs[1].d1 = Some(cf::D1 {
            uuid: "db-1".into(),
            ..Default::default()
        });
        app.update(Msg::Cloud(Box::new(cloud)));
        let base = "https://dash.cloudflare.com/acc";
        assert_eq!(
            app.dashboard_url().unwrap(),
            format!("{base}/workers/services/view/zawdam-portfolio/production")
        );
        app.tab = Tab::Logs;
        assert!(
            app.dashboard_url()
                .unwrap()
                .ends_with("/workers-and-pages/observability/")
        );
        app.tab = Tab::D1;
        // Production has no D1 data yet: no link rather than a broken one.
        assert_eq!(app.dashboard_url(), None);
        app.env = 1;
        assert_eq!(
            app.dashboard_url().unwrap(),
            format!("{base}/workers/d1/databases/db-1")
        );
    }

    #[test]
    fn performance_scopes_queries_and_restores_slow_selection() {
        let mut app = App::new();
        app.search = "unrelated".into();
        app.errors_only = true;
        press(&mut app, KeyCode::Char('3'));
        let first = app.performance.pending.take().unwrap();
        assert_eq!((first.to - first.from).num_hours(), 1);
        press(&mut app, KeyCode::Char('t'));
        press(&mut app, KeyCode::Char('1'));
        let range = app.performance.pending.take().unwrap();
        assert_eq!((range.to - range.from).num_minutes(), 15);
        app.update(Msg::Performance(first, Err("old".into())));
        assert!(app.performance.error.is_none());
        let slow = ["one", "two"]
            .into_iter()
            .map(|id| performance::Slow {
                route: "GET /".into(),
                id: id.into(),
                cpu: Some(0.0),
                wall: 20.0,
            })
            .collect();
        app.update(Msg::Performance(
            range,
            Ok(performance::Report {
                slow,
                ..Default::default()
            }),
        ));
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        let query = app.pending.take().unwrap();
        assert!(app.tab == Tab::Logs && query.text.is_empty());
        assert_eq!(query.request_id.as_deref(), Some("two"));
        assert_eq!((query.from, query.to), (range.from, range.to));
        let event = |id: &str| {
            cf::LogEvent::from(&serde_json::json!({"$metadata":{"requestId":id,"level":"info"}}))
        };
        app.update(Msg::History(
            query,
            Ok(cf::LogPage {
                events: vec![event("one"), event("two")],
                limited: false,
            }),
        ));
        assert_eq!(app.visible_logs().len(), 1);
        assert_eq!(app.selected_request_id(), Some("two"));
        press(&mut app, KeyCode::Esc);
        assert!(app.tab == Tab::Performance && app.performance.slow && app.history.is_none());
        assert_eq!(app.performance.requests.selected(), Some(1));
        assert!(app.errors_only && app.search == "unrelated");
        press(&mut app, KeyCode::Char('e'));
        assert!(app.performance.snapshot.is_none());
        let staging = app.performance.pending.take().unwrap();
        assert_eq!(staging.env, 1);
        assert_eq!(staging.range, '1');
        app.update(Msg::Performance(range, Err("old env".into())));
        assert!(app.performance.error.is_none());
        press(&mut app, KeyCode::BackTab);
        assert!(app.tab == Tab::Logs);
        press(&mut app, KeyCode::Tab);
        assert!(app.tab == Tab::Performance);
        press(&mut app, KeyCode::Tab);
        assert!(app.tab == Tab::D1);
        let day = app.d1.pending.take().unwrap();
        assert_eq!((day.env, (day.to - day.from).num_hours()), (1, 24));
        press(&mut app, KeyCode::Char('e'));
        let prod = app.d1.pending.take().unwrap();
        assert_eq!((prod.env, prod.range), (0, '3'));
        app.update(Msg::D1(day, Err("old env".into())));
        assert!(app.d1.error.is_none() && app.d1.loading.is_some());
        app.update(Msg::D1(prod, Ok(Default::default())));
        assert!(app.d1.loading.is_none() && app.d1.snapshot.is_some());
        press(&mut app, KeyCode::Tab);
        assert!(app.tab == Tab::History);
        // Tests have no history file: the tab explains instead of failing.
        assert!(matches!(&app.history_text, Some(Err(why)) if why.contains("unavailable")));
        press(&mut app, KeyCode::Char('w'));
        assert_eq!(app.history_days, 30);
        press(&mut app, KeyCode::Tab);
        assert!(app.tab == Tab::Overview);
        press(&mut app, KeyCode::BackTab);
        assert!(app.tab == Tab::History);
        press(&mut app, KeyCode::BackTab);
        assert!(app.tab == Tab::D1);
        press(&mut app, KeyCode::BackTab);
        assert!(app.tab == Tab::Performance);
    }

    #[test]
    fn usage_view_handles_help_escape_and_tab() {
        let mut app = App::new();
        press(&mut app, KeyCode::Char('u'));
        press(&mut app, KeyCode::Char('?'));
        press(&mut app, KeyCode::Esc);
        assert!(app.show_usage && !app.help);
        press(&mut app, KeyCode::Esc);
        assert!(!app.show_usage && !app.confirm_quit);
        press(&mut app, KeyCode::Char('u'));
        press(&mut app, KeyCode::Tab);
        assert!(!app.show_usage && app.tab == Tab::Logs);
    }

    #[test]
    fn comparison_closes_before_quit_and_keeps_environment() {
        let mut app = App::new();
        app.env = 1;
        press(&mut app, KeyCode::Char('v'));
        press(&mut app, KeyCode::Down);
        assert_eq!(app.comparison.as_ref().unwrap().selected(), Some(1));
        press(&mut app, KeyCode::Esc);
        assert!(app.comparison.is_none() && !app.confirm_quit);
        assert_eq!(app.env, 1);
        press(&mut app, KeyCode::Char('v'));
        press(&mut app, KeyCode::Tab);
        assert!(app.comparison.is_none() && app.tab == Tab::Logs);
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
            handle_key(
                &mut app,
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
                &[],
                &every(),
            );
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

    #[test]
    fn p_steps_the_interval_on_overview_and_toggles_probes_on_logs() {
        let mut app = App::new();
        let every = every();
        handle_key(
            &mut app,
            KeyCode::Char('p'),
            KeyModifiers::NONE,
            &[],
            &every,
        );
        // Production starts at 10m; the next step is 1h.
        assert_eq!(every[0].load(Ordering::Relaxed), 3600);
        assert!(app.hide_probes);
        app.tab = Tab::Logs;
        handle_key(
            &mut app,
            KeyCode::Char('p'),
            KeyModifiers::NONE,
            &[],
            &every,
        );
        assert!(!app.hide_probes);
        assert_eq!(every[0].load(Ordering::Relaxed), 3600);
    }
}
