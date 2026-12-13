//! Drawing. Catppuccin Mocha colours on the terminal's own background.

mod queries;
mod routes;
mod visitors;

use chrono::{DateTime, Utc};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::canvas::{Canvas, Line as CanvasLine, Map, MapResolution};
use ratatui::widgets::{
    Axis, Block, BorderType, Cell, Chart, Clear, Dataset, GraphType, Padding, Paragraph, Row,
    Sparkline, SparklineBar, Table, Wrap,
};

use crate::app::{App, Tab};
use crate::cf::{Cloud, EnvStats};
use crate::config::{
    CHECKS, CPU_P99_SCALE_MS, CPU_SCALE_MS, ENVS, INCLUDED_D1_STORAGE_BYTES, KEYCHAIN_SERVICE,
    LOG_LIMIT, MAP_HOME, PROBE_STEPS,
};
use crate::health::Cache;
use crate::logo::Part;

const TEXT: Color = Color::Rgb(205, 214, 244);
const SUBTEXT: Color = Color::Rgb(166, 173, 200);
const OVERLAY: Color = Color::Rgb(108, 112, 134);
const SURFACE: Color = Color::Rgb(69, 71, 90);
const MAUVE: Color = Color::Rgb(203, 166, 247);
const BLUE: Color = Color::Rgb(137, 180, 250);
const SKY: Color = Color::Rgb(137, 220, 235);
const GREEN: Color = Color::Rgb(166, 227, 161);
const YELLOW: Color = Color::Rgb(249, 226, 175);
const PEACH: Color = Color::Rgb(250, 179, 135);
const RED: Color = Color::Rgb(243, 139, 168);
const LAVENDER: Color = Color::Rgb(180, 190, 254);
const MAROON: Color = Color::Rgb(235, 160, 172);

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(frame: &mut Frame, app: &mut App) {
    // Kitty images sit above text: popups get the text versions underneath them.
    crate::kitty::begin_frame(
        app.palette.is_some() || app.help || app.export.is_some() || app.confirm_quit,
    );
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_header(frame, app, header);
    match app.tab {
        Tab::Overview if app.deployment.is_some() => draw_deployments(frame, app, body),
        Tab::Overview if app.show_usage => draw_forecast(frame, app, body, Utc::now()),
        Tab::Overview if app.comparison.is_some() => draw_comparison(frame, app, body),
        Tab::Overview => draw_overview(frame, app, body),
        Tab::Performance => routes::draw(frame, app, body),
        Tab::D1 => queries::draw(frame, app, body),
        Tab::History => draw_history(frame, app, body),
        Tab::Logs => draw_logs(frame, app, body),
    }
    draw_footer(frame, app, footer);
    if let Some((input, selected)) = &app.palette {
        draw_palette(frame, input, *selected, body);
    }
    if app.help {
        draw_help(frame, app);
    }
    if let Some(export) = &app.export {
        let [popup] = Layout::horizontal([Constraint::Length(58)])
            .flex(Flex::Center)
            .areas(frame.area());
        let [popup] = Layout::vertical([Constraint::Length(8)])
            .flex(Flex::Center)
            .areas(popup);
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(format!("Save {} filtered events?", export.count)),
                Line::from(format!("./{}", export.name)).fg(MAUVE),
                Line::from(""),
                Line::from("Raw IDs and messages become group numbers."),
                Line::from("URLs, headers and bodies are omitted."),
                Line::from("Enter saves · any other key cancels").fg(PEACH),
            ])
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .block(panel("Redacted export", "↓")),
            popup,
        );
    }
    if app.confirm_quit {
        draw_confirm_quit(frame);
    }
}

fn draw_confirm_quit(frame: &mut Frame) {
    let [popup] = Layout::horizontal([Constraint::Length(34)])
        .flex(Flex::Center)
        .areas(frame.area());
    let [popup] = Layout::vertical([Constraint::Length(5)])
        .flex(Flex::Center)
        .areas(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled("Quit zaws-cli?", Style::new().fg(TEXT).bold())),
            Line::from(""),
            Line::from(vec![
                Span::styled("y", Style::new().fg(MAUVE)),
                muted(" / "),
                Span::styled("enter", Style::new().fg(MAUVE)),
                muted(" quit · any key stays"),
            ]),
        ])
        .alignment(Alignment::Center)
        .block(panel("Quit", "×").border_style(Style::new().fg(MAUVE))),
        popup,
    );
}

fn panel(title: &str, icon: &str) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(SURFACE))
        .title(Line::from(vec![
            Span::styled(format!(" {icon} "), Style::new().fg(MAUVE)),
            Span::styled(format!("{title} "), Style::new().fg(MAUVE).bold()),
        ]))
}

fn muted(text: impl Into<String>) -> Span<'static> {
    Span::styled(text.into(), Style::new().fg(OVERLAY))
}

fn level_color(ratio: f64) -> Color {
    match ratio {
        r if r >= 0.85 => RED,
        r if r >= 0.6 => YELLOW,
        _ => GREEN,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mood {
    /// No probe has answered yet.
    Checking,
    /// Score 90–100.
    Good,
    /// Score 70–89.
    Warn,
    /// Score below 70.
    Bad,
}

fn mood(app: &App, score: u8) -> Mood {
    match score {
        _ if !app.checks[0].iter().any(|c| c.last.is_some()) => Mood::Checking,
        _ => [Mood::Good, Mood::Warn, Mood::Bad][crate::app::grade(score) as usize],
    }
}

fn score_color(mood: Mood) -> Color {
    match mood {
        Mood::Checking => OVERLAY,
        Mood::Good => GREEN,
        Mood::Warn => YELLOW,
        Mood::Bad => RED,
    }
}

/// The logo's colours per status: (Z, border).
fn logo_colors(mood: Mood) -> (Color, Color) {
    match mood {
        Mood::Checking => (SUBTEXT, OVERLAY),
        Mood::Good => (MAUVE, BLUE),
        Mood::Warn => (YELLOW, PEACH),
        Mood::Bad => (RED, MAROON),
    }
}

pub fn short(n: f64) -> String {
    match n {
        n if n >= 1e9 => format!("{:.1}B", n / 1e9),
        n if n >= 1e6 => format!("{:.1}M", n / 1e6),
        n if n >= 1e4 => format!("{:.0}k", n / 1e3),
        n if n >= 1e3 => format!("{:.1}k", n / 1e3),
        n => format!("{n:.0}"),
    }
}

fn bytes(n: f64) -> String {
    match n {
        // Up to two decimals, none when whole: "5 GB", "1.25 GB".
        n if n >= 1e9 => format!("{} GB", (n / 1e7).round() / 100.0),
        n if n >= 1e6 => format!("{:.1} MB", n / 1e6),
        n => format!("{:.0} kB", n / 1e3),
    }
}

pub fn ago(when: DateTime<Utc>) -> String {
    let secs = (Utc::now() - when).num_seconds().max(0);
    match secs {
        0..60 => format!("{secs}s ago"),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86400),
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let [top, rule] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    let (score, _) = app.health();
    let mood = mood(app, score);
    let measured = mood != Mood::Checking;
    let status = match mood {
        Mood::Checking => "Checking…",
        Mood::Good => "All clear",
        Mood::Warn => "Degraded",
        Mood::Bad => "Trouble",
    };
    const TABS: [(Tab, &str, &str); 5] = [
        (Tab::Overview, "Overview", "Overview"),
        (Tab::Logs, "Logs", "Logs"),
        (Tab::Performance, "Performance", "Perf"),
        (Tab::D1, "D1", "D1"),
        (Tab::History, "History", "Hist"),
    ];
    // 0 full names, 1 short names, 2 only the open tab named, 3 numbers only.
    // Every number always shows; `open` is the tab drawn as selected.
    let tabs = |brand: bool, names: usize, open: Tab| {
        let mut spans = Vec::new();
        if brand {
            spans.push(Span::styled(" ☁ zaws ", Style::new().fg(LAVENDER).bold()));
            spans.push(muted("zawdam.dev   "));
        }
        for (i, (t, full, short)) in TABS.into_iter().enumerate() {
            let on = open == t;
            let style = if on {
                Style::new().fg(MAUVE).bold().underlined()
            } else {
                Style::new().fg(SUBTEXT)
            };
            let label = match names {
                0 => full,
                1 => short,
                2 if on => full,
                _ => "",
            };
            if label.is_empty() {
                spans.push(Span::styled(
                    format!("{}", i + 1),
                    if on { style } else { Style::new().fg(OVERLAY) },
                ));
            } else {
                spans.push(muted(format!("{} ", i + 1)));
                spans.push(Span::styled(label, style));
            }
            spans.push(Span::raw(if names == 0 { "   " } else { "  " }));
        }
        Line::from(spans)
    };

    let busy = if app.busy > 0 {
        SPINNER[(app.tick as usize) % SPINNER.len()]
    } else {
        " "
    };
    let env_color = if app.env == 0 { PEACH } else { SKY };
    let right = Line::from(vec![
        Span::styled(
            if app.demo { " DEMO " } else { "" },
            Style::new().fg(Color::Black).bg(YELLOW).bold(),
        ),
        Span::raw(if app.demo { " " } else { "" }),
        Span::styled(
            format!(" {} ", app.env_name()),
            Style::new().fg(Color::Black).bg(env_color).bold(),
        ),
        Span::raw("  Health "),
        Span::styled("● ", Style::new().fg(score_color(mood))),
        Span::styled(
            if measured {
                score.to_string()
            } else {
                "··".into()
            },
            Style::new().fg(TEXT).bold(),
        ),
        Span::raw(" "),
        muted(status),
        Span::styled(format!("  {busy} "), Style::new().fg(MAUVE)),
    ]);
    // Shorter forms for less space: without the "Health" label, then without the grade word.
    let mut compact = right.clone();
    compact.spans[3] = Span::raw("  ");
    let mut minimal = compact.clone();
    minimal.spans[6] = Span::raw("");
    minimal.spans[7] = Span::raw("");
    // The richest tabs and status that fit side by side, so nothing is cut or overlaps.
    // Measured with the longest tab name open, so the header does not change between tabs.
    let fits = |brand, names, right: &Line| {
        tabs(brand, names, Tab::Performance).width() + right.width() < top.width as usize
    };
    let (brand, names, right) = [
        (true, 0, &right),
        (false, 0, &right),
        (false, 0, &compact),
        (false, 1, &right),
        (false, 1, &compact),
        (false, 2, &compact),
        (false, 2, &minimal),
    ]
    .into_iter()
    .find(|(b, n, r)| fits(*b, *n, r))
    .unwrap_or((false, 3, &minimal));
    let tabs = tabs(brand, names, app.tab);
    let [tabs_area, right_area] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(right.width() as u16),
    ])
    .areas(top);
    frame.render_widget(tabs, tabs_area);
    frame.render_widget(right.clone(), right_area);
    frame.render_widget(Line::from(muted("─".repeat(rule.width as usize))), rule);
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    if app.time_picker {
        frame.render_widget(
            Line::from(" Cloudflare  1 15m  2 1h  3 24h  d deploy  Esc back").fg(MAUVE),
            area,
        );
        return;
    }
    if let Some(input) = &app.search_input {
        frame.render_widget(
            Line::from(format!(" /{input}▏  Enter search · Esc cancel")),
            area,
        );
        return;
    }
    if let Some((input, _)) = &app.palette {
        frame.render_widget(
            Line::from(format!(" :{input}▏  ↑↓ select · Enter run · Esc cancel")),
            area,
        );
        return;
    }
    let probe = format!("probe {}", PROBE_STEPS[app.probe_step[app.env]].1);
    let keys: &[(&str, &str)] = match app.tab {
        Tab::Overview if app.deployment.is_some() => &[
            ("esc", "back"),
            ("j/k", "version"),
            ("enter", "logs"),
            ("r", "retry"),
            ("e", "env"),
        ],
        Tab::Overview if app.show_usage => &[("esc", "back"), ("r", "refresh"), ("?", "help")],
        Tab::Overview if app.comparison.is_some() => {
            &[("esc", "back"), ("j/k", "page"), ("r", "refresh")]
        }
        Tab::Overview if app.zoom.is_some() => &[
            ("z", "next panel"),
            ("esc", "all panels"),
            ("enter", "errors"),
            ("e", "env"),
            ("r", "refresh"),
        ],
        Tab::Overview => &[
            ("D", "deploys"),
            ("v", "compare"),
            ("u", "usage"),
            ("z", "zoom"),
            ("e", "env"),
            ("r", "refresh"),
            ("p", &probe),
            ("enter", "errors"),
            ("tab", "logs"),
            ("?", "help"),
            ("q", "quit"),
        ],
        Tab::Performance if app.performance.slow => &[
            ("enter", "inspect"),
            ("w", "routes"),
            ("t", "range"),
            ("r", "refresh"),
        ],
        Tab::Performance => &[
            ("s", "sort"),
            ("S", "reverse"),
            ("w", "slow"),
            ("t", "range"),
            ("r", "refresh"),
        ],
        Tab::D1 => &[
            ("s", "sort"),
            ("S", "reverse"),
            ("t", "range"),
            ("r", "refresh"),
        ],
        Tab::History => &[
            ("w", "7/30 days"),
            ("j/k", "scroll"),
            ("r", "reload"),
            ("e", "env"),
        ],
        Tab::Logs if app.full_event.is_some() => {
            &[("j/k", "scroll"), ("y", "copy"), ("esc", "back")]
        }
        Tab::Logs if app.request.is_some() => {
            &[("esc", "back"), ("c", "copy ID"), ("enter", "JSON")]
        }
        Tab::Logs if app.history.is_some() => &[("esc", "back"), ("r", "retry"), ("i", "request")],
        Tab::Logs if app.group.is_some() => &[("esc", "back"), ("i", "request"), ("/", "search")],
        Tab::Logs => &[
            ("/", "search"),
            ("t", "range"),
            ("x", "export"),
            ("l", "follow"),
            ("space", "pause"),
            ("i", "request"),
            ("c", "ID"),
            ("y", "copy"),
            ("f", "errors only"),
            ("p", "probes"),
        ],
    };
    let hints = |room: usize, gap: &'static str| {
        let mut spans = vec![Span::raw(" ")];
        let mut used = 1;
        for (i, (key, what)) in keys.iter().enumerate() {
            let sep = if i > 0 { gap } else { "" };
            let width = sep.chars().count() + key.chars().count() + 1 + what.chars().count();
            // Whole hints only: a cut-off hint reads as part of the status next to it.
            if used + width > room {
                break;
            }
            used += width;
            spans.push(muted(sep));
            spans.push(Span::styled(*key, Style::new().fg(MAUVE)));
            spans.push(muted(format!(" {what}")));
        }
        Line::from(spans)
    };
    // A notice such as "Copied" shows for about two seconds in place of the refresh time.
    let right = match &app.notice {
        Some((text, at)) if app.tick.wrapping_sub(*at) < 20 => {
            Span::styled(format!("{text} "), Style::new().fg(GREEN))
        }
        // Each worker runs on its own clock: probes every 10 min / 5 h, Cloudflare stats every 60 s.
        _ => muted(
            [
                app.checked_at[app.env].map(|t| format!("pages {}", ago(t))),
                app.cloud_at.map(|t| format!("stats {}", ago(t))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
                + " ",
        ),
    };
    let [keys_area, right_area] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(right.width() as u16),
    ])
    .areas(area);
    // Two columns stay free between the last hint and the status.
    let room = (keys_area.width as usize).saturating_sub(2);
    // Each hint adds a key, its words and separator spans: count hints, not spans.
    let wide = hints(room, "  │  ");
    let line = if (wide.spans.len() - 1) / 3 == keys.len() {
        wide
    } else {
        // Trimmed: "? help" leads to everything that was left out, so it always ends the line.
        let help = keys.iter().any(|(k, _)| *k == "?");
        let mut line = hints(room.saturating_sub(if help { 8 } else { 0 }), "  ");
        if help && !line.spans.iter().any(|s| s.content == "?") {
            line.spans.extend([
                muted("  "),
                Span::styled("?", Style::new().fg(MAUVE)),
                muted(" help"),
            ]);
        }
        line
    };
    frame.render_widget(line, keys_area);
    frame.render_widget(Line::from(right), right_area);
}

