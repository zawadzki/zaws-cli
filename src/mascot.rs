//! A small cloud that drifts across its panel. Its face and weather follow the health score:
//! twinkling stars when all is well, drizzle when degraded, rain when in trouble.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

#[derive(Clone, Copy, PartialEq)]
pub enum Mood {
    Good,
    Warn,
    Bad,
}

pub const HEIGHT: u16 = 6;
const WIDTH: usize = 17;

pub fn frame(tick: u64, mood: Mood, area_width: u16, colors: [Color; 4]) -> Vec<Line<'static>> {
    let [cloud, star, rain, face] = colors;
    // Drift left and right along a slow sine; a frame is ~100 ms.
    let room = (area_width as usize).saturating_sub(WIDTH) as f64;
    let shift = " ".repeat(((((tick as f64) / 25.0).sin() + 1.0) / 2.0 * room) as usize);

    let blink = tick % 40 < 2;
    let eyes = match mood {
        _ if blink => "- -",
        Mood::Good => "o o",
        Mood::Warn => "o _",
        Mood::Bad => "x x",
    };
    let mouth = match mood {
        Mood::Good => "w",
        Mood::Warn => "-",
        Mood::Bad => "n",
    };

    let sky = |row: usize| -> String {
        (0..WIDTH)
            .map(|col| match mood {
                Mood::Good if row == 0 => {
                    let stars = ['·', '✦', '✧', '*'];
                    if col % 6 == 2 {
                        stars[((tick / 4) as usize + col) % stars.len()]
                    } else {
                        ' '
                    }
                }
                Mood::Warn
                    if row > 0
                        && (col + row + (tick / 3) as usize).is_multiple_of(5)
                        && (3..14).contains(&col) =>
                {
                    '\''
                }
                Mood::Bad
                    if row > 0
                        && (col + row + (tick / 2) as usize).is_multiple_of(3)
                        && (3..14).contains(&col) =>
                {
                    '/'
                }
                _ => ' ',
            })
            .collect()
    };

    let body = |text: String, parts: Vec<Span<'static>>| {
        let mut spans = vec![Span::raw(shift.clone())];
        if parts.is_empty() {
            spans.push(Span::styled(text, Style::new().fg(cloud)));
        } else {
            spans.extend(parts);
        }
        Line::from(spans)
    };

    vec![
        body(
            String::new(),
            vec![Span::styled(sky(0), Style::new().fg(star))],
        ),
        body("     .-~~~-.     ".into(), vec![]),
        body(
            String::new(),
            vec![
                Span::styled("   .(  ", Style::new().fg(cloud)),
                Span::styled(eyes, Style::new().fg(face)),
                Span::styled("  ).   ", Style::new().fg(cloud)),
            ],
        ),
        body(
            String::new(),
            vec![
                Span::styled("  (_____", Style::new().fg(cloud)),
                Span::styled(mouth, Style::new().fg(face)),
                Span::styled("_____)  ", Style::new().fg(cloud)),
            ],
        ),
        body(
            String::new(),
            vec![Span::styled(sky(1), Style::new().fg(rain))],
        ),
        body(
            String::new(),
            vec![Span::styled(sky(2), Style::new().fg(rain))],
        ),
    ]
}
