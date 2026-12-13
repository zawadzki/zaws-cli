//! The Logs visitor map: an arc from each listed country to the site, a warhead-style dot
//! flying along each. Pixels over Kitty graphics, braille otherwise.
use std::sync::OnceLock;

use ratatui::buffer::Buffer;
use ratatui::widgets::Widget;

use super::*;
use crate::cf::LogEvent;
use crate::kitty::{self, Pixels, rgb};

/// The map's latitudes: Antarctica and the far north would only take room.
const NORTH: f64 = 84.0;
const SOUTH: f64 = -58.0;
/// Arcs drawn; the rest still count in the title.
const ARCS: usize = 12;
const IMAGE_ID: u32 = 1;

struct Origin {
    country: String,
    count: usize,
    lon: f64,
    lat: f64,
    selected: bool,
}

/// Countries by request count, each at the average of its visitors' coordinates.
fn origins(events: &[&LogEvent], selected: usize) -> Vec<Origin> {
    let pick = events.get(selected).and_then(|e| e.place()).map(|p| p.2);
    let mut list: Vec<Origin> = Vec::new();
    for (lat, lon, country) in events.iter().filter_map(|e| e.place()) {
        match list.iter_mut().find(|o| o.country == country) {
            Some(o) => {
                o.count += 1;
                o.lat += lat;
                o.lon += lon;
            }
            None => list.push(Origin {
                country: country.into(),
                count: 1,
                lon,
                lat,
                selected: Some(country) == pick,
            }),
        }
    }
    for o in &mut list {
        o.lat /= o.count as f64;
        o.lon /= o.count as f64;
    }
    list.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.country.cmp(&b.country))
    });
    list
}

fn home() -> (f64, f64) {
    (MAP_HOME.1, MAP_HOME.0)
}

/// Visitors within a few degrees of the site get no arc; their count sits by the home marker.
fn is_local(o: &Origin) -> bool {
    let (lon, lat) = home();
    (o.lon - lon).hypot(o.lat - lat) < 3.0
}

/// A point `t` of the way along a ballistic arc from `a` to `b`, in degrees (lon, lat).
fn arc(a: (f64, f64), b: (f64, f64), t: f64) -> (f64, f64) {
    let dist = (b.0 - a.0).hypot(b.1 - a.1);
    let headroom = NORTH - 3.0 - (a.1 + b.1) / 2.0;
    let lift = (dist * 0.3).min(headroom).max(1.0);
    (
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t + 4.0 * lift * t * (1.0 - t),
    )
}

/// Where each arc's dot is, 0 to 1, with a pause past 1 before the next launch; staggered per arc.
fn phase(tick: u64, index: usize) -> f64 {
    (tick as f64 * 0.04 + index as f64 * 0.27) % 1.24
}

/// The trail's colour by how far behind the dot it is.
fn trail(age: f64) -> Color {
    match () {
        _ if age < 0.14 => YELLOW,
        _ if age < 0.42 => PEACH,
        _ => MAUVE,
    }
}

pub(super) fn draw(
    frame: &mut Frame,
    events: &[&LogEvent],
    selected: usize,
    tick: u64,
    area: Rect,
) {
    let origins = origins(events, selected);
    let top: Vec<String> = origins
        .iter()
        .take(3)
        .map(|o| format!("{} {}", o.country, o.count))
        .collect();
    let title = match origins.len() {
        0 => "Visitors".into(),
        1 => format!("Visitors · 1 country · {}", top.join(" · ")),
        n => format!("Visitors · {n} countries · {}", top.join(" · ")),
    };
    let block = panel(&fit(&title, (area.width as usize).saturating_sub(6)), "◍");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let arcs: Vec<&Origin> = origins.iter().filter(|o| !is_local(o)).take(ARCS).collect();
    let local: usize = origins
        .iter()
        .filter(|o| is_local(o))
        .map(|o| o.count)
        .sum();
    let pixels = kitty::paint(IMAGE_ID, inner, |px| paint(px, &arcs, tick));
    if !pixels {
        braille(frame, &arcs, tick, inner);
    }
    labels(frame.buffer_mut(), inner, &arcs, local, pixels);
}

/// Maps degrees into a w × h box: centred near the world's proportions when `locked` (pixels),
/// stretched to fill like the braille canvas otherwise.
struct Projection {
    kx: f64,
    ky: f64,
    x: f64,
    y: f64,
}

