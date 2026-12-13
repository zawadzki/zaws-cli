//! Pixel panels over the Kitty graphics protocol (kitty, Ghostty, WezTerm, Konsole).
//! Each frame, panels paint RGBA pixels into their cell area; `flush` sends only images
//! whose pixels changed and deletes those no longer drawn. Without the protocol, `paint`
//! returns false and the caller draws its braille fallback.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};

use ratatui::layout::Rect;
use ratatui::style::Color;

/// Whether this terminal shows Kitty graphics. `ZAWS_GRAPHICS=kitty` or `off` overrides the check.
pub fn detect() -> bool {
    match std::env::var("ZAWS_GRAPHICS").as_deref() {
        Ok("kitty") => true,
        Ok("off") => false,
        _ => query().unwrap_or(false),
    }
}

/// Asks the terminal itself, as the protocol's docs advise: a 1×1 graphics query, then a
/// device-attributes request every terminal answers. A graphics reply first means images work,
/// whatever the terminal is called and whichever multiplexer sits in between.
fn query() -> io::Result<bool> {
    use ratatui::crossterm::terminal::{disable_raw_mode, enable_raw_mode};
    use std::io::{IsTerminal, Read};
    if !io::stdout().is_terminal() {
        return Ok(false);
    }
    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")?;
    let mut reader = tty.try_clone()?;
    enable_raw_mode()?;
    tty.write_all(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c")?;
    tty.flush()?;
    let (tx, rx) = std::sync::mpsc::channel();
    // shortcut: a terminal that never answers device attributes leaves this thread reading the tty
    // and swallowing a keypress or two; every terminal we know answers. Use a poll(2) read if not.
    std::thread::spawn(move || {
        let (mut seen, mut chunk) = (Vec::new(), [0u8; 256]);
        while let Ok(n @ 1..) = reader.read(&mut chunk) {
            seen.extend_from_slice(&chunk[..n]);
            if answered(&seen) {
                break;
            }
        }
        let _ = tx.send(seen);
    });
    let seen = rx
        .recv_timeout(std::time::Duration::from_millis(500))
        .unwrap_or_default();
    disable_raw_mode()?;
    Ok(supports(&seen))
}

/// The device-attributes reply, `ESC [ ? … c`, has arrived.
fn answered(seen: &[u8]) -> bool {
    seen.windows(3)
        .position(|w| w == b"\x1b[?")
        .is_some_and(|start| seen[start..].contains(&b'c'))
}

fn supports(seen: &[u8]) -> bool {
    seen.windows(9).any(|w| w == b"_Gi=31;OK")
}

struct Wanted {
    id: u32,
    area: Rect,
    /// None when the terminal already shows these pixels.
    image: Option<Pixels>,
}

#[derive(Default)]
struct State {
    on: bool,
    suspended: bool,
    cell: (usize, usize),
    /// Columns and rows last frame: a resize clears the screen, and with it the images.
    size: (u16, u16),
    wanted: Vec<Wanted>,
    shown: HashMap<u32, (Rect, u64)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

pub fn enable() {
    STATE.with(|s| s.borrow_mut().on = true);
}

/// Starts a frame. `suspend` while a popup is open: images sit above text and would cover it.
pub fn begin_frame(suspend: bool) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.suspended = suspend;
        s.wanted.clear();
        if s.on {
            let size = ratatui::crossterm::terminal::window_size().ok();
            let grid = size.as_ref().map_or((0, 0), |w| (w.columns, w.rows));
            if grid != s.size {
                s.size = grid;
                s.shown.clear();
            }
            s.cell = size
                .filter(|w| w.width > 0 && w.columns > 0 && w.rows > 0)
                .map_or((10, 20), |w| {
                    (
                        usize::from(w.width / w.columns).max(1),
                        usize::from(w.height / w.rows).max(1),
                    )
                });
        }
    });
}