/// Overview panels `z` steps through, one at a time across the whole tab.
pub const ZOOM: [&str; 5] = ["Pages", "Traffic", "Errors", "Worker", "Paid plan"];

fn draw_overview(frame: &mut Frame, app: &App, area: Rect) {
    const TRAFFIC: u16 = 11;
    const PANEL: u16 = 8; // Worker and Paid plan: six rows and a border
    const STATUS: u16 = 5; // the three text lines without the logo
    const ERRORS: u16 = 3;
    let locked = app.checks[app.env]
        .iter()
        .any(|c| c.last.as_ref().is_some_and(|p| p.locked));
    // One row per check, plus the two-line Access note under a blank row when locked.
    let pages_height = CHECKS.len() as u16 + 2 + if locked { 3 } else { 0 };
    // Short terminals drop whole panels, in this order: the logo (Status keeps its text),
    // Traffic, Errors, Paid plan. Pages always comes first: a hidden failing page is the worst loss.
    let need = |errors: bool, paid: bool| {
        let left = STATUS + if paid { PANEL } else { 0 };
        let right = pages_height + PANEL + if errors { ERRORS } else { 0 };
        left.max(right)
    };
    let stats = app
        .cloud
        .as_ref()
        .filter(|c| c.traffic_ok)
        .map(|c| &c.envs[app.env]);
    if let Some(zoom) = app.zoom {
        match ZOOM[zoom] {
            "Pages" => draw_pages(frame, app, area),
            "Traffic" => draw_traffic(frame, app, stats, area),
            "Errors" => draw_recent(frame, app, area),
            "Worker" => draw_worker(frame, app, stats, area),
            _ => draw_quotas(frame, app, app.cloud.as_ref(), area),
        }
        return;
    }
    let h = area.height;
    let (show_traffic, show_errors, show_paid) = match () {
        _ if h >= TRAFFIC + need(true, true) => (true, true, true),
        _ if h >= need(true, true) => (false, true, true),
        _ if h >= need(false, true) => (false, false, true),
        _ => (false, false, false),
    };
    let [top, traffic] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(if show_traffic { TRAFFIC } else { 0 }),
    ])
    .areas(area);
    let [left, right] = Layout::horizontal([Constraint::Fill(1); 2])
        .spacing(1)
        .areas(top);
    let [status, quotas] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(if show_paid { PANEL } else { 0 }),
    ])
    .areas(left);
    let pages = Rect {
        height: pages_height.min(right.height),
        ..right
    };
    let below = right.height - pages.height;
    let worker = Rect {
        y: pages.bottom(),
        height: if below >= PANEL { PANEL } else { 0 },
        ..right
    };
    let recent = Rect {
        y: worker.bottom(),
        height: if show_errors {
            below - worker.height
        } else {
            0
        },
        ..right
    };
    if status.height >= STATUS {
        draw_status(frame, app, status);
    }
    draw_pages(frame, app, pages);
    if show_traffic {
        draw_traffic(frame, app, stats, traffic);
    }
    if worker.height > 0 {
        draw_worker(frame, app, stats, worker);
    }
    if show_paid {
        draw_quotas(frame, app, app.cloud.as_ref(), quotas);
    }
    if recent.height >= ERRORS {
        draw_recent(frame, app, recent);
    }
}

/// Matching commands above the footer, each with the keys it sends.
fn draw_palette(frame: &mut Frame, input: &str, selected: usize, body: Rect) {
    use crate::palette::{COMMANDS, find};
    let hits = find(input);
    let shown = hits.len().clamp(1, 10) as u16;
    let area = Rect {
        y: body.bottom().saturating_sub(shown + 2),
        height: (shown + 2).min(body.height),
        width: body.width.min(44),
        ..body
    };
    let lines: Vec<Line> = if hits.is_empty() {
        vec![Line::from("No matching command").fg(OVERLAY)]
    } else {
        hits.iter()
            .enumerate()
            .skip(selected.saturating_sub(9))
            .take(10)
            .map(|(n, &i)| {
                let (name, keys) = COMMANDS[i];
                let line = Line::from(vec![
                    Span::raw(format!("{name:<32}")),
                    Span::styled(
                        keys.chars().map(String::from).collect::<Vec<_>>().join(" "),
                        Style::new().fg(MAUVE),
                    ),
                ]);
                if n == selected {
                    line.bg(SURFACE)
                } else {
                    line
                }
            })
            .collect()
    };
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines).block(panel("Commands", ":")), area);
}

fn draw_history(frame: &mut Frame, app: &mut App, area: Rect) {
    let note = format!("{} · {} days · UTC", app.env_name(), app.history_days);
    let inner = section(frame, area, "◷", "History", &note);
    let mut lines: Vec<Line> = Vec::new();
    if let Some(why) = &app.archive_error {
        lines.push(Line::from(why.clone()).fg(YELLOW));
    }
    match &app.history_text {
        None => lines.push(Line::from("Loading history…").fg(OVERLAY)),
        Some(Err(why)) => lines.push(Line::from(why.clone()).fg(PEACH)),
        // The report's Markdown, lightly styled: the environment is in the title already.
        Some(Ok(text)) => {
            // Table cells padded to their column's widest cell, so the columns line up.
            let cells = |l: &str| -> Vec<String> {
                l.trim_matches(|c| c == '|' || c == ' ')
                    .split(" | ")
                    .map(str::to_owned)
                    .collect()
            };
            let mut widths: Vec<usize> = Vec::new();
            for row in text
                .lines()
                .filter(|l| l.starts_with("| ") && !l.starts_with("| ---"))
            {
                let row = cells(row);
                widths.resize(widths.len().max(row.len()), 0);
                for (w, cell) in widths.iter_mut().zip(&row) {
                    *w = (*w).max(cell.chars().count());
                }
            }
            lines.extend(
                text.lines()
                    .skip(2)
                    .filter(|l| !l.starts_with("| ---"))
                    .map(|l| match l.strip_prefix("### ") {
                        Some(h) => Line::from(h.to_owned()).fg(MAUVE).bold(),
                        None if l.starts_with('|') => Line::from(
                            cells(l)
                                .iter()
                                .zip(&widths)
                                .map(|(c, w)| format!("{c:<w$}"))
                                .collect::<Vec<_>>()
                                .join("   ")
                                .trim_end()
                                .to_owned(),
                        )
                        .fg(SUBTEXT),
                        None => Line::from(l.to_owned()),
                    }),
            );
        }
    }
    let text = Paragraph::new(lines).wrap(Wrap { trim: false });
    let max = (text.line_count(inner.width) as u16).saturating_sub(inner.height);
    app.history_scroll = app.history_scroll.min(max);
    frame.render_widget(text.scroll((app.history_scroll, 0)), inner);
}

