//! Drawing. Catppuccin Mocha colours on the terminal's own background.

use chrono::{DateTime, Utc};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Axis, BarChart, Block, BorderType, Cell, Chart, Clear, Dataset, GraphType, LineGauge,
    Paragraph, Row, Sparkline, Table, Wrap,
};

use crate::app::{App, Tab, is_error};
use crate::cf::{Cloud, EnvStats};
use crate::config::{
    CHECKS, D1_ROWS_READ_PER_DAY, D1_ROWS_WRITTEN_PER_DAY, D1_STORAGE_BYTES, ENVS,
    KEYCHAIN_SERVICE, SLOW_MS, WORKER_CPU_MS, WORKER_REQUESTS_PER_DAY,
};
use crate::mascot::{self, Mood};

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

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_header(frame, app, header);
    match app.tab {
        Tab::Overview => draw_overview(frame, app, body),
        Tab::Logs => draw_logs(frame, app, body),
    }
    draw_footer(frame, app, footer);
    if app.help {
        draw_help(frame, app);
    }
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

fn mood(score: u8) -> Mood {
    match score {
        90.. => Mood::Good,
        70.. => Mood::Warn,
        _ => Mood::Bad,
    }
}

fn score_color(score: u8) -> Color {
    match mood(score) {
        Mood::Good => GREEN,
        Mood::Warn => YELLOW,
        Mood::Bad => RED,
    }
}

pub fn short(n: f64) -> String {
    match n {
        n if n >= 1e9 => format!("{:.1}G", n / 1e9),
        n if n >= 1e6 => format!("{:.1}M", n / 1e6),
        n if n >= 1e4 => format!("{:.0}k", n / 1e3),
        n if n >= 1e3 => format!("{:.1}k", n / 1e3),
        n => format!("{n:.0}"),
    }
}