/// Paints `area` with pixels; false when Kitty graphics are off, so the caller draws text instead.
pub fn paint(id: u32, area: Rect, draw: impl FnOnce(&mut Pixels)) -> bool {
    let cell = STATE.with(|s| {
        let s = s.borrow();
        (s.on && !s.suspended && !area.is_empty()).then_some(s.cell)
    });
    let Some((cw, ch)) = cell else {
        return false;
    };
    // Past about 1600 pixels a side the terminal scales down anyway; keep the upload small.
    let scale = (1600.0 / (usize::from(area.width) * cw) as f64).min(1.0);
    let mut pixels = Pixels::new(
        ((usize::from(area.width) * cw) as f64 * scale) as usize,
        ((usize::from(area.height) * ch) as f64 * scale) as usize,
        ch as f64 * scale / 20.0,
    );
    draw(&mut pixels);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pixels.rgba.hash(&mut hasher);
    pixels.w.hash(&mut hasher);
    let sig = hasher.finish();
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let same = s.shown.get(&id) == Some(&(area, sig));
        s.shown.insert(id, (area, sig));
        s.wanted.push(Wanted {
            id,
            area,
            image: (!same).then_some(pixels),
        });
    });
    true
}

/// Sends this frame's changed images and deletes the ones no longer drawn. Call after `draw`.
pub fn flush(out: &mut impl Write) -> io::Result<()> {
    let (send, gone) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let wanted = std::mem::take(&mut s.wanted);
        let gone: Vec<u32> = s
            .shown
            .keys()
            .filter(|id| !wanted.iter().any(|w| w.id == **id))
            .copied()
            .collect();
        for id in &gone {
            s.shown.remove(id);
        }
        (wanted, gone)
    });
    if send.iter().all(|w| w.image.is_none()) && gone.is_empty() {
        return Ok(());
    }
    for id in gone {
        write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
    }
    for wanted in send {
        if let Some(image) = wanted.image {
            write!(
                out,
                "\x1b7\x1b[{};{}H",
                wanted.area.y + 1,
                wanted.area.x + 1
            )?;
            out.write_all(&encode(wanted.id, wanted.area, &image))?;
            write!(out, "\x1b8")?;
        }
    }
    out.flush()
}

/// Removes every image, for leaving the app.
pub fn clear(out: &mut impl Write) -> io::Result<()> {
    if STATE.with(|s| s.borrow().on) {
        write!(out, "\x1b_Ga=d,d=A,q=2\x1b\\")?;
        out.flush()?;
    }
    Ok(())
}

/// One image as escape codes: zlib-compressed RGBA, base64 in 4 KiB chunks, scaled into the
/// area's cells, placement 1 so a new frame replaces the old one in place.
fn encode(id: u32, area: Rect, image: &Pixels) -> Vec<u8> {
    use base64::Engine;
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&image.rgba).expect("writing to memory");
    let data = base64::engine::general_purpose::STANDARD.encode(z.finish().expect("in memory"));
    let mut out = Vec::with_capacity(data.len() + 256);
    let chunks: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let more = u8::from(i + 1 < chunks.len());
        if i == 0 {
            let _ = write!(
                out,
                "\x1b_Ga=T,f=32,o=z,s={},v={},i={id},p=1,q=2,C=1,c={},r={},m={more};",
                image.w, image.h, area.width, area.height
            );
        } else {
            let _ = write!(out, "\x1b_Gm={more};");
        }
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

pub fn rgb(color: Color) -> [u8; 3] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => [205, 214, 244],
    }
}

/// A transparent RGBA canvas; everything is drawn anti-aliased and alpha-blended.
pub struct Pixels {
    pub w: usize,
    pub h: usize,
    /// Pixels per "unit" of line width: about one at a 20-pixel-tall cell.
    pub s: f64,
    rgba: Vec<u8>,
    /// Scratch coverage for `stroke`, all zeros between calls.
    cover: Vec<f32>,
}

impl Pixels {
    pub fn new(w: usize, h: usize, s: f64) -> Self {
        Pixels {
            w,
            h,
            s: s.max(0.5),
            rgba: vec![0; w * h * 4],
            cover: Vec::new(),
        }
    }

    /// Blends `color` at coverage `a` over the pixel (straight alpha "over").
    pub fn blend(&mut self, x: i64, y: i64, color: [u8; 3], a: f64) {
        if a <= 0.0 || x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let i = (y as usize * self.w + x as usize) * 4;
        let a = a.min(1.0);
        let dst_a = f64::from(self.rgba[i + 3]) / 255.0;
        let out_a = a + dst_a * (1.0 - a);
        for c in 0..3 {
            let dst = f64::from(self.rgba[i + c]);
            let v = (f64::from(color[c]) * a + dst * dst_a * (1.0 - a)) / out_a;
            self.rgba[i + c] = v.round() as u8;
        }
        self.rgba[i + 3] = (out_a * 255.0).round() as u8;
    }