/// A section: a rounded box titled with an icon, a name and an optional note. Returns the inside.
fn section(frame: &mut Frame, area: Rect, icon: &str, title: &str, note: &str) -> Rect {
    let mut heading = vec![
        Span::styled(format!(" {icon} "), Style::new().fg(MAUVE)),
        Span::styled(title.to_owned(), Style::new().fg(MAUVE).bold()),
        Span::raw(" "),
    ];
    if !note.is_empty() {
        // Two corners, the icon, the title and a closing space must still fit.
        let room = (area.width as usize).saturating_sub(Line::from(heading.clone()).width() + 3);
        heading.push(muted(format!("{} ", fit(note, room))));
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(SURFACE))
        .padding(Padding::horizontal(1))
        .title(Line::from(heading));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

/// The site's 3D logo, turning, in the status's colours. Brightness follows the shading.
fn render_logo(frame: &mut Frame, app: &App, area: Rect, (z, border): (Color, Color)) {
    let Some(logo) = &app.logo else { return };
    let dim = |color: Color, level: f32| match color {
        Color::Rgb(r, g, b) => {
            let k = 0.35 + 0.65 * level;
            Color::Rgb(
                (r as f32 * k) as u8,
                (g as f32 * k) as u8,
                (b as f32 * k) as u8,
            )
        }
        other => other,
    };
    let lines: Vec<Line> = logo
        .render(app.tick, area.width as usize, area.height as usize)
        .into_iter()
        .map(|row| {
            Line::from(
                row.into_iter()
                    .map(|cell| match cell {
                        Some((glyph, level, part)) => {
                            let base = if part == Part::Z { z } else { border };
                            Span::styled(glyph.to_string(), Style::new().fg(dim(base, level)))
                        }
                        None => Span::raw(" "),
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

/// `cells` cells, ▮ for each share used and ▯ for the rest: the bar used everywhere. Any use shows one cell.
fn mini_bar(ratio: f64, cells: usize, color: Color) -> Vec<Span<'static>> {
    let filled = ((ratio.clamp(0.0, 1.0) * cells as f64).ceil() as usize).min(cells);
    vec![
        Span::styled("▮".repeat(filled), Style::new().fg(color)),
        Span::styled("▯".repeat(cells - filled), Style::new().fg(SURFACE)),
    ]
}

/// Label, bar and value on one line. The bar takes the room between them, so values line up
/// on the right.
fn meter(frame: &mut Frame, area: Rect, label: &str, ratio: f64, value: String) {
    // The bar gives way first, then the value's spare padding; the label keeps its 10 columns.
    let value_width = 14.min(area.width.saturating_sub(12));
    let [l, b, v] = Layout::horizontal([
        Constraint::Length(10),
        Constraint::Fill(1),
        Constraint::Length(value_width),
    ])
    .spacing(1)
    .areas(area);
    frame.render_widget(
        Line::from(Span::styled(label.to_owned(), Style::new().fg(SUBTEXT))),
        l,
    );
    frame.render_widget(
        Line::from(mini_bar(ratio, b.width as usize, level_color(ratio))),
        b,
    );
    frame.render_widget(
        Line::from(Span::styled(value, Style::new().fg(TEXT))).right_aligned(),
        v,
    );
}

/// Label and free text on one line, aligned with the meters.
/// The text, or as much as fits followed by an ellipsis.
fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
    if width > 0 {
        cut.push('…');
    }
    cut
}

fn fact(frame: &mut Frame, area: Rect, label: &str, value: Vec<Span<'static>>) {
    let [l, v] = Layout::horizontal([Constraint::Length(10), Constraint::Fill(1)])
        .spacing(1)
        .areas(area);
    frame.render_widget(
        Line::from(Span::styled(label.to_owned(), Style::new().fg(SUBTEXT))),
        l,
    );
    frame.render_widget(Line::from(fit_spans(value, v.width as usize)), v);
}

/// Spans cut to `width` columns, ending in an ellipsis when anything was left out.
fn fit_spans(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    if Line::from(spans.clone()).width() <= width {
        return spans;
    }
    let mut left = width.saturating_sub(1);
    let mut out = Vec::new();
    for span in spans {
        let n = span.width();
        if n <= left {
            left -= n;
            out.push(span);
            continue;
        }
        let cut: String = span.content.chars().take(left).collect();
        out.push(Span::styled(cut, span.style));
        break;
    }
    out.push(muted("…"));
    out
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let inner = section(frame, area, "◉", "Status", "");
    let (score, reasons) = app.health();
    let m = mood(app, score);
    let [art, line1, line2] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
    .areas(inner);
    render_logo(frame, app, art, logo_colors(m));

    let (passed, total) = app.checks[app.env]
        .iter()
        .fold((0, 0), |(p, t), c| (p + c.passed, t + c.total));
    let rate = if total > 0 {
        format!("{:.1}%", passed as f64 / total as f64 * 100.0)
    } else {
        "–".into()
    };
    frame.render_widget(
        Line::from(vec![
            muted("probes passed "),
            Span::styled(rate, Style::new().fg(TEXT)),
            muted(if line1.width >= 34 {
                " this session"
            } else {
                ""
            }),
        ]),
        line1,
    );
    let why = reasons
        .first()
        .cloned()
        .unwrap_or_else(|| "nothing needs attention".into());
    let more = if reasons.len() > 1 {
        format!(" (+{}, see ?)", reasons.len() - 1)
    } else {
        String::new()
    };
    frame.render_widget(
        Paragraph::new(format!("{why}{more}"))
            .wrap(Wrap { trim: true })
            .fg(score_color(m)),
        line2,
    );
}

fn draw_deployments(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(view) = &app.deployment else { return };
    let stale = !app
        .cloud
        .as_ref()
        .is_some_and(|c| c.envs[app.env].deployments_ok);
    let note = if stale {
        "stale · UTC"
    } else {
        "UTC · Enter for logs"
    };
    let inner = section(frame, area, "◆", "Deployments", note);
    let index = app.deployment_index().unwrap_or(0);
    let count = app.deployments().len().min(5);
    let visible = count.min(usize::from(inner.height.saturating_sub(9).max(1)));
    let skip = (index + 1).saturating_sub(visible);
    let mut lines = Vec::new();
    for (i, d) in app
        .deployments()
        .iter()
        .enumerate()
        .skip(skip)
        .take(visible)
    {
        let marker = if index == i { "›" } else { " " };
        let version = d.version.chars().take(8).collect::<String>();
        let split = if d.split { "split · " } else { "" };
        let row = Line::from(format!(
            "{marker} {}/{count}  {}  {version}  {split}{}",
            i + 1,
            d.when.format("%m-%d %H:%M"),
            d.source
        ));
        lines.push(if index == i {
            row.bg(SURFACE).fg(TEXT)
        } else {
            row.fg(SUBTEXT)
        });
    }
    if inner.height >= 18 {
        lines.push(Line::raw(""));
    }
    match view.windows {
        Err(why) => lines.push(Line::from(format!("Insufficient data · {why}")).fg(YELLOW)),
        Ok(w) => {
            let time = |t: DateTime<Utc>| t.format("%H:%M").to_string();
            lines.push(
                Line::from(format!(
                    "{} min · {}–{} vs {}–{}",
                    (w.before.1 - w.before.0).num_minutes(),
                    time(w.before.0),
                    time(w.before.1),
                    time(w.after.0),
                    time(w.after.1)
                ))
                .fg(MAUVE),
            );
            match &view.report {
                None => lines.push(Line::from("Loading comparison…").fg(OVERLAY)),
                Some(Err(err)) => lines.push(Line::from(format!("Unavailable · {err}")).fg(PEACH)),
                Some(Ok(report)) => {
                    append_deployment_metrics(
                        &mut lines,
                        report,
                        inner.width,
                        app.deploy_min,
                        stale,
                    );
                }
            }
        }
    }
    let panel = Paragraph::new(lines).wrap(Wrap { trim: false });
    let max = panel
        .line_count(inner.width)
        .saturating_sub(inner.height as usize);
    let offset = view.scroll.min(max as u16);
    frame.render_widget(panel.scroll((offset, 0)), inner);
    if let Some(view) = app.deployment.as_mut() {
        view.scroll = offset;
    }
}

fn append_deployment_metrics(
    lines: &mut Vec<Line<'static>>,
    report: &crate::deployment::Report,
    available: u16,
    minimum: u64,
    stale: bool,
) {
    let width = usize::from(available.saturating_sub(14) / 2).min(20);
    let row = |label: &str, a: String, b: String| {
        Line::from(format!("{label:<14}{a:>width$}{b:>width$}"))
    };
    let a = &report.before;
    let b = &report.after;
    let num = |n: Option<f64>| n.map(short).unwrap_or_else(|| "–".into());
    let rate = |n: Option<f64>| {
        n.map(|v| format!("{:.2}%", 100.0 * v))
            .unwrap_or_else(|| "–".into())
    };
    let ms = |n: Option<f64>| n.map(|v| format!("{v:.2}")).unwrap_or_else(|| "–".into());
    lines.push(row("Estimates", "Before".into(), "After".into()).fg(SKY));
    lines.push(row("Requests", num(a.requests), num(b.requests)));
    lines.push(row(
        "Error rate",
        rate(a.error_rate()),
        rate(b.error_rate()),
    ));
    lines.push(row("CPU p50 ms", ms(a.p50_ms), ms(b.p50_ms)));
    lines.push(row("CPU p99 ms", ms(a.p99_ms), ms(b.p99_ms)));
    let hits = |s: &crate::deployment::Sample| {
        if s.recorded > 0 {
            format!(
                "{:.0}% ({})",
                100.0 * s.hits as f64 / s.recorded as f64,
                s.recorded
            )
        } else {
            "–".into()
        }
    };
    if let Ok([first, last]) = &report.samples {
        lines.push(row("Cache (logs)", hits(first), hits(last)));
    }
    let enough = !stale && report.enough(minimum);
    if !enough {
        let reason = if stale {
            "stale deployments".into()
        } else {
            format!("need {} requests each", minimum)
        };
        lines.push(Line::from(format!("Insufficient data · {reason}")).fg(YELLOW));
    } else {
        let warnings = report.warnings(minimum);
        if !warnings.is_empty() {
            lines.push(
                Line::from(format!("Possible regression · {}", warnings.join(", "))).fg(PEACH),
            );
        } else if a.error_rate().is_none()
            || b.error_rate().is_none()
            || a.p99_ms.is_none()
            || b.p99_ms.is_none()
        {
            lines.push(Line::from("Insufficient data for some metrics").fg(YELLOW));
        } else {
            lines.push(Line::from("No warning thresholds crossed").fg(SUBTEXT));
        }
    }
    match &report.samples {
        Err(err) => lines.push(Line::from(format!("Logs unavailable · {err}")).fg(OVERLAY)),
        Ok([first, last]) if first.events == 0 || last.events == 0 => {
            lines.push(Line::from("Insufficient logs for exceptions").fg(OVERLAY))
        }
        Ok([first, last]) if enough => {
            let new = last
                .exceptions
                .difference(&first.exceptions)
                .collect::<Vec<_>>();
            if let Some(message) = new.first() {
                lines.push(
                    Line::from(format!("New exceptions ({}) · {message}", new.len())).fg(PEACH),
                );
                for message in new.iter().skip(1) {
                    lines.push(Line::from(format!("  {message}")).fg(PEACH));
                }
            } else {
                lines.push(Line::from("No new exceptions observed in logs").fg(OVERLAY));
            }
        }
        _ => {}
    }
}

fn draw_comparison(frame: &mut Frame, app: &mut App, area: Rect) {
    let inner = section(frame, area, "◎", "Pages", "HTTP · headers / total (ms)");
    let [list, detail] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(inner.height.saturating_sub(3).min(4)),
    ])
    .areas(inner);
    let heading = |i: usize| {
        let age = app.checked_at[i].map(ago).unwrap_or_default();
        let host = if inner.width >= 84 {
            ENVS[i].url.trim_start_matches("https://")
        } else {
            ENVS[i].name
        };
        Cell::from(format!("{host} {age}")).fg(if i == 0 { PEACH } else { SKY })
    };
    let rows = CHECKS.iter().enumerate().map(|(index, &(label, _, _))| {
        let cell = |env: usize| {
            let Some(probe) = &app.checks[env][index].last else {
                return Cell::from("pending").fg(OVERLAY);
            };
            if probe.locked {
                return Cell::from("login").fg(OVERLAY);
            }
            let Ok((status, total)) = probe.result else {
                return Cell::from("down").fg(RED);
            };
            let headers = probe
                .headers_ms
                .map_or_else(|| "–".into(), |ms| ms.to_string());
            let mut note = String::new();
            if let Some(issue) = &probe.issue {
                note = format!(" · {issue}");
            } else if status != probe.expected {
                note = format!(" · expected {}", probe.expected);
            } else if probe.missed_again {
                note = " · not cached".into();
            } else if let Some(count) = probe.content.urls {
                note = format!(" · {count} URLs");
            } else if let Some(cache) = probe.cache {
                note = format!(" · {}", cache.label());
            }
            let color = if !probe.ok() || probe.missed_again {
                RED
            } else if total > crate::config::thresholds().slow_ms {
                YELLOW
            } else {
                GREEN
            };
            Cell::from(format!("{status} {headers}/{total}{note}")).fg(color)
        };
        Row::new([Cell::from(label), cell(0), cell(1)])
    });
    let table = Table::new(
        rows,
        [
            Constraint::Length(12),
            Constraint::Fill(1),
            Constraint::Fill(1),
        ],
    )
    .header(Row::new([Cell::from("Page"), heading(0), heading(1)]).bold())
    .highlight_symbol("› ")
    .row_highlight_style(Style::new().bg(SURFACE));
    let state = app.comparison.as_mut().unwrap();
    frame.render_stateful_widget(table, list, state);
    let index = state.selected().unwrap_or(0).min(CHECKS.len() - 1);
    let mut lines = Vec::new();
    for (i, env) in ENVS.iter().enumerate() {
        let Some(probe) = &app.checks[i][index].last else {
            continue;
        };
        let (text, color) = match &probe.result {
            _ if probe.locked => ("Cloudflare Access login · skipped".into(), OVERLAY),
            Err(_) => ("no response".into(), RED),
            Ok((status, _)) if !probe.ok() => {
                let why = probe
                    .issue
                    .clone()
                    .unwrap_or_else(|| format!("expected {}", probe.expected));
                (format!("HTTP {status} · {why}"), RED)
            }
            _ if probe.missed_again => ("two cache misses".into(), RED),
            _ => ("passed".into(), GREEN),
        };
        lines.push(Line::from(format!("{} {} · {text}", env.name, CHECKS[index].0)).fg(color));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), detail);
}

fn draw_pages(frame: &mut Frame, app: &App, area: Rect) {
    let host = ENVS[app.env].url.trim_start_matches("https://");
    let inner = section(frame, area, "◎", "Pages", host);
    let checks = &app.checks[app.env];
    let locked = checks
        .iter()
        .any(|c| c.last.as_ref().is_some_and(|p| p.locked));
    // Too short for every check: the last row counts the hidden ones, red if one is failing.
    let fit = inner.height as usize;
    let shown = if fit >= CHECKS.len() {
        CHECKS.len()
    } else {
        fit.saturating_sub(1)
    };
    let row_at = |i: usize| Rect {
        y: inner.y + i as u16,
        height: 1,
        ..inner
    };
    if shown < CHECKS.len() && fit > 0 {
        let hidden = &checks[shown..];
        let failing = hidden
            .iter()
            .any(|c| c.last.as_ref().is_some_and(|p| !p.locked && !p.ok()));
        frame.render_widget(
            Line::from(Span::styled(
                format!("+{} more", hidden.len()),
                Style::new().fg(if failing { RED } else { OVERLAY }),
            )),
            row_at(shown),
        );
    }
    for (i, (check, &(label, _, _))) in checks.iter().zip(CHECKS).take(shown).enumerate() {
        let row = row_at(i);
        // Names want 14 columns ("● Missing page"). A narrow row drops the cache tag first,
        // then shortens names; status and time always keep their full width.
        let tag_width = if row.width >= 14 + 5 + 8 + 5 + 4 {
            5
        } else {
            0
        };
        let name_width = row.width.saturating_sub(5 + 8 + tag_width + 4).min(14);
        let [name, code, time, tag, spark] = Layout::horizontal([
            Constraint::Length(name_width),
            Constraint::Length(5),
            Constraint::Length(8),
            Constraint::Length(tag_width),
            Constraint::Fill(1),
        ])
        .spacing(1)
        .areas(row);
        let (dot, color, code_text, ms) = match &check.last {
            None => ("○", OVERLAY, "···".to_owned(), None),
            Some(probe) if probe.locked => ("◌", OVERLAY, "login".into(), None),
            Some(probe) => match &probe.result {
                Ok((status, ms)) if probe.ok() => (
                    "●",
                    if *ms > crate::config::thresholds().slow_ms {
                        YELLOW
                    } else {
                        GREEN
                    },
                    status.to_string(),
                    Some(*ms),
                ),
                Ok((status, ms)) => ("●", RED, status.to_string(), Some(*ms)),
                Err(_) => ("●", RED, "down".into(), None),
            },
        };
        frame.render_widget(
            Line::from(vec![
                Span::styled(format!("{dot} "), Style::new().fg(color)),
                Span::styled(
                    self::fit(label, (name_width as usize).saturating_sub(2)),
                    Style::new().fg(TEXT),
                ),
            ]),
            name,
        );
        frame.render_widget(
            Line::from(Span::styled(code_text, Style::new().fg(color))).right_aligned(),
            code,
        );
        if let Some(reason) = check.last.as_ref().and_then(|p| p.issue.as_deref()) {
            frame.render_widget(
                Line::from(reason).fg(RED),
                Rect {
                    x: time.x,
                    width: row.right().saturating_sub(time.x),
                    ..row
                },
            );
            continue;
        }
        frame.render_widget(
            Line::from(muted(
                ms.map(|ms| format!("{ms} ms"))
                    .unwrap_or_else(|| "–".into()),
            ))
            .right_aligned(),
            time,
        );
        if let Some(probe) = check.last.as_ref().filter(|p| !p.locked)
            && let Some(cache) = probe.cache
        {
            let color = match cache {
                _ if probe.missed_again => RED,
                Cache::Hit => OVERLAY,
                Cache::Miss => YELLOW,
                Cache::Stale => PEACH,
            };
            frame.render_widget(
                Line::from(Span::styled(cache.label(), Style::new().fg(color))),
                tag,
            );
        }
        if let Some(count) = check.last.as_ref().and_then(|p| p.content.urls) {
            frame.render_widget(
                Line::from(muted(format!("{count} URLs"))),
                Rect {
                    x: tag.x,
                    width: row.right().saturating_sub(tag.x),
                    ..row
                },
            );
        } else if !locked {
            let history: Vec<(u64, bool)> = check
                .history
                .iter()
                .rev()
                .take(spark.width as usize)
                .rev()
                .copied()
                .collect();
            let max = history
                .iter()
                .map(|&(ms, _)| ms)
                .max()
                .unwrap_or(1)
                .max(crate::config::thresholds().slow_ms / 3);
            // A cache miss is drawn in yellow, so its slow render stands out from the hits.
            let bars = history.iter().map(|&(ms, miss)| {
                SparklineBar::from(ms).style(miss.then(|| Style::new().fg(YELLOW)))
            });
            frame.render_widget(
                Sparkline::default()
                    .data(bars)
                    .max(max)
                    .style(Style::new().fg(if color == RED { RED } else { BLUE })),
                spark,
            );
        }
    }
    if locked && fit >= CHECKS.len() + 3 {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(muted(
                    "Behind Cloudflare Access: the site answers with its login page.",
                )),
                Line::from(muted(
                    "Add an Access service token to probe the pages themselves (see ?).",
                )),
            ])
            .wrap(Wrap { trim: true }),
            Rect {
                y: inner.y + CHECKS.len() as u16 + 1,
                height: 2,
                ..inner
            },
        );
    }
}

