//! Performance table and selected route timings.
use super::*;
use crate::performance::LABELS;

fn number(column: usize, value: Option<f64>) -> String {
    match value {
        None => "–".into(),
        Some(v) if matches!(column, 1 | 9) => format!("{:.1}%", v * 100.0),
        Some(v) if v >= 10000.0 => short(v),
        Some(v) if v.fract() == 0.0 => format!("{v:.0}"),
        Some(v) => format!("{v:.1}"),
    }
}

pub(super) fn draw(frame: &mut Frame, app: &mut App, area: Rect) {
    let name = app.env_name();
    let view = &mut app.performance;
    let title = if view.slow {
        "Slowest requests"
    } else {
        "Performance"
    };
    let inner = section(
        frame,
        area,
        "↗",
        title,
        &format!("{name} · sampled logs · ms"),
    );
    let Some((query, report)) = &view.snapshot else {
        let text = app
            .no_cloud
            .as_ref()
            .or(view.error.as_ref())
            .map(String::as_str)
            .unwrap_or(if view.loading.is_some() {
                "Loading performance…"
            } else {
                "Press t to choose a range"
            });
        frame.render_widget(
            Paragraph::new(text).wrap(Wrap { trim: true }).fg(PEACH),
            inner,
        );
        return;
    };
    let status = if view.loading.is_some() {
        "Refreshing · "
    } else if view.error.is_some() {
        "Stale · "
    } else {
        ""
    };
    let [period, list, detail, note] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(2),
        Constraint::Length(if view.slow { 2 } else { 4 }),
        Constraint::Length(u16::from(
            view.error.is_some() || !report.partial.is_empty(),
        )),
    ])
    .areas(inner);
    let time = format!(
        "{status}{} – {} UTC",
        query.from.format("%m-%d %H:%M"),
        query.to.format("%m-%d %H:%M")
    );
    frame.render_widget(
        Line::from(time).fg(if status.is_empty() { SUBTEXT } else { PEACH }),
        period,
    );
    let warning = view
        .error
        .clone()
        .unwrap_or_else(|| report.partial.join(" · "));
    frame.render_widget(Line::from(warning).fg(YELLOW), note);
    let (rows, header, widths, state, details) = if view.slow {
        let selected = view.requests.selected().unwrap_or(0);
        let rows: Vec<_> = report
            .slow
            .iter()
            .map(|s| Row::new([s.route.clone(), number(2, s.cpu), number(8, Some(s.wall))]))
            .collect();
        let details = report.slow.get(selected).map(|s| {
            vec![
                Line::from(s.route.clone()).fg(SKY),
                Line::from(format!("Request {} · Enter inspects", s.id)).fg(SUBTEXT),
            ]
        });
        (
            rows,
            Row::new(["Route", "CPU ms", "Wall ms ↓"]),
            vec![
                Constraint::Fill(1),
                Constraint::Length(10),
                Constraint::Length(11),
            ],
            &mut view.requests,
            details,
        )
    } else {
        let selected = view.routes.selected().unwrap_or(0);
        let max = usize::from(list.width.saturating_sub(20) / 10).clamp(1, 10);
        let mut cols = vec![view.sort];
        for i in [0, 1, 2, 8, 5, 9, 3, 4, 6, 7] {
            if cols.len() >= max {
                break;
            }
            if i != view.sort {
                cols.push(i);
            }
        }
        cols.sort_unstable();
        let arrow = if view.ascending { "↑" } else { "↓" };
        let header = Row::new(
            std::iter::once("Route".to_owned()).chain(cols.iter().map(|&i| {
                if i == view.sort {
                    format!("{}{arrow}", LABELS[i])
                } else {
                    LABELS[i].into()
                }
            })),
        );
        let widths = std::iter::once(Constraint::Fill(1))
            .chain(std::iter::repeat_n(Constraint::Length(9), cols.len()))
            .collect();
        let rows: Vec<_> = report
            .routes
            .iter()
            .map(|route| {
                Row::new(
                    std::iter::once(Cell::from(route.name.clone())).chain(cols.iter().map(|&i| {
                        Cell::from(number(i, route.values[i])).fg(if i == view.sort {
                            SKY
                        } else {
                            SUBTEXT
                        })
                    })),
                )
            })
            .collect();
        let details = report.routes.get(selected).map(|r| {
            let n = |i: usize| number(i, r.values[i]);
            vec![
                Line::from(r.name.clone()).fg(SKY),
                Line::from(format!(
                    "{} req · {} errors · {} hits · {} CPU ms",
                    n(0),
                    n(1),
                    n(9),
                    n(2)
                )),
                Line::from(format!("CPU  p50/95/99  {} / {} / {}", n(3), n(4), n(5))),
                Line::from(format!("Wall p50/95/99  {} / {} / {}", n(6), n(7), n(8))),
            ]
        });
        (rows, header, widths, &mut view.routes, details)
    };
    if rows.is_empty() {
        frame.render_widget(
            Line::from("No recorded requests in this window.").fg(OVERLAY),
            list,
        );
        return;
    }
    let table = Table::new(rows, widths)
        .header(header.fg(MAUVE).bold())
        .highlight_symbol("› ")
        .row_highlight_style(Style::new().bg(SURFACE));
    frame.render_stateful_widget(table, list, state);
    if let Some(lines) = details {
        frame.render_widget(Paragraph::new(lines), detail);
    }
}