    /// Calls `cover` for each pixel centre in the box and blends what it returns.
    fn shade(
        &mut self,
        (x0, y0, x1, y1): (f64, f64, f64, f64),
        color: [u8; 3],
        a: f64,
        cover: impl Fn(f64, f64) -> f64,
    ) {
        for y in (y0.floor() as i64).max(0)..=(y1.ceil() as i64).min(self.h as i64 - 1) {
            for x in (x0.floor() as i64).max(0)..=(x1.ceil() as i64).min(self.w as i64 - 1) {
                let c = cover(x as f64 + 0.5, y as f64 + 0.5);
                if c > 0.0 {
                    self.blend(x, y, color, a * c.min(1.0));
                }
            }
        }
    }

    pub fn dot(&mut self, x: f64, y: f64, r: f64, color: [u8; 3], a: f64) {
        self.shade(
            (x - r - 1.0, y - r - 1.0, x + r + 1.0, y + r + 1.0),
            color,
            a,
            |px, py| r + 0.5 - (px - x).hypot(py - y),
        );
    }

    pub fn ring(&mut self, x: f64, y: f64, r: f64, width: f64, color: [u8; 3], a: f64) {
        let o = r + width;
        self.shade(
            (x - o - 1.0, y - o - 1.0, x + o + 1.0, y + o + 1.0),
            color,
            a,
            |px, py| width / 2.0 + 0.5 - ((px - x).hypot(py - y) - r).abs(),
        );
    }

    /// A polyline of the given width, each pixel blended once so joints don't bead.
    pub fn stroke(&mut self, points: &[(f64, f64)], width: f64, color: [u8; 3], a: f64) {
        if points.len() < 2 {
            return;
        }
        let mut cover = std::mem::take(&mut self.cover);
        cover.resize(self.w * self.h, 0.0);
        let mut touched = Vec::new();
        let pad = width / 2.0 + 1.0;
        // Each segment only visits its own box; the strongest coverage per pixel wins.
        for p in points.windows(2) {
            let ((ax, ay), (bx, by)) = (p[0], p[1]);
            let (dx, dy) = (bx - ax, by - ay);
            let len = dx * dx + dy * dy;
            let ys = ((ay.min(by) - pad).floor() as i64).max(0);
            let ye = ((ay.max(by) + pad).ceil() as i64).min(self.h as i64 - 1);
            let xs = ((ax.min(bx) - pad).floor() as i64).max(0);
            let xe = ((ax.max(bx) + pad).ceil() as i64).min(self.w as i64 - 1);
            for y in ys..=ye {
                for x in xs..=xe {
                    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                    let t = if len == 0.0 {
                        0.0
                    } else {
                        (((px - ax) * dx + (py - ay) * dy) / len).clamp(0.0, 1.0)
                    };
                    let d = (px - ax - t * dx).hypot(py - ay - t * dy);
                    let c = (width / 2.0 + 0.5 - d).clamp(0.0, 1.0) as f32;
                    let i = y as usize * self.w + x as usize;
                    if c > 0.0 {
                        if cover[i] == 0.0 {
                            touched.push(i);
                        }
                        cover[i] = cover[i].max(c);
                    }
                }
            }
        }
        for i in touched {
            self.blend(
                (i % self.w) as i64,
                (i / self.w) as i64,
                color,
                a * f64::from(cover[i]),
            );
            cover[i] = 0.0;
        }
        self.cover = cover;
    }

    /// A dotted horizontal guide.
    pub fn guide(&mut self, y: f64, color: [u8; 3], a: f64) {
        let step = (4.0 * self.s).max(3.0) as usize;
        for x in (0..self.w).step_by(step) {
            self.blend(x as i64, y.round() as i64, color, a);
        }
    }