/// In place of a panel whose numbers never arrived: why, or that they are on their way.
fn no_data(frame: &mut Frame, app: &App, area: Rect) {
    let text = match (&app.no_cloud, &app.cloud) {
        (Some(why), _) => muted(why.clone()),
        (None, Some(cloud)) => Span::styled(
            format!(
                "⚠ {}",
                cloud
                    .problems
                    .first()
                    .map_or("Cloudflare stats unavailable", |p| p)
            ),
            Style::new().fg(PEACH),
        ),
        (None, None) => muted("Loading from Cloudflare…"),
    };
    frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }), area);
}

fn draw_traffic(frame: &mut Frame, app: &App, stats: Option<&EnvStats>, area: Rect) {
    let inner = section(
        frame,
        area,
        "↯",
        "Traffic",
        "requests per hour · 24 h · ◆ deploy",
    );
    let Some(stats) = stats else {
        return no_data(frame, app, inner);
    };
    let [chart_area, axis, summary, cache] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    let [bars_area, scale] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(6)])
        .spacing(1)
        .areas(chart_area);
    let top = stats.hourly.iter().map(|&(r, _)| r).fold(1.0, f64::max);
    let last = stats.hourly.len().saturating_sub(1).max(1) as f64;
    let series = |pick: fn(&(f64, f64)) -> f64| -> Vec<(f64, f64)> {
        let hourly = stats.hourly.iter();
        hourly
            .enumerate()
            .map(|(i, h)| (i as f64, pick(h)))
            .collect()
    };
    let (requests, errors) = (series(|h| h.0), series(|h| h.1));
    let pixels = crate::kitty::paint(2, bars_area, |px| {
        traffic_pixels(px, stats, top, last);
    });
    // Braille lines without Kitty graphics: requests, and errors in red under them.
    if !pixels {
        frame.render_widget(
            Chart::new(vec![
                Dataset::default()
                    .marker(Marker::Braille)
                    .graph_type(GraphType::Line)
                    .style(Style::new().fg(BLUE))
                    .data(&requests),
                Dataset::default()
                    .marker(Marker::Braille)
                    .graph_type(GraphType::Line)
                    .style(Style::new().fg(RED))
                    .data(&errors),
            ])
            .x_axis(Axis::default().bounds([0.0, last]))
            .y_axis(Axis::default().bounds([0.0, top])),
            bars_area,
        );
    }
    if let Some(start) = stats.chart_start {
        for deployment in &stats.deployments {
            if deployment.when < start || bars_area.width == 0 {
                continue;
            }
            let hour = (deployment.when - start).num_hours() as f64;
            if hour > last {
                continue;
            }
            let x = bars_area.x + (hour / last * f64::from(bars_area.width - 1)).round() as u16;
            frame.render_widget(
                Line::from("◆").fg(PEACH),
                Rect {
                    x,
                    width: 1,
                    height: 1,
                    ..bars_area
                },
            );
        }
    }
    let marks = Layout::horizontal([Constraint::Fill(1); 3]).split(Rect {
        y: axis.y,
        height: 1,
        ..bars_area
    });
    for (text, mark, alignment) in [
        ("-24h", marks[0], Alignment::Left),
        ("-12h", marks[1], Alignment::Center),
        ("now", marks[2], Alignment::Right),
    ] {
        frame.render_widget(Line::from(muted(text)).alignment(alignment), mark);
    }
    let mid = scale.height / 2;
    for (row, text) in [
        (0, short(top)),
        (mid, short(top / 2.0)),
        (scale.height.saturating_sub(1), "0".into()),
    ] {
        frame.render_widget(
            Line::from(muted(text)).alignment(Alignment::Right),
            Rect {
                y: scale.y + row,
                height: 1,
                ..scale
            },
        );
    }

    let (peak_at, peak) =
        stats.hourly.iter().enumerate().fold(
            (0, 0.0),
            |best, (i, &(r, _))| if r > best.1 { (i, r) } else { best },
        );
    let peak_hour = (stats.chart_start.unwrap_or_else(Utc::now)
        + chrono::Duration::hours(peak_at as i64))
    .with_timezone(&chrono::Local)
    .format("%H:00");
    frame.render_widget(
        Line::from(vec![
            Span::styled(short(stats.requests), Style::new().fg(TEXT).bold()),
            muted(" req · "),
            Span::styled(
                short(stats.errors),
                Style::new()
                    .fg(if stats.errors > 0.0 { RED } else { TEXT })
                    .bold(),
            ),
            muted(format!(" err · peak {}/h {peak_hour}", short(peak))),
        ]),
        summary,
    );
    let when = |t: Option<DateTime<Utc>>| t.map_or("never".into(), ago);
    let line = match (stats.uncleared(), &stats.d1) {
        (Some(since), _) => Span::styled(
            format!(
                "⚠ published {}, cache not cleared",
                since.with_timezone(&chrono::Local).format("%H:%M")
            ),
            Style::new().fg(RED),
        ),
        (None, Some(d1)) => muted(format!(
            "cache cleared {} · content {} · deploy {}",
            when(d1.cleared),
            when(d1.changed),
            when(stats.deployments.first().map(|d| d.when)),
        )),
        (None, None) => muted(""),
    };
    frame.render_widget(Line::from(line), cache);
}

fn draw_worker(frame: &mut Frame, app: &App, stats: Option<&EnvStats>, area: Rect) {
    let inner = section(frame, area, "⚙", "Worker", ENVS[app.env].script);
    let Some(stats) = stats else {
        return no_data(frame, app, inner);
    };
    let rows = Layout::vertical([Constraint::Length(1); 6]).split(inner);
    let rate = if stats.requests > 0.0 {
        stats.errors / stats.requests
    } else {
        0.0
    };
    let mut requests = vec![
        Span::styled(short(stats.requests), Style::new().fg(TEXT)),
        muted(" in 24 h · "),
        Span::styled(short(stats.requests_today), Style::new().fg(TEXT)),
        muted(" today"),
    ];
    if Line::from(requests.clone()).width() > rows[0].width.saturating_sub(11) as usize {
        requests.truncate(1);
        requests.push(muted(" in 24 h"));
    }
    fact(frame, rows[0], "Requests", requests);
    // Bars fill at 5% errors and at 100 ms of CPU, so a rise shows before it is a problem.
    meter(
        frame,
        rows[1],
        "Error rate",
        rate / (5.0 * crate::config::thresholds().error_share),
        format!("{:.2}%", rate * 100.0),
    );
    meter(
        frame,
        rows[2],
        "CPU median",
        stats.cpu_p50_ms / CPU_SCALE_MS,
        format!("{:.1} ms", stats.cpu_p50_ms),
    );
    meter(
        frame,
        rows[3],
        "CPU p99",
        stats.cpu_p99_ms / CPU_P99_SCALE_MS,
        format!("{:.1} ms", stats.cpu_p99_ms),
    );
    let deploy = match stats.deployments.first() {
        None if !stats.deployments_ok => vec![Span::styled("unavailable", Style::new().fg(PEACH))],
        Some(d) => vec![
            Span::styled(ago(d.when), Style::new().fg(TEXT)),
            muted(format!(
                " · {} · ",
                if d.source.is_empty() {
                    "unknown"
                } else {
                    &d.source
                }
            )),
            Span::styled(
                d.version.chars().take(8).collect::<String>(),
                Style::new().fg(LAVENDER),
            ),
            muted(if !stats.deployments_ok {
                " · stale"
            } else if d.split {
                " · split"
            } else {
                ""
            }),
        ],
        None => vec![muted("none found")],
    };
    // The source goes first when the line is too long: the version matters more.
    let room = rows[4].width.saturating_sub(11) as usize;
    let mut deploy = deploy;
    if deploy.len() > 2 && Line::from(deploy.clone()).width() > room {
        deploy[1] = muted(" · ");
    }
    fact(frame, rows[4], "Deployed", deploy);
    // A Cloudflare problem takes the note's line; the rest are listed under ?.
    let note = match app.cloud.as_ref().map(|c| c.problems.as_slice()) {
        Some([first, rest @ ..]) => {
            let more = if rest.is_empty() {
                String::new()
            } else {
                format!(" (+{}, see ?)", rest.len())
            };
            Span::styled(format!("⚠ {first}{more}"), Style::new().fg(PEACH))
        }
        _ => {
            let long = format!(
                "24 h · full at 5% errors, {CPU_SCALE_MS:.0} ms / {:.0} s CPU",
                CPU_P99_SCALE_MS / 1000.0
            );
            let brief = format!(
                "full at 5% · {CPU_SCALE_MS:.0} ms · {:.0} s",
                CPU_P99_SCALE_MS / 1000.0
            );
            muted(if long.chars().count() <= rows[5].width as usize {
                long
            } else {
                brief
            })
        }
    };
    frame.render_widget(
        Line::from(fit_spans(vec![note], rows[5].width as usize)),
        rows[5],
    );
}