impl Projection {
    fn fit(w: f64, h: f64, locked: bool) -> Self {
        let (kx, ky) = (w / 360.0, h / (NORTH - SOUTH));
        // Locked, a wide panel may still stretch the world sideways a little, to use its width.
        let (kx, ky) = if locked {
            (kx.min(ky * 1.4), ky.min(kx))
        } else {
            (kx, ky)
        };
        Projection {
            kx,
            ky,
            x: (w - 360.0 * kx) / 2.0,
            y: (h - (NORTH - SOUTH) * ky) / 2.0,
        }
    }
    fn xy(&self, (lon, lat): (f64, f64)) -> (f64, f64) {
        (
            self.x + (lon + 180.0) * self.kx,
            self.y + (NORTH - lat) * self.ky,
        )
    }
}

fn paint(px: &mut Pixels, arcs: &[&Origin], tick: u64) {
    let map = Projection::fit(px.w as f64, px.h as f64, true);
    let s = px.s;
    let grid = rgb(OVERLAY);
    for lon in (-150..=150).step_by(30) {
        let (x, _) = map.xy((f64::from(lon), 0.0));
        px.vguide(x, grid, 0.10);
    }
    for lat in (-30..=60).step_by(30) {
        let (_, y) = map.xy((0.0, f64::from(lat)));
        px.guide(y, grid, 0.16);
    }
    let coast = rgb(SKY);
    for &(lon, lat) in coastline() {
        if (SOUTH..=NORTH).contains(&lat) {
            let (x, y) = map.xy((lon, lat));
            px.dot(x, y, 0.55 * s, coast, 0.45);
        }
    }
    let home_xy = map.xy(home());
    // The home marker pulses: three rings breathing outwards.
    let pulse = (tick % 20) as f64 / 20.0;
    for (n, r) in [7.0, 13.0, 20.0].iter().enumerate() {
        let a = 0.45 - 0.12 * n as f64;
        px.ring(
            home_xy.0,
            home_xy.1,
            (r + pulse * 4.0) * s,
            1.2 * s,
            rgb(MAUVE),
            a,
        );
    }
    for (i, o) in arcs.iter().enumerate() {
        let start = (o.lon, o.lat);
        let path: Vec<(f64, f64)> = (0..=40)
            .map(|k| map.xy(arc(start, home(), f64::from(k) / 40.0)))
            .collect();
        // The whole route, faint and dashed.
        for pair in path.chunks(2) {
            px.stroke(pair, 1.0 * s, grid, 0.55);
        }
        let head = phase(tick, i).min(1.0);
        let reached = (head * 40.0) as usize;
        let ink = if o.selected { rgb(RED) } else { rgb(BLUE) };
        if reached > 0 {
            px.stroke(&path[..=reached], 5.0 * s, ink, 0.12);
            for k in 1..=reached {
                let age = head - k as f64 / 40.0;
                px.stroke(&path[k - 1..=k], 1.7 * s, rgb(trail(age)), 1.0);
            }
        }
        if phase(tick, i) <= 1.0 {
            let (x, y) = path[reached.min(40)];
            px.dot(x, y, 4.0 * s, rgb(YELLOW), 0.25);
            px.dot(x, y, 1.8 * s, rgb(TEXT), 1.0);
        }
        if (0.9..1.24).contains(&phase(tick, i)) {
            let grow = (phase(tick, i) - 0.9) / 0.34;
            px.ring(
                home_xy.0,
                home_xy.1,
                (3.0 + grow * 12.0) * s,
                1.4 * s,
                rgb(PEACH),
                1.0 - grow,
            );
        }
        let (x, y) = path[0];
        px.dot(x, y, 2.4 * s, ink, 1.0);
        px.ring(
            x,
            y,
            4.5 * s,
            1.0 * s,
            ink,
            if o.selected { 0.9 } else { 0.45 },
        );
    }
    px.dot(home_xy.0, home_xy.1, 4.5 * s, rgb(MAUVE), 0.3);
    px.dot(home_xy.0, home_xy.1, 2.4 * s, rgb(TEXT), 1.0);
}

fn braille(frame: &mut Frame, arcs: &[&Origin], tick: u64, area: Rect) {
    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .x_bounds([-180.0, 180.0])
        .y_bounds([SOUTH, NORTH])
        .paint(|ctx| {
            ctx.draw(&Map {
                color: SURFACE,
                resolution: MapResolution::High,
            });
            ctx.layer();
            for (i, o) in arcs.iter().enumerate() {
                let point = |k: usize| arc((o.lon, o.lat), home(), k as f64 / 28.0);
                for k in (0..28).step_by(2) {
                    let (a, b) = (point(k), point(k + 1));
                    ctx.draw(&CanvasLine::new(a.0, a.1, b.0, b.1, SURFACE));
                }
                let head = phase(tick, i).min(1.0);
                for k in 1..=(head * 28.0) as usize {
                    let (a, b) = (point(k - 1), point(k));
                    let color = trail(head - k as f64 / 28.0);
                    ctx.draw(&CanvasLine::new(a.0, a.1, b.0, b.1, color));
                }
            }
            ctx.layer();
            let (lon, lat) = home();
            ctx.print(lon, lat, Span::styled("◆", Style::new().fg(MAUVE)));
            for o in arcs {
                let color = if o.selected { RED } else { BLUE };
                ctx.print(o.lon, o.lat, Span::styled("●", Style::new().fg(color)));
            }
        });
    frame.render_widget(canvas, area);
}