fn bytes(n: f64) -> String {
    match n {
        n if n >= 1e9 => format!("{:.2} GB", n / 1e9),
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
    let measured = app.checks[0].iter().any(|c| c.last.is_some());
    let status = match (measured, mood(score)) {
        (false, _) => "Checking…",
        (true, Mood::Good) => "All clear",
        (true, Mood::Warn) => "Degraded",
        (true, Mood::Bad) => "Trouble",
    };
    let tab = |label: &str, key: &str, on: bool| {
        let style = if on {
            Style::new().fg(MAUVE).bold().underlined()
        } else {
            Style::new().fg(SUBTEXT)
        };
        vec![
            muted(format!("{key} ")),
            Span::styled(label.to_owned(), style),
            Span::raw("   "),
        ]
    };
    let mut spans = vec![
        Span::styled(" ☁ zaws ", Style::new().fg(LAVENDER).bold()),
        muted("zawdam.dev   "),
    ];
    spans.extend(tab("Overview", "1", app.tab == Tab::Overview));
    spans.extend(tab("Logs", "2", app.tab == Tab::Logs));
    frame.render_widget(Line::from(spans), top);

    let busy = if app.busy > 0 {
        SPINNER[(app.tick as usize) % SPINNER.len()]
    } else {
        " "
    };
    let env_color = if app.env == 0 { PEACH } else { SKY };
    let right = Line::from(vec![
        Span::styled(
            format!(" {} ", app.env_name()),
            Style::new().fg(Color::Black).bg(env_color).bold(),
        ),
        Span::raw("  Health "),
        Span::styled(
            "● ",
            Style::new().fg(if measured {
                score_color(score)
            } else {
                OVERLAY
            }),
        ),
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
    ])
    .alignment(Alignment::Right);
    frame.render_widget(right, top);
    frame.render_widget(Line::from(muted("─".repeat(rule.width as usize))), rule);
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let keys: &[(&str, &str)] = match app.tab {
        Tab::Overview => &[
            ("e", "environment"),
            ("r", "refresh"),
            ("tab", "logs"),
            ("?", "help"),
            ("q", "quit"),
        ],
        Tab::Logs => &[
            ("j/k", "select"),
            ("f", "errors only"),
            ("e", "environment"),
            ("r", "refresh"),
            ("?", "help"),
            ("q", "quit"),
        ],
    };
    let mut spans = vec![Span::raw(" ")];
    for (i, (key, what)) in keys.iter().enumerate() {
        if i > 0 {
            spans.push(muted("  │  "));
        }
        spans.push(Span::styled(*key, Style::new().fg(MAUVE)));
        spans.push(muted(format!(" {what}")));
    }
    frame.render_widget(Line::from(spans), area);
    let updated = app
        .cloud_at
        .or(app.checked_at[0])
        .map(|t| format!("updated {} ", ago(t)))
        .unwrap_or_default();
    frame.render_widget(Line::from(muted(updated)).alignment(Alignment::Right), area);
}

fn draw_overview(frame: &mut Frame, app: &App, area: Rect) {
    let [row_a, row_b, row_c] = Layout::vertical([
        Constraint::Length(11),
        Constraint::Fill(1),
        Constraint::Length(7),
    ])
    .areas(area);
    let [status, pages] =
        Layout::horizontal([Constraint::Length(36), Constraint::Fill(1)]).areas(row_a);
    let [traffic, worker] =
        Layout::horizontal([Constraint::Fill(3), Constraint::Fill(2)]).areas(row_b);
    let [quotas, recent] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).areas(row_c);
    draw_status(frame, app, status);
    draw_pages(frame, app, pages);
    let stats = app.cloud.as_ref().map(|c| &c.envs[app.env]);
    draw_traffic(frame, app, stats, traffic);
    draw_worker(frame, app, stats, worker);
    draw_quotas(frame, app, app.cloud.as_ref(), quotas);
    draw_recent(frame, app, recent);
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let block = panel("Status", "◉");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (score, reasons) = app.health();
    let m = mood(score);
    let [art, pulse, line1, line2] = Layout::vertical([
        Constraint::Length(mascot::HEIGHT),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    let face = if m == Mood::Bad { RED } else { TEXT };
    frame.render_widget(
        Paragraph::new(mascot::frame(
            app.tick,
            m,
            art.width,
            [LAVENDER, YELLOW, BLUE, face],
        )),
        art,
    );

    // A heartbeat that scrolls; it flattens and stutters as health drops.
    let beat: [u64; 12] = match m {
        Mood::Good => [1, 1, 1, 2, 9, 1, 4, 1, 1, 1, 1, 1],
        Mood::Warn => [1, 1, 2, 6, 1, 3, 1, 1, 2, 1, 1, 1],
        Mood::Bad => [1, 3, 1, 1, 5, 1, 1, 2, 1, 4, 1, 1],
    };
    let data: Vec<u64> = (0..pulse.width as u64)
        .map(|x| beat[((x + app.tick) % 12) as usize])
        .collect();
    frame.render_widget(
        Sparkline::default()
            .data(&data)
            .max(9)
            .style(Style::new().fg(score_color(score))),
        pulse,
    );

    let checks = &app.checks[0];
    let (passed, total) = checks
        .iter()
        .fold((0, 0), |(p, t), c| (p + c.passed, t + c.total));
    let uptime = if total > 0 {
        format!("{:.1}%", passed as f64 / total as f64 * 100.0)
    } else {
        "–".into()
    };
    frame.render_widget(
        Line::from(vec![
            muted(" probes passed "),
            Span::styled(uptime, Style::new().fg(TEXT)),
            muted(" this session"),
        ]),
        line1,
    );
    let why = reasons
        .first()
        .cloned()
        .unwrap_or_else(|| "nothing needs attention".into());
    let more = if reasons.len() > 1 {
        format!(" (+{})", reasons.len() - 1)
    } else {
        String::new()
    };
    frame.render_widget(
        Line::from(vec![
            Span::raw(" "),
            Span::styled(format!("{why}{more}"), Style::new().fg(score_color(score))),
        ]),
        line2,
    );
}

fn draw_pages(frame: &mut Frame, app: &App, area: Rect) {
    let base = if app.env == 0 {
        ENVS[0].url.map(str::to_owned)
    } else {
        app.cloud
            .as_ref()
            .and_then(|c| c.subdomain.as_ref())
            .map(|sub| format!("https://{}.{sub}.workers.dev", ENVS[1].script))
    };
    let block = panel("Pages", "◎").title_bottom(
        Line::from(muted(format!(
            " {} ",
            base.as_deref().unwrap_or("address unknown")
        )))
        .right_aligned(),
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if base.is_none() {
        let why = app
            .no_cloud
            .clone()
            .map(|w| format!("Staging's address comes from Cloudflare. {w}"))
            .unwrap_or_else(|| "Finding staging's address…".into());
        frame.render_widget(Paragraph::new(muted(why)).wrap(Wrap { trim: true }), inner);
        return;
    }
    let rows = Layout::vertical(CHECKS.iter().map(|_| Constraint::Length(1)))
        .spacing(0)
        .split(inner);
    for ((check, &(label, _, _)), row) in app.checks[app.env].iter().zip(CHECKS).zip(rows.iter()) {
        let [name, code, time, spark] = Layout::horizontal([
            Constraint::Length(17),
            Constraint::Length(6),
            Constraint::Length(8),
            Constraint::Fill(1),
        ])
        .spacing(1)
        .areas(*row);
        let (dot, color, code_text, ms) = match &check.last {
            None => ("○", OVERLAY, "···".to_owned(), None),
            Some(probe) => match &probe.result {
                Ok((status, ms)) if probe.ok() => (
                    "●",
                    if *ms > SLOW_MS { YELLOW } else { GREEN },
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
                Span::styled(label, Style::new().fg(TEXT)),
            ]),
            name,
        );
        frame.render_widget(
            Line::from(Span::styled(code_text, Style::new().fg(color))).right_aligned(),
            code,
        );
        let ms_text = ms
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "–".into());
        frame.render_widget(Line::from(muted(ms_text)).right_aligned(), time);
        let history: Vec<u64> = check
            .history
            .iter()
            .rev()
            .take(spark.width as usize)
            .rev()
            .copied()
            .collect();
        let max = history.iter().copied().max().unwrap_or(1).max(SLOW_MS / 3);
        frame.render_widget(
            Sparkline::default()
                .data(&history)
                .max(max)
                .style(Style::new().fg(if color == RED { RED } else { BLUE })),
            spark,
        );
    }
}

fn no_data(frame: &mut Frame, app: &App, area: Rect) {
    let text = app
        .no_cloud
        .clone()
        .unwrap_or_else(|| "Loading from Cloudflare…".into());
    frame.render_widget(Paragraph::new(muted(text)).wrap(Wrap { trim: true }), area);
}

fn draw_traffic(frame: &mut Frame, app: &App, stats: Option<&EnvStats>, area: Rect) {
    let block = panel("Traffic · last 24 hours", "↯");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(stats) = stats.filter(|s| !s.hourly.is_empty()) else {
        return no_data(frame, app, inner);
    };
    let requests: Vec<(f64, f64)> = stats
        .hourly
        .iter()
        .enumerate()
        .map(|(i, &(r, _))| (i as f64, r))
        .collect();
    let errors: Vec<(f64, f64)> = stats
        .hourly
        .iter()
        .enumerate()
        .map(|(i, &(_, e))| (i as f64, e))
        .collect();
    let top = stats.hourly.iter().map(|&(r, _)| r).fold(1.0, f64::max) * 1.15;
    let chart = Chart::new(vec![
        Dataset::default()
            .name("requests")
            .marker(Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::new().fg(BLUE))
            .data(&requests),
        Dataset::default()
            .name("errors")
            .marker(Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::new().fg(RED))
            .data(&errors),
    ])
    .x_axis(
        Axis::default()
            .bounds([0.0, 23.0])
            .style(Style::new().fg(OVERLAY))
            .labels(["-23h", "-12h", "now"]),
    )
    .y_axis(
        Axis::default()
            .bounds([0.0, top])
            .style(Style::new().fg(OVERLAY))
            .labels(["0".to_owned(), short(top / 2.0), short(top)]),
    )
    .legend_position(Some(ratatui::widgets::LegendPosition::TopLeft));
    frame.render_widget(chart, inner);
}

fn gauge<'a>(label: &'a str, ratio: f64, value: String) -> (LineGauge<'a>, Line<'a>, Line<'a>) {
    let ratio = ratio.clamp(0.0, 1.0);
    let color = level_color(ratio);
    (
        LineGauge::default()
            .ratio(ratio)
            .label("")
            .filled_symbol("━")
            .unfilled_symbol("─")
            .filled_style(Style::new().fg(color))
            .unfilled_style(Style::new().fg(SURFACE)),
        Line::from(Span::styled(label, Style::new().fg(SUBTEXT))),
        Line::from(Span::styled(value, Style::new().fg(TEXT))).right_aligned(),
    )
}

/// A labelled bar on one row: label, bar, value.
fn gauge_row(frame: &mut Frame, area: Rect, label: &str, ratio: f64, value: String) {
    let [l, bar, v] = Layout::horizontal([
        Constraint::Length(12),
        Constraint::Fill(1),
        Constraint::Length(18),
    ])
    .spacing(1)
    .areas(area);
    let (g, label, value) = gauge(label, ratio, value);
    frame.render_widget(label, l);
    frame.render_widget(g, bar);
    frame.render_widget(value, v);
}

fn draw_worker(frame: &mut Frame, app: &App, stats: Option<&EnvStats>, area: Rect) {
    let block = panel(&format!("Worker · {}", ENVS[app.env].script), "⚙");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(stats) = stats else {
        return no_data(frame, app, inner);
    };
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .split(inner);
    let rate = if stats.requests > 0.0 {
        stats.errors / stats.requests
    } else {
        0.0
    };
    frame.render_widget(
        Line::from(vec![
            muted(" Requests "),
            Span::styled(short(stats.requests), Style::new().fg(TEXT).bold()),
            muted("   Errors "),
            Span::styled(
                short(stats.errors),
                Style::new()
                    .fg(if stats.errors > 0.0 { RED } else { TEXT })
                    .bold(),
            ),
            muted("   Today "),
            Span::styled(short(stats.requests_today), Style::new().fg(TEXT).bold()),
        ]),
        rows[0],
    );
    // Error rate on a 0–5% scale, so a small rise is visible.
    gauge_row(
        frame,
        rows[2],
        " Error rate",
        rate / 0.05,
        format!("{:.2}%", rate * 100.0),
    );
    gauge_row(
        frame,
        rows[3],
        " CPU p50",
        stats.cpu_p50_ms / WORKER_CPU_MS,
        format!("{:.1} / {WORKER_CPU_MS:.0} ms", stats.cpu_p50_ms),
    );
    gauge_row(
        frame,
        rows[4],
        " CPU p99",
        stats.cpu_p99_ms / WORKER_CPU_MS,
        format!("{:.1} / {WORKER_CPU_MS:.0} ms", stats.cpu_p99_ms),
    );
    let deploy = match &stats.deploy {
        Some(d) => Line::from(vec![
            muted(" Deployed "),
            Span::styled(
                d.when.map(ago).unwrap_or_else(|| "?".into()),
                Style::new().fg(TEXT),
            ),
            muted(format!(
                " · {} · ",
                if d.source.is_empty() {
                    "unknown source"
                } else {
                    &d.source
                }
            )),
            Span::styled(d.version.clone(), Style::new().fg(LAVENDER)),
        ]),
        None => Line::from(muted(" No deployment found")),
    };
    frame.render_widget(deploy, rows[5]);
    // Requests per hour as bars, newest on the right.
    let bars: Vec<(&str, u64)> = stats.hourly.iter().map(|&(r, _)| ("", r as u64)).collect();
    let [_, bars_area] =
        Layout::horizontal([Constraint::Length(1), Constraint::Fill(1)]).areas(rows[6]);
    if bars_area.height > 2 && !bars.is_empty() {
        let width = (bars_area.width / bars.len() as u16).max(1);
        let chart = BarChart::default()
            .block(Block::new().title(muted("requests per hour")))
            .data(bars.as_slice())
            .bar_width(width.saturating_sub(1).max(1))
            .bar_gap(u16::from(width > 1))
            .bar_style(Style::new().fg(MAUVE))
            // Numbers on 24 thin bars are noise; the chart beside shows the scale.
            .value_style(Style::new().fg(MAUVE).bg(MAUVE));
        frame.render_widget(chart, bars_area);
    }
    if let Some(problem) = app.cloud.as_ref().and_then(|c| c.problems.first()) {
        let count = app.cloud.as_ref().map_or(0, |c| c.problems.len());
        let more = if count > 1 {
            format!(" (+{}, see ?)", count - 1)
        } else {
            String::new()
        };
        frame.render_widget(
            Line::from(Span::styled(
                format!(" ⚠ {problem}{more}"),
                Style::new().fg(PEACH),
            )),
            rows[7],
        );
    }
}

fn draw_quotas(frame: &mut Frame, app: &App, cloud: Option<&Cloud>, area: Rect) {
    let block = panel("Free plan · today (UTC)", "▤");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(cloud) = cloud else {
        return no_data(frame, app, inner);
    };
    let rows = Layout::vertical([Constraint::Length(1); 5]).split(inner);
    let r = cloud.account_requests_today;
    gauge_row(
        frame,
        rows[0],
        " Requests",
        r / WORKER_REQUESTS_PER_DAY,
        format!("{} / {}", short(r), short(WORKER_REQUESTS_PER_DAY)),
    );
    match &cloud.envs[app.env].d1 {
        Some(d1) => {
            gauge_row(
                frame,
                rows[1],
                " D1 reads",
                d1.rows_read_today / D1_ROWS_READ_PER_DAY,
                format!(
                    "{} / {}",
                    short(d1.rows_read_today),
                    short(D1_ROWS_READ_PER_DAY)
                ),
            );
            gauge_row(
                frame,
                rows[2],
                " D1 writes",
                d1.rows_written_today / D1_ROWS_WRITTEN_PER_DAY,
                format!(
                    "{} / {}",
                    short(d1.rows_written_today),
                    short(D1_ROWS_WRITTEN_PER_DAY)
                ),
            );
            gauge_row(
                frame,
                rows[3],
                " D1 storage",
                d1.size_bytes / D1_STORAGE_BYTES,
                format!("{} / 5 GB", bytes(d1.size_bytes)),
            );
            frame.render_widget(
                Line::from(muted(format!(
                    " {} tables · requests count the whole account",
                    d1.tables
                ))),
                rows[4],
            );
        }
        None => frame.render_widget(
            Line::from(muted(" No D1 database with this Worker's name")),
            rows[1],
        ),
    }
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

fn draw_recent(frame: &mut Frame, app: &App, area: Rect) {
    let block = panel("Recent errors", "⚠");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let events = match &app.logs[app.env] {
        Some(Ok(events)) => events,
        Some(Err(err)) => {
            return frame.render_widget(
                Paragraph::new(Span::styled(err.clone(), Style::new().fg(PEACH)))
                    .wrap(Wrap { trim: true }),
                inner,
            );
        }
        None => return no_data(frame, app, inner),
    };
    let lines: Vec<Line> = events
        .iter()
        .filter(|e| is_error(e))
        .take(inner.height as usize)
        .map(|e| {
            Line::from(vec![
                muted(format!(" {} ", log_time(e))),
                Span::styled(format!("{} ", e.trigger), Style::new().fg(SUBTEXT)),
                Span::styled(e.message.clone(), Style::new().fg(RED)),
            ])
        })
        .collect();
    if lines.is_empty() {
        frame.render_widget(
            Line::from(Span::styled(
                " ✓ No errors in the last 24 hours",
                Style::new().fg(GREEN),
            )),
            inner,
        );
    } else {
        frame.render_widget(Paragraph::new(lines), inner);
    }
}

fn draw_logs(frame: &mut Frame, app: &mut App, area: Rect) {
    let [list, detail] = Layout::vertical([Constraint::Fill(3), Constraint::Fill(2)]).areas(area);
    let filter = if app.errors_only {
        "errors only"
    } else {
        "all levels"
    };
    let block = panel(
        &format!(
            "Workers Logs · {} · last 24 hours · {filter}",
            app.env_name()
        ),
        "≡",
    );
    let events = app.visible_logs();
    let count = events.len();
    let empty = match &app.logs[app.env] {
        Some(Err(err)) => Some(Span::styled(err.clone(), Style::new().fg(PEACH))),
        None => Some(muted(
            app.no_cloud
                .clone()
                .unwrap_or_else(|| "Loading logs…".into()),
        )),
        Some(Ok(_)) if count == 0 => Some(Span::styled("No events.", Style::new().fg(GREEN))),
        _ => None,
    };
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
                Cell::from(Span::styled(e.message.clone(), Style::new().fg(TEXT))),
            ])
        })
        .collect();
    let selected = app.log_table.selected().unwrap_or(0).min(count - 1);
    let raw = serde_json::to_string_pretty(&events[selected].raw).unwrap_or_default();
    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Length(5),
            Constraint::Length(28),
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
    frame.render_stateful_widget(table, list, &mut app.log_table);

    let detail_block = panel("Details", "›");
    let inner = detail_block.inner(detail);
    frame.render_widget(detail_block, detail);
    frame.render_widget(
        Paragraph::new(Text::from(raw).fg(SUBTEXT)).wrap(Wrap { trim: false }),
        inner,
    );
}