fn draw_quotas(frame: &mut Frame, app: &App, cloud: Option<&Cloud>, area: Rect) {
    let Some(cloud) =
        cloud.filter(|c| c.month.observed_at.is_some() || c.month.d1_storage_bytes.is_some())
    else {
        let inner = section(frame, area, "▤", "Paid plan", "UTC");
        return no_data(frame, app, inner);
    };
    let m = &cloud.month;
    let now = Utc::now();
    let metrics = m.usage(now);
    let note = if !m.current_at(now) {
        "awaiting this month · UTC".into()
    } else {
        let end = m.observed_at.unwrap();
        let stale = if cloud.month_ok { "" } else { "stale · " };
        let hint = if metrics.iter().any(|u| u.forecast.is_some()) {
            "→ month end"
        } else {
            "forecast after 24h"
        };
        // The date only matters once the numbers are not from today.
        let when = if end.date_naive() == now.date_naive() {
            "%H:%M"
        } else {
            "%d %b %H:%M"
        };
        format!("{stale}{} UTC · {hint}", end.format(when))
    };
    let inner = section(frame, area, "▤", "Paid plan", &note);
    let rows = Layout::vertical([Constraint::Length(1); 6]).split(inner);
    for (&row, metric) in rows.iter().zip(metrics) {
        let Some(value) = metric.used else {
            fact(frame, row, metric.label, vec![muted("unavailable")]);
            continue;
        };
        let meter_area = if let Some(f) = metric.forecast
            && row.width >= 35
        {
            let wide = row.width >= 46;
            let [actual, estimate] = Layout::horizontal([
                Constraint::Fill(1),
                Constraint::Length(if wide { 18 } else { 9 }),
            ])
            .areas(row);
            let text = if f.over > 0.0 && wide {
                format!("→ {} +{}", short(f.total), short(f.over))
            } else if f.over > 0.0 {
                format!("+{}", short(f.over))
            } else {
                format!("→ {}", short(f.total))
            };
            frame.render_widget(
                Line::from(text)
                    .fg(if f.over > 0.0 { PEACH } else { SKY })
                    .right_aligned(),
                estimate,
            );
            actual
        } else {
            row
        };
        meter(
            frame,
            meter_area,
            metric.label,
            value / metric.included,
            format!("{} / {}", short(value), short(metric.included)),
        );
    }
    if let Some(storage) = m.d1_storage_bytes {
        meter(
            frame,
            rows[4],
            if cloud.d1_ok { "D1 size" } else { "D1 stale" },
            storage / INCLUDED_D1_STORAGE_BYTES,
            format!("{} / {}", bytes(storage), bytes(INCLUDED_D1_STORAGE_BYTES)),
        );
    } else {
        fact(frame, rows[4], "D1 size", vec![muted("unavailable")]);
    }
    let room = rows[5].width.saturating_sub(11) as usize;
    let this = match &cloud.envs[app.env].d1 {
        Some(d1) => {
            let mut value = vec![Span::styled(bytes(d1.size_bytes), Style::new().fg(TEXT))];
            let script = format!(" in {}", ENVS[app.env].script);
            if value[0].width() + script.chars().count() <= room {
                value.push(muted(script));
            }
            value
        }
        None => vec![muted("no database with this Worker's name")],
    };
    fact(frame, rows[5], "This env", this);
}

fn draw_forecast(frame: &mut Frame, app: &App, area: Rect, now: DateTime<Utc>) {
    let inner = section(frame, area, "▤", "Paid plan", "Account forecast · UTC");
    let Some(cloud) = app
        .cloud
        .as_ref()
        .filter(|c| c.month.observed_at.is_some() || c.month.d1_storage_bytes.is_some())
    else {
        return no_data(frame, app, inner);
    };
    let m = &cloud.month;
    let metrics = m.usage(now);
    let observed = m.observed_at.filter(|_| m.current_at(now));
    let stale = observed.is_some() && !cloud.month_ok;
    let period = match observed {
        Some(end) => format!(
            "{}01 {} – {} UTC",
            if stale { "Stale · " } else { "" },
            end.format("%b"),
            end.format("%d %b %Y %H:%M")
        ),
        None => "Waiting for this month’s totals".to_owned(),
    };
    let [heading, table, notes] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(5),
        Constraint::Fill(1),
    ])
    .areas(inner);
    frame.render_widget(
        Line::from(period).fg(if stale { PEACH } else { SUBTEXT }),
        heading,
    );
    let wide = inner.width >= 59;
    let mut titles = vec!["Metric", "Used"];
    if wide {
        titles.push("Included");
    }
    titles.extend(["Month end", "Over"]);
    let widths = std::iter::once(Constraint::Length(10))
        .chain(std::iter::repeat_n(Constraint::Fill(1), titles.len() - 1));
    let header = Row::new(titles.into_iter().enumerate().map(|(i, title)| {
        let line = Line::from(title);
        if i == 0 { line } else { line.right_aligned() }
    }))
    .fg(MAUVE)
    .bold();
    let rows = metrics.iter().map(|metric| {
        let number = |value: Option<f64>| {
            Line::from(value.map(short).unwrap_or_else(|| "–".into())).right_aligned()
        };
        let mut cells = vec![Line::from(metric.label), number(metric.used)];
        if wide {
            cells.push(number(Some(metric.included)));
        }
        let forecast = metric.forecast.as_ref();
        cells.push(number(forecast.map(|f| f.total)).fg(SKY));
        let over = forecast.map(|f| f.over);
        cells.push(number(over).fg(if over.is_some_and(|n| n > 0.0) {
            PEACH
        } else {
            SUBTEXT
        }));
        Row::new(cells)
    });
    frame.render_widget(Table::new(rows, widths).header(header), table);
    let mut lines = Vec::new();
    if observed.is_some() && metrics.iter().all(|u| u.forecast.is_none()) {
        lines.push(Line::from("Forecast starts after 24 hours of UTC usage.").fg(YELLOW));
    } else if let Some(usd) = metrics
        .iter()
        .map(|u| u.forecast.as_ref().map(|f| f.usd))
        .sum::<Option<f64>>()
    {
        let cost = if usd > 0.0 && usd < 0.01 {
            "<$0.01".into()
        } else {
            format!("${usd:.2}")
        };
        lines.push(Line::from(format!("Estimated overage · {cost} USD")).fg(TEXT));
        lines.push(Line::from("Standard rates for these four metrics only.").fg(OVERLAY));
    } else {
        lines.push(Line::from("Missing usage · no combined cost estimate").fg(YELLOW));
    }
    let size = m
        .d1_storage_bytes
        .map(bytes)
        .unwrap_or_else(|| "unavailable".into());
    let age = if !cloud.d1_ok && m.d1_storage_bytes.is_some() {
        "stale snapshot"
    } else {
        "snapshot only"
    };
    lines.push(Line::from(format!("D1 storage · {size} · {age}")).fg(SUBTEXT));
    lines.push(
        Line::from("Assumes usage continues at the average rate since the UTC month began.")
            .fg(OVERLAY),
    );
    lines.push(Line::from("Billing dates, plan terms and sampled usage can differ.").fg(OVERLAY));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), notes);
}