/// Country codes and counts beside the arcs' origins, and the local count by home. Text cells
/// show through the image's transparent pixels, so both paths share them.
fn labels(buf: &mut Buffer, area: Rect, arcs: &[&Origin], local: usize, locked: bool) {
    // Cells are about twice as tall as wide: rows count double so the pixel map lines up.
    let map = Projection::fit(f64::from(area.width), f64::from(area.height) * 2.0, locked);
    let mut put = |(lon, lat): (f64, f64), text: String, color: Color| {
        let (x, y) = map.xy((lon, lat));
        let (col, row) = (x.round() as u16 + 2, (y / 2.0) as u16);
        if row < area.height && col + (text.len() as u16) < area.width {
            buf.set_string(area.x + col, area.y + row, text, Style::new().fg(color));
        }
    };
    for o in arcs.iter().take(6) {
        let color = if o.selected { RED } else { SUBTEXT };
        put((o.lon, o.lat), format!("{} {}", o.country, o.count), color);
    }
    if local > 0 {
        put(home(), format!("{local} local"), MAUVE);
    }
}

/// Coastline points (lon, lat), recovered once by drawing ratatui's own world map into braille
/// dots: its point data is private, its drawing isn't.
fn coastline() -> &'static [(f64, f64)] {
    static POINTS: OnceLock<Vec<(f64, f64)>> = OnceLock::new();
    POINTS.get_or_init(|| {
        let area = Rect::new(0, 0, 720, 360);
        let mut buf = Buffer::empty(area);
        Canvas::default()
            .marker(Marker::Braille)
            .x_bounds([-180.0, 180.0])
            .y_bounds([-90.0, 90.0])
            .paint(|ctx| {
                ctx.draw(&Map {
                    color: TEXT,
                    resolution: MapResolution::High,
                })
            })
            .render(area, &mut buf);
        // Braille bits by (column, row) within the cell.
        const BITS: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
        let mut points = Vec::new();
        for y in 0..area.height {
            for x in 0..area.width {
                let Some(c) = buf[(x, y)].symbol().chars().next() else {
                    continue;
                };
                let bits = u32::from(c).wrapping_sub(0x2800);
                if bits == 0 || bits > 0xff {
                    continue;
                }
                for (row, pair) in BITS.iter().enumerate() {
                    for (col, bit) in pair.iter().enumerate() {
                        if bits & bit != 0 {
                            let dx = f64::from(x) * 2.0 + col as f64 + 0.5;
                            let dy = f64::from(y) * 4.0 + row as f64 + 0.5;
                            points.push((dx / 1440.0 * 360.0 - 180.0, 90.0 - dy / 1440.0 * 180.0));
                        }
                    }
                }
            }
        }
        points
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcs_start_and_end_on_their_points_and_rise_between() {
        let (a, b) = ((-100.0, 40.0), (20.0, 50.0));
        assert_eq!(arc(a, b, 0.0), a);
        assert_eq!(arc(a, b, 1.0), b);
        let mid = arc(a, b, 0.5);
        assert!(mid.1 > 45.0 && mid.1 <= NORTH);
    }

    #[test]
    fn recovers_the_coastline_from_ratatui() {
        let points = coastline();
        assert!(points.len() > 3000, "{}", points.len());
        // Somewhere near the British Isles.
        assert!(
            points
                .iter()
                .any(|&(lon, lat)| (lon + 3.0).abs() < 3.0 && (lat - 54.0).abs() < 3.0)
        );
    }

    #[test]
    fn groups_visitors_by_country_and_keeps_local_ones_off_the_arcs() {
        let event = |lat: &str, lon: &str, c: &str| {
            LogEvent::from(&serde_json::json!({"$workers":{"event":{"request":{"cf":
                {"latitude":lat,"longitude":lon,"country":c}}}}}))
        };
        let events = [
            event("40", "-100", "US"),
            event("42", "-98", "US"),
            event("52.2", "21.0", "PL"),
        ];
        let refs: Vec<&LogEvent> = events.iter().collect();
        let list = origins(&refs, 2);
        assert_eq!(
            (list[0].country.as_str(), list[0].count, list[0].lat),
            ("US", 2, 41.0)
        );
        assert!(list[1].selected && is_local(&list[1]));
    }
}
