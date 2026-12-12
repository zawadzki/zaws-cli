//! D1 query patterns for the selected database, with the selected statement's numbers.
use super::*;
use crate::d1::LABELS;

fn number(column: usize, value: Option<f64>) -> String {
    match value {
        None => "–".into(),
        Some(v) if column == 1 => format!("{:.1}%", v * 100.0),
        Some(v) if v >= 10000.0 => short(v),
        Some(v) if v.fract() == 0.0 => format!("{v:.0}"),
        Some(v) if v >= 100.0 => format!("{v:.0}"),
        Some(v) => format!("{v:.1}"),
    }
}

pub(super) fn draw(frame: &mut Frame, app: &mut App, area: Rect) {
    let name = app.env_name();
    let size = app
        .cloud
        .as_ref()
        .and_then(|c| c.envs[app.env].d1.as_ref())
        .map_or(String::new(), |d1| format!(" · {}", bytes(d1.size_bytes)));
    let view = &mut app.d1;
    let inner = section(frame, area, "▤", "D1 queries", &format!("{name}{size}"));
    let Some((query, report)) = &view.snapshot else {
        let text = app
            .no_cloud
            .as_ref()
            .or(view.error.as_ref())
            .map(String::as_str)
            .unwrap_or(if view.loading.is_some() {
                "Loading D1 queries…"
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
        Constraint::Length(5),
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
    if report.patterns.is_empty() {
        frame.render_widget(
            Line::from("No recorded queries in this window.").fg(OVERLAY),
            list,
        );
        return;
    }
    let max = usize::from(list.width.saturating_sub(24) / 10).clamp(1, LABELS.len());
    let mut cols = vec![view.sort];
    for i in [0, 2, 4, 5, 3, 1, 7, 6] {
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
        std::iter::once("Query".to_owned()).chain(cols.iter().map(|&i| {
            if i == view.sort {
                format!("{}{arrow}", LABELS[i])
            } else {
                LABELS[i].into()
            }
        })),
    );
    let widths: Vec<_> = std::iter::once(Constraint::Fill(1))
        .chain(std::iter::repeat_n(Constraint::Length(10), cols.len()))
        .collect();
    let rows: Vec<_> = report
        .patterns
        .iter()
        .map(|p| {
            let label = Cell::from(if p.scan() {
                Line::from(vec![
                    Span::styled("! ", Style::new().fg(YELLOW)),
                    Span::raw(p.label.clone()),
                ])
            } else {
                Line::from(p.label.clone())
            });
            Row::new(std::iter::once(label).chain(cols.iter().map(|&i| {
                Cell::from(number(i, p.values[i])).fg(if i == view.sort { SKY } else { SUBTEXT })
            })))
        })
        .collect();
    let selected = view.table.selected().unwrap_or(0);
    let table = Table::new(rows, widths)
        .header(header.fg(MAUVE).bold())
        .highlight_symbol("› ")
        .row_highlight_style(Style::new().bg(SURFACE));
    frame.render_stateful_widget(table, list, &mut view.table);
    if let Some(p) = report.patterns.get(selected) {
        let n = |i: usize| number(i, p.values[i]);
        let mut lines = vec![Line::from(format!(
            "{} calls · {} errors · read {} ({}/call) · wrote {} · returned {} · p50/95 {} / {} ms",
            n(0),
            n(1),
            n(2),
            n(4),
            n(3),
            number(2, p.returned),
            n(6),
            n(7)
        ))];
        if p.scan() {
            lines.push(
                Line::from("! Reads far more rows than it returns: check for a missing index")
                    .fg(YELLOW),
            );
        }
        lines.push(Line::from(p.sql.clone()).fg(SKY));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), detail);
    }
}