fn log_time(event: &crate::cf::LogEvent) -> String {
    event
        .time
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn level_style(level: &str) -> Style {
    match level {
        "error" | "fatal" => Style::new().fg(RED),
        "warn" => Style::new().fg(YELLOW),
        "debug" => Style::new().fg(OVERLAY),
        _ => Style::new().fg(BLUE),
    }
}

/// What the fetched events cover: 24 hours, or less when the query hit its limit.
fn log_span(app: &App) -> String {
    match app.sample() {
        Some(events) if events.len() >= LOG_LIMIT => {
            let since = events.last().map(log_time).unwrap_or_default();
            format!(
                "newest {} · since {} · possibly truncated",
                events.len(),
                &since[..since.len().min(5)]
            )
        }
        _ => "last 24 h".into(),
    }
}

/// Errors grouped by message, most frequent first, as a ranked list with mini-bars.
fn draw_recent(frame: &mut Frame, app: &App, area: Rect) {
    let error = &app.logs_error[app.env];
    let note = match (error, &app.logs[app.env]) {
        (Some(err), Some(_)) => format!("⚠ {err} · {}", log_span(app)),
        _ => format!("{}, by message", log_span(app)),
    };
    let inner = section(frame, area, "⚠", "Errors", &note);
    match (&app.logs[app.env], error) {
        (Some(_), _) => {}
        (None, Some(err)) => {
            return frame.render_widget(
                Paragraph::new(Span::styled(err.clone(), Style::new().fg(PEACH)))
                    .wrap(Wrap { trim: true }),
                inner,
            );
        }
        (None, None) => return no_data(frame, app, inner),
    };
    let groups = app.error_groups();
    if groups.is_empty() {
        return frame.render_widget(
            Line::from(Span::styled("✓ none", Style::new().fg(GREEN))),
            inner,
        );
    }
    let most = groups[0].count as f64;
    let selected = app.group_index(&groups);
    let lines: Vec<Line> = groups
        .iter()
        .enumerate()
        .skip((selected + 1).saturating_sub(inner.height as usize))
        .take(inner.height as usize)
        .map(|(index, group)| {
            let time: String = log_time(group.latest).chars().take(5).collect();
            let marker = if index == selected { "›" } else { " " };
            let mut spans = vec![
                Span::styled(marker, Style::new().fg(MAUVE)),
                muted(format!("{time}  ")),
            ];
            spans.extend(mini_bar(group.count as f64 / most, 5, RED));
            // Marker, time, bar and count take 20 columns; the message gets the rest, then the trigger.
            let room = (inner.width as usize).saturating_sub(20);
            let message = fit(group.message, room);
            let left = room.saturating_sub(message.chars().count() + 2);
            spans.extend([
                Span::styled(format!("{:>5}  ", group.count), Style::new().fg(TEXT)),
                Span::styled(format!("{message}  "), Style::new().fg(TEXT)),
                muted(fit(&group.latest.trigger, left)),
            ]);
            let line = Line::from(spans);
            if index == selected {
                line.bg(SURFACE)
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

/// One event alone, without borders, so a mouse selection copies only JSON.
fn draw_full_event(frame: &mut Frame, app: &mut App, area: Rect) {
    let [head, body] = Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);
    let json = app.full_event.clone().unwrap_or_default();
    let lines = json.lines().count() as u16;
    app.scroll = app.scroll.min(lines.saturating_sub(body.height));
    app.page = body.height.max(1);
    frame.render_widget(
        Line::from(vec![
            Span::styled(" Event ", Style::new().fg(MAUVE).bold()),
            muted(format!("{lines} lines · y copies all of it")),
        ]),
        head,
    );
    // Not wrapped: a wrapped line would copy as two. Long values run off the edge; y copies them whole.
    frame.render_widget(
        Paragraph::new(Text::from(json).fg(SUBTEXT)).scroll((app.scroll, 0)),
        body,
    );
}

fn draw_logs(frame: &mut Frame, app: &mut App, area: Rect) {
    if app.full_event.is_some() {
        return draw_full_event(frame, app, area);
    }
    let area = if let Some(view) = &app.history {
        let [line, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        let state = if view.loading {
            "Loading"
        } else if view.error.is_some() && view.page.is_some() {
            "Stale"
        } else if view.error.is_some() {
            "Failed"
        } else if view.page.as_ref().is_some_and(|p| p.limited) {
            "Truncated?"
        } else {
            "Snapshot"
        };
        let count = view.page.as_ref().map_or(0, |p| p.events.len());
        let limit = LOG_LIMIT * crate::cf::HISTORY_PAGES;
        let from = view.query.from.with_timezone(&chrono::Local);
        let to = view.query.to.with_timezone(&chrono::Local);
        frame.render_widget(
            Line::from(format!(
                " {state} {count}/{limit} · {}–{}",
                from.format("%m-%d %H:%M"),
                to.format("%m-%d %H:%M")
            ))
            .fg(PEACH),
            line,
        );
        rest
    } else {
        area
    };
    let status = match (&app.request, &app.group, app.search.as_str()) {
        (Some(view), _, _) => Some(format!(" Request {} · oldest first", view.id)),
        (_, Some(group), "") => Some(format!(" Error group · {}", group.message)),
        (_, Some(group), query) => Some(format!(" /{query} · Error group · {}", group.message)),
        (_, _, "") => None,
        (_, _, query) if app.history.is_some() => {
            Some(format!(" /{query} · n/N next/previous · Esc back"))
        }
        (_, _, query) => Some(format!(" /{query} · n/N next/previous · Esc clear")),
    };
    let area = if let Some(text) = status {
        let [line, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        frame.render_widget(Line::from(text).fg(MAUVE), line);
        rest
    } else {
        area
    };
    let [list, detail] = Layout::vertical([Constraint::Fill(3), Constraint::Fill(2)]).areas(area);
    let filter = if app.errors_only {
        "errors only"
    } else {
        "all levels"
    };
    let filter = if app.request.is_some() {
        "all request events".to_owned()
    } else if app.group.is_some() {
        "matching errors · with probes".to_owned()
    } else if app.hide_probes {
        format!("{filter} · our probes hidden")
    } else {
        format!("{filter} · with our probes")
    };
    let span = if let Some(view) = &app.history {
        view.query.version.as_ref().map_or_else(
            || "Cloudflare query".into(),
            |v| format!("version {}", v.chars().take(8).collect::<String>()),
        )
    } else {
        log_span(app)
    };
    let mode = if app.history.is_some() {
        ""
    } else if app.paused.is_some() {
        "Paused · "
    } else if app.follow && app.request.is_none() {
        "Following · "
    } else {
        ""
    };
    // Corners, icon and spaces take six columns; the rest of the title ends in … if it must.
    let title = format!(
        "{mode}Workers Logs · {} · {span} · {filter}",
        app.env_name()
    );
    let mut block = panel(&fit(&title, (area.width as usize).saturating_sub(6)), "≡");
    let tick = app.tick;
    let events = app.visible_logs();
    let count = events.len();
    let error = match &app.history {
        Some(view) => match view.retry_at {
            Some(until) => Some(format!(
                "Rate limited · retry in {}s",
                (until - Utc::now()).num_seconds().max(0)
            )),
            None => view.error.clone(),
        },
        None => app.logs_error[app.env].clone(),
    };
    let empty = match (app.sample(), &error) {
        (None, Some(err)) => Some(Span::styled(err.clone(), Style::new().fg(PEACH))),
        (None, None) => Some(muted(
            app.no_cloud
                .clone()
                .unwrap_or_else(|| "Loading logs…".into()),
        )),
        (Some(_), _) if count == 0 && app.request.is_some() => {
            Some(muted("Request no longer in sample."))
        }
        (Some(_), _) if count == 0 => Some(Span::styled("No events.", Style::new().fg(GREEN))),
        _ => None,
    };
    // Older events stay listed; the failed refresh is noted on the border.
    if let (Some(_), Some(err)) = (app.sample(), error) {
        block = block.title_bottom(Line::from(Span::styled(
            format!(" ⚠ {err} "),
            Style::new().fg(PEACH),
        )));
    }
    if let Some(text) = empty {
        let inner = block.inner(list);
        frame.render_widget(block, list);
        frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }), inner);
        frame.render_widget(panel("Details", "›"), detail);
        return;
    }
    let rows: Vec<Row> = events
        .iter()
        .map(|e| {
            Row::new([
                Cell::from(muted(log_time(e))),
                Cell::from(Span::styled(e.level.clone(), level_style(&e.level))),
                Cell::from(Span::styled(e.trigger.clone(), Style::new().fg(SUBTEXT))),
                // A newline would cut the row short; show the message on one line.
                Cell::from(Span::styled(
                    e.message.replace(['\r', '\n'], " "),
                    Style::new().fg(TEXT),
                )),
            ])
        })
        .collect();
    let selected = app.log_table.selected().unwrap_or(0).min(count - 1);
    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Length(5),
            Constraint::Length((area.width / 4).min(28)),
            Constraint::Fill(1),
        ],
    )
    .header(
        Row::new(["Time", "Level", "Trigger", "Message"])
            .style(Style::new().fg(OVERLAY).add_modifier(Modifier::BOLD)),
    )
    .row_highlight_style(Style::new().bg(SURFACE).fg(TEXT))
    .highlight_symbol("› ")
    .block(
        block
            .title_bottom(Line::from(muted(format!(" {}/{count} ", selected + 1))).right_aligned()),
    );
    // The map wants about four columns per row to keep the world's shape; it leaves Details at least half.
    let map_width = Some((detail.height * 4).min(detail.width / 2)).filter(|&w| w >= 30);
    let map_width = map_width.unwrap_or(0);
    let [detail, map] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(map_width)]).areas(detail);
    if map_width > 0 {
        visitors::draw(frame, &events, selected, tick, map);
    }
    frame.render_stateful_widget(table, list, &mut app.log_table);

    let detail_block = panel("Details", "›").padding(Padding::horizontal(1));
    let inner = detail_block.inner(detail);
    frame.render_widget(detail_block, detail);
    frame.render_widget(
        Paragraph::new(Text::from(app.selected_json().unwrap_or_default()).fg(SUBTEXT))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

/// Traffic in pixels: smooth lines over a fading fill, requests in blue and errors in red, a
/// dotted average, dashed deploys and a dot on the latest hour.
fn traffic_pixels(px: &mut crate::kitty::Pixels, stats: &EnvStats, top: f64, last: f64) {
    use crate::kitty::{rgb, smooth};
    let (h, s) = (px.h as f64 - 1.0, px.s);
    // Inset so the latest hour's dot isn't cut by the right edge.
    let w = px.w as f64 - 1.0 - 5.0 * s;
    // A little headroom so the peak's line isn't cut by the top edge.
    let y = |v: f64| h - v / top * (h - 3.0 * s);
    for n in 0..=2 {
        px.guide(h * f64::from(n) / 2.0, rgb(OVERLAY), 0.35);
    }
    if let Some(start) = stats.chart_start {
        for d in stats.deployments.iter().filter(|d| d.when >= start) {
            let hour = (d.when - start).num_hours() as f64;
            if hour <= last {
                px.vguide(hour / last * w, rgb(PEACH), 0.6);
            }
        }
    }
    let n = stats.hourly.len();
    let average = stats.hourly.iter().map(|h| h.0).sum::<f64>() / n.max(1) as f64;
    px.guide(y(average), rgb(BLUE), 0.5);
    for (pick, color, fill) in [(0, BLUE, 0.32), (1, RED, 0.28)] {
        let points: Vec<(f64, f64)> = stats
            .hourly
            .iter()
            .enumerate()
            .map(|(i, &(r, e))| (i as f64 / last * w, y(if pick == 0 { r } else { e })))
            .collect();
        // Catmull-Rom can overshoot; keep the line inside the chart.
        let curve: Vec<(f64, f64)> = smooth(&points, 12)
            .into_iter()
            .map(|(x, v)| (x, v.clamp(0.0, h)))
            .collect();
        if pick == 1 && stats.hourly.iter().all(|h| h.1 == 0.0) {
            continue;
        }
        px.fill_under(&curve, h + 1.0, rgb(color), fill);
        px.stroke(&curve, 5.0 * s, rgb(color), 0.12);
        px.stroke(&curve, 1.8 * s, rgb(color), 1.0);
        if let Some(&(x, v)) = points.last() {
            px.dot(x, v, 5.0 * s, rgb(color), 0.25);
            px.dot(x, v, 2.2 * s, rgb(TEXT), 1.0);
        }
    }
}

fn draw_help(frame: &mut Frame, app: &mut App) {
    let key = |k: &str, what: &str| {
        Line::from(vec![
            Span::styled(format!("  {k:<10}"), Style::new().fg(MAUVE)),
            Span::styled(what.to_owned(), Style::new().fg(TEXT)),
        ])
    };
    // What lowers health comes first: the Status panel has room for only one reason.
    let (_, reasons) = app.health();
    let mut lines = vec![Line::from("")];
    if !reasons.is_empty() {
        lines.push(Line::from(Span::styled(
            "  Needs attention",
            Style::new().fg(PEACH).bold(),
        )));
        lines.extend(
            reasons
                .iter()
                .map(|r| Line::from(Span::styled(format!("  · {r}"), Style::new().fg(PEACH)))),
        );
        lines.push(Line::from(""));
    }
    lines.extend([
        key("j/k, Enter", "Overview: select an error group and open its logs"),
        key("1 – 5", "Overview / Logs / Performance / D1 / History (Tab cycles)"),
        key("s / S","Performance: cycle sort column / reverse order"),
        key("w", "Routes / slowest requests · Enter inspects a slow request"),
        key("t / r","Performance: choose a window / refresh the window"),
        muted("  Times are ms. Dashes mean unavailable. Logs may be sampled.").into(),
        key("s / S / t", "D1: sort / reverse / window; one row per query pattern"),
        muted("  Literals show as ?. ! marks 100+ rows read per call and 10× more").into(),
        muted("  read than returned: a likely full scan. Table sizes are unavailable.").into(),
        key("w / r", "History: 7 or 30 days / reload. zaws-cli report --days 7 prints it"),
        muted("  Uptime counts observed time only; gaps are listed separately.").into(),
        muted("  zaws-cli watch --notify records headless and alerts on macOS.").into(),
        muted("  zaws-cli status [--json] / doctor: one-shot health / setup checks.").into(),
        key("o", "Open this tab's page in the Cloudflare dashboard"),
        key("z", "Overview: one panel full size, z steps on, Esc shows all"),
        key(":", "Command palette: type to filter, Enter runs the selected command"),
        muted("  zaws-cli demo: the dashboard with sample data and no network.").into(),
        key("e", "Production / staging"),
        key("D", "Overview: compare deployments · j/k selects · Enter opens logs"),
        muted("  r reruns the comparison. ◆ marks a rollout hour in Traffic.").into(),
        muted("  PgUp/PgDn scroll results. Cache counts use recorded headers.").into(),
        muted(format!("  Warnings require {} requests per side (ZAWS_DEPLOY_MIN_REQUESTS).",app.deploy_min)).into(),
        key("u", "Overview: account usage and UTC month-end forecast"),
        muted("  After 24 h, → estimates month-end usage at the observed rate.").into(),
        muted("  + shows projected excess units. Storage is a snapshot.").into(),
        key("v", "Overview: compare pages, j/k selects a check, Esc returns"),
        muted("  Times in ms cover response headers and the full download.").into(),
        muted("  Login means staging is behind Access and has no health penalty.").into(),
        key("r", "Refresh everything now"),
        key(
            "p",
            "Overview: page probe interval for this environment, 1m to 5h",
        ),
        key(
            "j k ↑ ↓",
            "Move through logs (PgUp/PgDn, g/G); scroll the event or help",
        ),
        key("/", "Logs: search loaded events, Enter applies, Esc cancels or clears"),
        key("t / d", "Send current search to Cloudflare for a range / since deploy"),
        key("r / Esc", "In a query: reload the snapshot / return to local logs"),
        key("l / Space", "Live list: follow newest / pause or resume the sample"),
        key("x", "Export filtered logs as redacted JSON Lines in this directory"),
        key("n / N", "Next / previous search match"),
        key("f", "Logs: errors only"),
        key("p", "Logs: show or hide our own page probes"),
        key(
            "enter",
            "Logs: the selected event alone, borderless (esc back)",
        ),
        key("i / c", "Inspect all loaded events for a request / copy its ID"),
        key("y", "Logs: copy the selected event's JSON"),
        key("q", "Quit (esc asks first)"),
        Line::from(""),
        Line::from(Span::styled(
            "  Cloudflare access",
            Style::new().fg(MAUVE).bold(),
        )),
        Line::from(muted(
            "  Use a token with Account Analytics Read, Workers Scripts Read,",
        )),
        Line::from(muted(
            "  D1 Read and Workers Observability Read.",
        )),
        Line::from(muted(
            "  Set CLOUDFLARE_API_TOKEN or store the token in the Keychain.",
        )),
        Line::from(""),
        Line::from(Span::styled(
            format!("  security add-generic-password -s {KEYCHAIN_SERVICE} -a cloudflare -w"),
            Style::new().fg(TEXT),
        )),
        Line::from(muted(
            "  CLOUDFLARE_ACCOUNT_ID is needed only if the token sees several accounts.",
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Access service token",
            Style::new().fg(MAUVE).bold(),
        )),
        Line::from(muted(
            "  Staging sits behind Cloudflare Access. A service token lets the probes",
        )),
        Line::from(muted(
            "  through: CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET, or the Keychain:",
        )),
        Line::from(Span::styled(
            format!(
                "  security add-generic-password -s {KEYCHAIN_SERVICE}-access-id -a cloudflare -w"
            ),
            Style::new().fg(TEXT),
        )),
        Line::from(Span::styled(
            format!(
                "  security add-generic-password -s {KEYCHAIN_SERVICE}-access-secret -a cloudflare -w"
            ),
            Style::new().fg(TEXT),
        )),
        Line::from(""),
        Line::from(Span::styled("  MCP check", Style::new().fg(MAUVE).bold())),
        Line::from(muted(
            "  Without a key /api/mcp should refuse (401). With a portfolio API key it",
        )),
        Line::from(muted(
            "  must list its tools. Per environment (production, staging):",
        )),
        Line::from(Span::styled(
            format!(
                "  security add-generic-password -s {KEYCHAIN_SERVICE}-mcp-production -a cloudflare -w"
            ),
            Style::new().fg(TEXT),
        )),
    ]);
    if let Some(why) = &app.no_cloud {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  ⚠ {why}"),
            Style::new().fg(PEACH),
        )));
    }
    if let Some(cloud) = &app.cloud
        && !cloud.problems.is_empty()
    {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "  Problems on the last refresh",
            Style::new().fg(PEACH).bold(),
        )));
        lines.extend(
            cloud
                .problems
                .iter()
                .map(|p| Line::from(Span::styled(format!("  · {p}"), Style::new().fg(PEACH)))),
        );
    }
    // As big as the text, as long as the terminal allows; j/k scroll the rest.
    let area = frame.area();
    let [popup] = Layout::horizontal([Constraint::Length(92.min(area.width))])
        .flex(Flex::Center)
        .areas(area);
    let [popup] = Layout::vertical([Constraint::Length(
        (lines.len() as u16 + 2).min(area.height),
    )])
    .flex(Flex::Center)
    .areas(popup);
    // shortcut: clamps by unwrapped lines, so a narrow popup can scroll a little past the end.
    app.help_scroll = app.help_scroll.min(lines.len().saturating_sub(1) as u16);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((app.help_scroll, 0))
            .block(
                panel("Help", "?")
                    .border_style(Style::new().fg(MAUVE))
                    .title_bottom(
                        Line::from(muted(" j/k scroll · any key closes this ")).centered(),
                    ),
            ),
        popup,
    );
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::app::Msg;
    use crate::cf::{Deploy, LogEvent};
    use crate::health::{Cache, Probe};
    use ratatui::{Terminal, backend::TestBackend};
    use serde_json::json;

    use crate::demo::sample;

    fn health(app: &mut App, env: usize, probes: Vec<Probe>) {
        for (n, probe) in probes.into_iter().enumerate() {
            app.update(Msg::Health(env, n, probe));
        }
    }

    fn render(app: &mut App) -> String {
        render_at(app, 130, 42)
    }

    pub fn render_at(app: &mut App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        buffer
            .content
            .chunks(w as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Writes the demo's Overview as coloured HTML for the README screenshot, with the logo on its
    /// first frame, facing the viewer. Open it in a browser (or headless Chrome) and capture it.
    #[test]
    #[ignore]
    fn screenshot_html() {
        let mut app = crate::demo::app();
        (app.demo, app.notice, app.tick) = (false, None, 0);
        let (w, h) = (120, 42);
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let rgb = |c: Color, default: &str| match c {
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            Color::Black => "#1e1e2e".to_owned(),
            _ => default.to_owned(),
        };
        let mut html = String::from(
            "<!DOCTYPE html><meta charset=utf-8><body style='margin:0;background:#1e1e2e'>\
             <pre style='margin:0;padding:24px 32px;font:15px/1.3 \"JetBrains Mono\",monospace;color:#cdd6f4'>",
        );
        for row in terminal.backend().buffer().content.chunks(w as usize) {
            for c in row {
                let text = match c.symbol() {
                    "<" => "&lt;",
                    ">" => "&gt;",
                    "&" => "&amp;",
                    s => s,
                };
                let bold = if c.modifier.contains(Modifier::BOLD) {
                    "font-weight:bold;"
                } else {
                    ""
                };
                html += &format!(
                    "<span style='display:inline-block;width:1ch;{bold}color:{};background:{}'>{text}</span>",
                    rgb(c.fg, "#cdd6f4"),
                    rgb(c.bg, "transparent")
                );
            }
            html.push('\n');
        }
        std::fs::write("target/screenshot.html", html + "</pre>").unwrap();
    }

    fn forecast_screen(app: &App, now: DateTime<Utc>, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw_forecast(frame, app, frame.area(), now))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn forecast_preserves_the_observation_window_on_failure() {
        use chrono::TimeZone;
        let mut app = sample();
        let end = Utc.with_ymd_and_hms(2026, 4, 16, 0, 0, 0).unwrap();
        let m = &mut app.cloud.as_mut().unwrap().month;
        m.observed_at = Some(end);
        m.requests = Some(6e6);
        for (width, height) in [(52, 13), (130, 30)] {
            let screen = forecast_screen(&app, end, width, height);
            for expected in [
                "01 Apr – 16 Apr 2026 00:00 UTC",
                "Month end",
                "Over",
                "12.0M",
                "2.0M",
                "$0.60 USD",
                "6.4 MB",
            ] {
                assert!(screen.contains(expected), "missing {expected} in {screen}");
            }
            assert_eq!(screen.contains("Included"), width > 60);
        }
        app.update(failed_refresh());
        let stale = forecast_screen(&app, end + chrono::Duration::days(5), 80, 20);
        for expected in ["Stale", "12.0M", "$0.60 USD", "stale snapshot"] {
            assert!(stale.contains(expected), "{stale}");
        }
        let next = forecast_screen(&app, end + chrono::Duration::days(15), 80, 20);
        assert!(next.contains("Waiting") && !next.contains("12.0M") && !next.contains("USD"));
    }

    #[test]
    fn forecast_waits_for_data_and_suppresses_incomplete_costs() {
        use chrono::TimeZone;
        let mut app = App::new();
        app.show_usage = true;
        app.update(Msg::NoCloud("No token".into()));
        assert!(render_at(&mut app, 52, 16).contains("No token"));
        let mut app = sample();
        let early = Utc.with_ymd_and_hms(2024, 2, 1, 23, 59, 59).unwrap();
        app.cloud.as_mut().unwrap().month.observed_at = Some(early);
        let screen = forecast_screen(&app, early, 80, 20);
        assert!(screen.contains("after 24 hours") && !screen.contains("USD"));
        let end = early + chrono::Duration::days(1);
        let m = &mut app.cloud.as_mut().unwrap().month;
        m.observed_at = Some(end);
        m.cpu_ms = None;
        let screen = forecast_screen(&app, end, 80, 20);
        assert!(screen.contains("Missing usage") && !screen.contains("USD"));
        assert!(
            screen
                .lines()
                .find(|line| line.contains("CPU ms"))
                .unwrap()
                .contains('–')
        );
    }

    #[test]
    fn esc_asks_before_quitting() {
        let mut app = sample();
        assert!(!render(&mut app).contains("Quit zaws-cli?"));
        app.confirm_quit = true;
        assert!(render(&mut app).contains("Quit zaws-cli?"));
    }

    #[test]
    fn deployment_view_handles_small_screens_stale_data_and_missing_tokens() {
        use crate::deployment::{Metrics, Report, Sample};
        let mut app = sample();
        app.deploy_min = 100;
        let now = Utc::now();
        let stats = &mut app.cloud.as_mut().unwrap().envs[0];
        stats.deployments.extend((1..6).map(|i| Deploy {
            when: now - chrono::Duration::hours(i * 3),
            version: format!("older-{i}"),
            ..Default::default()
        }));
        assert!(render(&mut app).matches('◆').count() > 1);
        app.select_deployment(0);
        let a = Sample {
            events: 120,
            ..Default::default()
        };
        let b = Sample {
            events: 130,
            exceptions: ["new failure".into()].into(),
            ..Default::default()
        };
        let metrics = |errors| Metrics {
            requests: Some(120.0),
            errors: Some(errors),
            p50_ms: Some(1.0),
            p99_ms: Some(2.0),
        };
        app.deployment.as_mut().unwrap().report = Some(Ok(Box::new(Report {
            before: metrics(0.0),
            after: metrics(5.0),
            samples: Ok([a, b]),
        })));
        for (width, height) in [(52, 16), (130, 42)] {
            let screen = render_at(&mut app, width, height);
            for expected in [
                "1/5",
                "CPU p99",
                "4.17%",
                "Possible regression",
                "New exceptions (1)",
                "new failure",
            ] {
                assert!(screen.contains(expected), "{expected} missing in {screen}");
            }
            assert!(!screen.contains("older-5"));
        }
        app.deployment.as_mut().unwrap().scroll = u16::MAX;
        assert!(render_at(&mut app, 42, 10).contains("new failure"));
        assert!(app.deployment.as_ref().unwrap().scroll > 0);
        app.update(failed_refresh());
        let stale = render(&mut app);
        assert!(
            stale.contains("stale deployments")
                && !stale.contains("Possible regression")
                && !stale.contains("New exceptions")
        );
        let mut app = App::new();
        app.update(Msg::NoCloud("No token".into()));
        app.select_deployment(0);
        assert!(app.deployment.is_none() && render(&mut app).contains("No token"));
    }

    #[test]
    fn history_renders_the_report_and_scrolls_at_both_widths() {
        use crate::history::{Round, Store};
        let mut app = App::new();
        app.archive = Some(Store::in_memory());
        let now = Utc::now();
        for (min, failed) in [
            (50, vec!["Blog HTTP 500 · expected 200".to_owned()]),
            (40, vec![]),
            (30, vec![]),
        ] {
            let round = Round {
                at: now - chrono::Duration::minutes(min),
                every: 600,
                checked: 8,
                failed,
            };
            app.update(Msg::Round(0, round));
        }
        app.open_history();
        for (width, height) in [(52, 16), (135, 40)] {
            let screen = render_at(&mut app, width, height);
            for expected in [
                "History",
                "7 days",
                "Observed uptime",
                "Incidents",
                "Blog HTTP 500",
            ] {
                assert!(screen.contains(expected), "{expected} missing in {screen}");
            }
            assert!(!screen.contains("| ---"));
        }
        app.history_scroll = u16::MAX;
        let screen = render_at(&mut app, 52, 16);
        // Scrolled to the end: the gap list shows and the summary has moved off.
        assert!(
            screen.contains("Largest gaps") && !screen.contains("Observed uptime"),
            "{screen}"
        );
        app.archive = None;
        app.archive_error = Some("History not saved: disk full".into());
        app.load_history();
        assert!(render_at(&mut app, 80, 20).contains("disk full"));
    }

    #[test]
    fn d1_renders_patterns_scans_and_stale_results_at_both_widths() {
        let mut app = App::new();
        app.open_d1();
        let q = app.d1.pending.take().unwrap();
        let data = serde_json::json!({
            "all":[{"count":10,"sum":{"queryDurationMs":12,"rowsRead":5000,"rowsWritten":0,"rowsReturned":20},
                "quantiles":{"queryDurationMsP50":1.0,"queryDurationMsP95":2.5},"avg":{"sampleInterval":4},
                "dimensions":{"query":"select \"id\" from \"projects\" where \"slug\" = 'secret-slug'"}}],
            "failed":[]});
        app.update(Msg::D1(q, Ok(crate::d1::parse(&data).unwrap())));
        app.run_history('3');
        let retry = app.d1.pending.take().unwrap();
        app.update(Msg::D1(retry, Err("offline".into())));
        for (width, height) in [(52, 16), (135, 40)] {
            let screen = render_at(&mut app, width, height);
            for expected in [
                "D1 queries",
                "Stale",
                "offline",
                "! SELECT projects",
                "4 D1",
                "missing index",
            ] {
                assert!(screen.contains(expected), "{expected} missing in {screen}");
            }
            assert!(!screen.contains("secret"), "literal shown in {screen}");
        }
        let narrow = render_at(&mut app, 90, 30);
        assert!(narrow.contains("4 D1") && narrow.contains("3 Perf"));
        for width in [102, 118] {
            let screen = render_at(&mut app, width, 30);
            assert!(
                screen.contains("3 Performance")
                    && screen.contains("4 D1")
                    && screen.contains("5 History"),
                "{screen}"
            );
            if width > 100 {
                assert!(
                    screen.contains("Read/call")
                        && screen.contains("500")
                        && screen.contains("p95 ms")
                );
            }
        }
    }

    #[test]
    fn performance_renders_missing_values_and_stale_results_at_both_widths() {
        use crate::performance::{Report, Route, Slow};
        let mut app = App::new();
        app.open_performance();
        let q = app.performance.pending.take().unwrap();
        let mut route = Route {
            name: "GET /blog/:slug".into(),
            ..Default::default()
        };
        route.values[0] = Some(100.0);
        route.values[2] = Some(0.0);
        let slow = Slow {
            route: route.name.clone(),
            id: "req-a".into(),
            wall: 34.0,
            cpu: None,
        };
        app.update(Msg::Performance(
            q,
            Ok(Report {
                routes: vec![route],
                slow: vec![slow],
                partial: vec![],
            }),
        ));
        app.run_history('2');
        let retry = app.performance.pending.take().unwrap();
        app.update(Msg::Performance(retry, Err("offline".into())));
        for (width, height) in [(52, 16), (135, 40)] {
            app.performance.slow = false;
            let screen = render_at(&mut app, width, height);
            for expected in [
                "Performance",
                "sampled",
                "Stale",
                "offline",
                "100 req",
                "GET /blog/:slug",
                "– hits",
                "Wall p50/95/99",
            ] {
                assert!(screen.contains(expected), "{expected} missing in {screen}");
            }
            if width > 100 {
                assert!(screen.contains("Wall p99") && screen.contains("CPU sum"));
            }
            app.performance.slow = true;
            let screen = render_at(&mut app, width, height);
            assert!(
                screen.contains("req-a") && screen.contains("34") && screen.contains("Wall ms")
            );
        }
        let mut app = App::new();
        app.update(Msg::NoCloud("No token".into()));
        app.open_performance();
        assert!(
            app.performance.pending.is_none() && render_at(&mut app, 52, 16).contains("No token")
        );
    }

    #[test]
    fn overview_shows_every_panel() {
        let mut app = sample();
        let screen = render(&mut app);
        for text in [
            "Status",
            "Pages",
            "Traffic",
            "Worker zawdam-portfolio",
            "Paid plan",
            "Errors",
            "All clear",
            "Meta Pixel statistics failed",
            "-24h",
            "-12h",
            "6.4 MB / 5 GB",
        ] {
            assert!(screen.contains(text), "missing {text}");
        }
    }

    #[test]
    fn history_keeps_stale_results_during_rate_limits() {
        for (w, h) in [(52, 16), (130, 42)] {
            let mut app = sample();
            app.tab = Tab::Logs;
            app.run_history('d');
            let query = app.pending.take().unwrap();
            assert_eq!(
                query.from,
                app.cloud.as_ref().unwrap().envs[0].deployments[0].when
            );
            app.update(Msg::History(
                query.clone(),
                Ok(crate::cf::LogPage {
                    events: app.logs[0].clone().unwrap(),
                    limited: true,
                }),
            ));
            assert!(render_at(&mut app, w, h).contains("Truncated?"));
            app.retry_history();
            let retry = app.pending.take().unwrap();
            app.update(Msg::History(
                retry,
                Err(crate::cf::RateLimit(Utc::now() + chrono::Duration::minutes(1)).into()),
            ));
            app.retry_history();
            assert!(app.pending.is_none());
            app.update(Msg::Logs(0, Ok(vec![])));
            let screen = render_at(&mut app, w, h);
            assert!(
                screen.contains("Stale")
                    && screen.contains("retry in")
                    && screen.contains("Meta Pixel")
            );
            app.close_history();
            assert!(app.visible_logs().is_empty());
        }
    }

    #[test]
    fn export_preview_is_frozen_across_refreshes() {
        let mut app = sample();
        app.tab = Tab::Logs;
        app.errors_only = true;
        app.export = crate::export::Export::prepare(app.env_name(), &app.visible_logs());
        app.update(Msg::Logs(0, Ok(vec![])));
        for (w, h) in [(52, 16), (130, 42)] {
            let screen = render_at(&mut app, w, h);
            assert!(
                screen.contains("1 filtered")
                    && screen.contains("Enter saves")
                    && screen.contains(".jsonl")
            );
        }
    }

    #[test]
    fn investigations_fit_narrow_and_wide_terminals() {
        for (width, height) in [(52, 16), (140, 45)] {
            let mut app = App::new();
            app.tab = Tab::Logs;
            app.update(Msg::NoCloud("No token".into()));
            app.set_search("failed".into());
            assert!(render_at(&mut app, width, height).contains("No token"));
            app.update(Msg::Logs(
                0,
                Ok(vec![LogEvent::from(&json!({
                    "$metadata":{"requestId":"req1","level":"error","message":"failed"}
                }))]),
            ));
            app.open_group();
            let screen = render_at(&mut app, width, height);
            assert!(screen.contains("Error group · failed") && screen.contains("1/1"));
            app.inspect_request();
            app.update(Msg::Logs(0, Err("offline".into())));
            let screen = render_at(&mut app, width, height);
            assert!(
                screen.contains("Request req1")
                    && screen.contains("offline")
                    && screen.contains("failed")
            );
        }
    }

    #[test]
    fn logs_tab_lists_events_with_details() {
        let mut app = sample();
        app.tab = Tab::Logs;
        app.errors_only = true;
        let screen = render(&mut app);
        assert!(screen.contains("1/1") && screen.contains("\"trigger\": \"GET /admin\""));
    }

    #[test]
    fn failing_production_page_lowers_health() {
        let mut app = sample();
        let mut probes: Vec<Probe> = CHECKS
            .iter()
            .map(|&(_, _, e)| Probe {
                result: Ok((e, 100)),
                expected: e,
                locked: false,
                cache: None,
                missed_again: false,
                headers_ms: Some(73),
                issue: None,
                content: Default::default(),
            })
            .collect();
        probes[0] = Probe {
            result: Ok((500, 90)),
            expected: 200,
            locked: false,
            cache: None,
            missed_again: false,
            headers_ms: Some(73),
            issue: None,
            content: Default::default(),
        };
        health(&mut app, 0, probes);
        let (score, reasons) = app.health();
        assert_eq!(score, 80);
        assert_eq!(reasons, ["production Home HTTP 500 · expected 200"]);
    }

    #[test]
    fn help_lists_every_status_reason() {
        let mut app = sample();
        let failing: Vec<Probe> = CHECKS
            .iter()
            .map(|&(_, _, e)| Probe {
                result: Ok((500, 90)),
                expected: e,
                locked: false,
                cache: None,
                missed_again: false,
                headers_ms: Some(73),
                issue: None,
                content: Default::default(),
            })
            .collect();
        health(&mut app, 0, failing);
        let (_, reasons) = app.health();
        assert!(reasons.len() > 1);
        assert!(render_at(&mut app, 160, 50).contains("see ?)"));
        app.help = true;
        let screen = render_at(&mut app, 160, 80);
        assert!(reasons.iter().all(|r| screen.contains(r.as_str())));
    }

    #[test]
    fn comparison_shows_timing_and_failures_without_cloud_data() {
        let mut app = sample();
        app.cloud = None;
        app.update(Msg::NoCloud("No token".into()));
        let mut staging = app.checks[0][1].last.clone().unwrap();
        staging.issue = Some("no blog entries".into());
        app.update(Msg::Health(1, 1, staging));
        assert_eq!(app.checks[1][1].passed, 0);
        assert!(
            app.health()
                .1
                .iter()
                .any(|reason| reason.contains("Blog HTTP 200 · no blog entries"))
        );
        app.comparison = Some(ratatui::widgets::TableState::new().with_selected(Some(1)));
        for (width, height) in [(52, 16), (135, 40)] {
            let screen = render_at(&mut app, width, height);
            assert!(
                screen.contains("73/180") && screen.contains("HTTP 200 · no blog entries"),
                "{screen}"
            );
            assert!(screen.contains("staging") && screen.contains("production"));
        }
        app.comparison.as_mut().unwrap().select_last();
        assert!(render_at(&mut app, 52, 13).contains("MCP"));
    }

    #[test]
    fn staging_behind_access_shows_locked_and_keeps_health() {
        let mut app = sample();
        let locked: Vec<Probe> = CHECKS
            .iter()
            .map(|&(_, _, e)| Probe {
                result: Ok((302, 40)),
                expected: e,
                locked: true,
                cache: None,
                missed_again: false,
                headers_ms: Some(73),
                issue: None,
                content: Default::default(),
            })
            .collect();
        health(&mut app, 1, locked);
        app.env = 1;
        let screen = render(&mut app);
        assert!(screen.contains("login") && screen.contains("Behind Cloudflare Access"));
        app.comparison = Some(ratatui::widgets::TableState::new().with_selected(Some(0)));
        assert!(render(&mut app).contains("Cloudflare Access login · skipped"));
        assert_eq!(app.health().0, 100);
    }

    #[test]
    fn full_event_view_has_no_borders_and_scrolls() {
        let mut app = sample();
        app.tab = Tab::Logs;
        app.full_event = app.selected_json();
        let screen = render(&mut app);
        let body: Vec<&str> = screen.lines().skip(4).take(6).collect();
        assert!(
            body.iter().all(|line| !line.contains('│')),
            "borders would be copied"
        );
        assert!(screen.contains("\"level\": \"error\""));
        app.scroll = 1000;
        render(&mut app);
        assert_eq!(app.scroll, 0, "scroll stops at the end of a short event");
    }

    fn failed_refresh() -> Msg {
        Msg::Cloud(Box::new(Cloud {
            problems: vec!["analytics: timed out".into()],
            ..Cloud::default()
        }))
    }

    #[test]
    fn failed_refresh_keeps_old_numbers_and_lowers_mood() {
        let mut app = sample();
        let before = render(&mut app);
        let at = app.cloud_at;
        app.update(failed_refresh());
        let screen = render(&mut app);
        for text in ["41k / 10.0M", "0cac24b9", "2.4 ms"] {
            assert!(
                before.contains(text) && screen.contains(text),
                "lost {text}"
            );
        }
        assert!(!screen.contains("All clear"));
        assert!(screen.contains("Cloudflare stats unavailable"));
        assert_eq!(app.cloud_at, at, "stale stats keep their age");
    }

    #[test]
    fn failed_first_refresh_shows_the_problem_not_zeros() {
        let mut app = App::new();
        app.update(failed_refresh());
        let screen = render(&mut app);
        assert!(!screen.contains("0 in 24 h") && !screen.contains("Loading from Cloudflare"));
        assert!(
            screen.matches("analytics: timed out").count() >= 3,
            "{screen}"
        );
        assert!(app.cloud_at.is_none());
    }

    #[test]
    fn failed_logs_refresh_keeps_the_events() {
        let mut app = sample();
        app.update(Msg::Logs(0, Err("telemetry: timed out".into())));
        let overview = render(&mut app);
        assert!(overview.contains("Meta Pixel statistics failed"));
        assert!(overview.contains("telemetry: timed out"));
        app.tab = Tab::Logs;
        let logs = render(&mut app);
        assert!(
            logs.contains("Meta Pixel statistics failed") && logs.contains("telemetry: timed out")
        );
    }

    #[test]
    fn selection_follows_its_event_through_refreshes() {
        let mut app = sample();
        app.tab = Tab::Logs;
        app.log_table.select(Some(1));
        let before = app.selected_json();
        let mut events = app.logs[0].clone().unwrap();
        let mut newer = events[1].clone();
        newer.raw["$metadata"]["message"] = json!("newer");
        events.insert(0, newer);
        app.update(Msg::Logs(0, Ok(events)));
        assert_eq!(app.selected_json(), before);

        app.full_event = app.selected_json();
        app.update(Msg::Logs(0, Err("timed out".into())));
        app.update(Msg::Logs(0, Ok(vec![])));
        assert_eq!(app.full_event, before);
        assert!(render(&mut app).contains("\"message\": \"ok\""));
    }

    #[test]
    fn a_full_log_list_shows_its_real_span() {
        let mut app = sample();
        let start = Utc::now() - chrono::Duration::minutes(20);
        let events: Vec<LogEvent> = (0..LOG_LIMIT)
            .rev()
            .map(|i| LogEvent {
                time: Some(start + chrono::Duration::seconds(i as i64 * 2)),
                level: "info".into(),
                trigger: "GET /".into(),
                message: format!("hit {i}"),
                raw: json!({ "n": i }),
            })
            .collect();
        let since = log_time(events.last().unwrap())[..5].to_owned();
        app.update(Msg::Logs(0, Ok(events)));
        let overview = render(&mut app);
        assert!(overview.contains(&format!("newest {LOG_LIMIT} · since {since}")));
        assert!(!overview.contains("last 24 h"));
        app.tab = Tab::Logs;
        assert!(render(&mut app).contains(&format!("since {since}")));
    }

    #[test]
    fn small_terminal_shows_every_check_or_counts_them() {
        for h in [24, 18, 14, 10] {
            let mut app = sample();
            let screen = render_at(&mut app, 80, h);
            let all = CHECKS.iter().all(|(label, _, _)| screen.contains(label));
            assert!(all || screen.contains(" more"), "{h} rows:\n{screen}");
        }
        let mut app = sample();
        let screen = render_at(&mut app, 80, 24);
        assert!(
            CHECKS.iter().all(|(label, _, _)| screen.contains(label)),
            "{screen}"
        );
        assert!(screen.contains("Worker") && !screen.contains("Traffic"));
    }

    #[test]
    fn hidden_failing_check_is_counted_in_red() {
        let mut app = sample();
        let mut probes: Vec<Probe> = CHECKS
            .iter()
            .map(|&(_, _, e)| Probe {
                result: Ok((e, 100)),
                expected: e,
                locked: false,
                cache: None,
                missed_again: false,
                headers_ms: Some(73),
                issue: None,
                content: Default::default(),
            })
            .collect();
        probes.last_mut().unwrap().result = Err("timed out".into());
        health(&mut app, 0, probes);
        let mut terminal = Terminal::new(TestBackend::new(80, 8)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        let at = (0..buffer.area.height)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .find(|&(x, y)| buffer[(x, y)].symbol() == "+")
            .expect("+N more");
        assert_eq!(buffer[at].fg, RED);
    }

    #[test]
    fn narrow_header_cuts_the_tabs_not_the_status() {
        for w in [80, 60] {
            let mut app = sample();
            let screen = render_at(&mut app, w, 24);
            let top = screen.lines().next().unwrap();
            assert!(top.contains(" production "), "{w}: {top}");
            assert!(
                top.contains("Overview") || !top.contains("Overvie"),
                "{w}: {top}"
            );
        }
    }

    #[test]
    fn help_fits_a_small_terminal() {
        let mut app = sample();
        app.help = true;
        assert!(render_at(&mut app, 80, 24).contains("any key closes this"));
        app.help_scroll = 1000;
        render_at(&mut app, 80, 24);
        assert!(app.help_scroll < 1000);
    }

    #[test]
    fn a_page_that_misses_twice_is_not_cached() {
        let mut app = sample();
        assert!(render(&mut app).contains("HIT"));
        let mut probes: Vec<Probe> = app.checks[0]
            .iter()
            .map(|c| c.last.clone().unwrap())
            .collect();
        probes[0].cache = Some(Cache::Miss);
        health(&mut app, 0, probes.clone());
        assert!(render(&mut app).contains("MISS"));
        assert_eq!(app.health().0, 100, "one miss is normal");
        probes[0].missed_again = true;
        health(&mut app, 0, probes);
        let (score, reasons) = app.health();
        assert_eq!(
            (score, reasons),
            (89, vec!["production Home not cached".into()])
        );
    }

    #[test]
    fn an_uncleared_publish_shows_and_lowers_health() {
        let mut app = sample();
        assert!(render(&mut app).contains("cache cleared 30m ago"));
        let mut cloud = app.cloud.clone().unwrap();
        cloud.envs[0].d1.as_mut().unwrap().changed =
            Some(Utc::now() - chrono::Duration::minutes(5));
        app.update(Msg::Cloud(Box::new(cloud)));
        assert!(render(&mut app).contains("cache not cleared"));
        let (score, reasons) = app.health();
        assert_eq!(score, 89);
        assert!(
            reasons[0].starts_with("production cache stale since "),
            "{reasons:?}"
        );
    }
}