    /// A dashed vertical guide.
    pub fn vguide(&mut self, x: f64, color: [u8; 3], a: f64) {
        let step = (3.0 * self.s).max(2.0) as usize;
        for y in (0..self.h).filter(|y| (y / step).is_multiple_of(2)) {
            self.blend(x.round() as i64, y as i64, color, a);
        }
    }

    /// Fills from the curve down to `base`, fading from `top_a` at the line to nothing.
    pub fn fill_under(&mut self, curve: &[(f64, f64)], base: f64, color: [u8; 3], top_a: f64) {
        for pair in curve.windows(2) {
            let ((ax, ay), (bx, by)) = (pair[0], pair[1]);
            for x in (ax.round() as i64).max(0)..(bx.round() as i64).min(self.w as i64) {
                let t = if bx > ax {
                    (x as f64 - ax) / (bx - ax)
                } else {
                    0.0
                };
                let top = ay + (by - ay) * t;
                let span = (base - top).max(1.0);
                for y in (top.ceil() as i64).max(0)..(base as i64).min(self.h as i64) {
                    let fade = 1.0 - (y as f64 - top) / span;
                    self.blend(x, y, color, top_a * (0.15 + 0.85 * fade));
                }
            }
        }
    }
}

/// Catmull-Rom through the points, `per` samples a segment, for smooth chart lines.
pub fn smooth(points: &[(f64, f64)], per: usize) -> Vec<(f64, f64)> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut out = Vec::with_capacity(points.len() * per);
    for i in 0..points.len() - 1 {
        let p0 = points[i.saturating_sub(1)];
        let (p1, p2) = (points[i], points[i + 1]);
        let p3 = points[(i + 2).min(points.len() - 1)];
        for k in 0..per {
            let t = k as f64 / per as f64;
            let (t2, t3) = (t * t, t * t * t);
            let f = |a: f64, b: f64, c: f64, d: f64| {
                0.5 * (2.0 * b
                    + (c - a) * t
                    + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
                    + (3.0 * b - a - 3.0 * c + d) * t3)
            };
            out.push((f(p0.0, p1.0, p2.0, p3.0), f(p0.1, p1.1, p2.1, p3.1)));
        }
    }
    out.push(*points.last().unwrap());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_chunked_compressed_rgba_into_the_cells() {
        use base64::Engine;
        use std::io::Read;
        let mut image = Pixels::new(300, 200, 1.0);
        for x in 0..300 {
            for y in 0..200 {
                // Noise, so the image needs several chunks even compressed.
                image.blend(x, y, [(x * 7 % 251) as u8, (y * 13 % 241) as u8, 9], 1.0);
            }
        }
        let out = String::from_utf8(encode(7, Rect::new(2, 3, 30, 10), &image)).unwrap();
        let parts: Vec<&str> = out.split("\x1b\\").filter(|p| !p.is_empty()).collect();
        assert!(parts.len() > 1);
        assert!(
            parts[0].starts_with("\x1b_Ga=T,f=32,o=z,s=300,v=200,i=7,p=1,q=2,C=1,c=30,r=10,m=1;")
        );
        assert!(parts.last().unwrap().starts_with("\x1b_Gm=0;"));
        let data: String = parts.iter().map(|p| p.split_once(';').unwrap().1).collect();
        let zipped = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&zipped[..])
            .read_to_end(&mut raw)
            .unwrap();
        assert_eq!(raw, image.rgba);
    }

    #[test]
    fn blends_over_transparent_and_keeps_full_coverage_opaque() {
        let mut p = Pixels::new(2, 1, 1.0);
        p.blend(0, 0, [200, 100, 0], 0.5);
        assert_eq!(&p.rgba[0..4], &[200, 100, 0, 128]);
        p.blend(0, 0, [0, 0, 200], 1.0);
        assert_eq!(&p.rgba[0..4], &[0, 0, 200, 255]);
        assert_eq!(&p.rgba[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn reads_the_terminals_answers() {
        let yes = b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22;52c";
        assert!(answered(yes) && supports(yes));
        let no = b"\x1b[?1;2c";
        assert!(answered(no) && !supports(no));
        assert!(!answered(b"\x1b_Gi=31;OK\x1b\\"));
    }

    #[test]
    fn paint_is_off_until_enabled() {
        begin_frame(false);
        assert!(!paint(1, Rect::new(0, 0, 10, 5), |_| {}));
    }
}