fn draw_help(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let [popup] = Layout::horizontal([Constraint::Length(74)])
        .flex(Flex::Center)
        .areas(area);
    let [popup] = Layout::vertical([Constraint::Length(30)])
        .flex(Flex::Center)
        .areas(popup);
    frame.render_widget(Clear, popup);
    let key = |k: &str, what: &str| {
        Line::from(vec![
            Span::styled(format!("  {k:<10}"), Style::new().fg(MAUVE)),
            Span::styled(what.to_owned(), Style::new().fg(TEXT)),
        ])
    };
    let mut lines = vec![
        Line::from(""),
        key("1 / 2", "Overview / Logs (tab switches)"),
        key("e", "Production / staging"),
        key("r", "Refresh everything now"),
        key("j k ↑ ↓", "Move through logs (PgUp/PgDn, g/G)"),
        key("f", "Logs: errors only"),
        key("q", "Quit"),
        Line::from(""),
        Line::from(Span::styled(
            "  Cloudflare access",
            Style::new().fg(MAUVE).bold(),
        )),
        Line::from(muted(
            "  A read-only API token with: Account Analytics Read, Workers Scripts",
        )),
        Line::from(muted(
            "  Read, D1 Read, and Workers Observability Write (Cloudflare requires",
        )),
        Line::from(muted(
            "  Write for log queries). Give it as CLOUDFLARE_API_TOKEN, or keep it",
        )),
        Line::from(muted("  in the Keychain:")),
        Line::from(Span::styled(
            format!("  security add-generic-password -s {KEYCHAIN_SERVICE} -a cloudflare -w"),
            Style::new().fg(TEXT),
        )),
        Line::from(muted(
            "  CLOUDFLARE_ACCOUNT_ID is needed only if the token sees several accounts.",
        )),
    ];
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
    lines.push(Line::from(""));
    lines.push(Line::from(muted("  Any key closes this.")).alignment(Alignment::Center));
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(panel("Help", "?").border_style(Style::new().fg(MAUVE))),
        popup,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Msg;
    use crate::cf::{D1, Deploy, LogEvent};
    use crate::health::Probe;
    use ratatui::{Terminal, backend::TestBackend};
    use serde_json::json;

    fn sample() -> App {
        let mut app = App::new();
        let probes = |slow: bool| {
            CHECKS
                .iter()
                .map(|&(_, _, expected)| Probe {
                    result: Ok((expected, if slow { 2100 } else { 180 })),
                    expected,
                })
                .collect::<Vec<_>>()
        };
        for _ in 0..30 {
            app.update(Msg::Health(0, probes(false)));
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
            deploy: Some(Deploy {
                when: Some(Utc::now() - chrono::Duration::minutes(42)),
                source: "wrangler".into(),
                version: "0cac24b9".into(),
            }),
            d1: Some(D1 {
                size_bytes: 3.2e6,
                tables: 41,
                rows_read_today: 812_000.0,
                rows_written_today: 1_200.0,
            }),
            ..EnvStats::default()
        };
        stats.requests = stats.hourly.iter().map(|h| h.0).sum();
        stats.errors = 4.0;
        stats.requests_today = 980.0;
        app.update(Msg::Cloud(Box::new(Cloud {
            envs: [stats, EnvStats::default()],
            account_requests_today: 1_340.0,
            subdomain: Some("zawdam".into()),
            problems: vec![],
        })));
        let event = |level: &str, trigger: &str, message: &str| LogEvent {
            time: Some(Utc::now()),
            level: level.into(),
            trigger: trigger.into(),
            message: message.into(),
            raw: json!({ "$metadata": { "level": level, "message": message, "trigger": trigger } }),
        };
        app.update(Msg::Logs(
            0,
            Ok(vec![
                event("error", "GET /admin", "Meta Pixel statistics failed"),
                event("info", "GET /", "ok"),
            ]),
        ));
        app
    }

    fn render(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(130, 42)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        buffer
            .content
            .chunks(130)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn overview_shows_every_panel() {
        let mut app = sample();
        let screen = render(&mut app);
        println!("{screen}");
        for text in [
            "Status",
            "Pages",
            "Traffic",
            "Worker · zawdam-portfolio",
            "Free plan",
            "Recent errors",
            "All clear",
            "Meta Pixel statistics failed",
        ] {
            assert!(screen.contains(text), "missing {text}");
        }
    }

    #[test]
    fn logs_tab_lists_events_with_details() {
        let mut app = sample();
        app.tab = Tab::Logs;
        app.errors_only = true;
        let screen = render(&mut app);
        println!("{screen}");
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
            })
            .collect();
        probes[0] = Probe {
            result: Ok((500, 90)),
            expected: 200,
        };
        app.update(Msg::Health(0, probes));
        let (score, reasons) = app.health();
        assert_eq!(score, 80);
        assert_eq!(reasons, ["production Home failing"]);
    }
}
