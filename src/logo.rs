//! The site's 3D logo (border.glb around z.glb), turning in ASCII like voxcii.
//!
//! Each frame rotates the triangles, projects them onto the character grid, keeps the nearest
//! surface per cell and shades it by how much it faces the light. The Z stays still, facing the
//! viewer; the border spins around the vertical axis and tumbles around the horizontal one.

type V3 = [f32; 3];

pub struct Model {
    triangles: Vec<[V3; 3]>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Border,
    Z,
}

/// One shaded cell: the character, brightness 0–1, and which model it shows.
pub type Cell = Option<(char, f32, Part)>;

const RAMP: &[char] = &['.', ':', '-', '=', '+', '*', '#', '%', '@'];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: V3) -> V3 {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / len, v[1] / len, v[2] / len]
}

fn rotate_x(v: V3, a: f32) -> V3 {
    let (s, c) = a.sin_cos();
    [v[0], v[1] * c - v[2] * s, v[1] * s + v[2] * c]
}

fn rotate_y(v: V3, a: f32) -> V3 {
    let (s, c) = a.sin_cos();
    [v[0] * c + v[2] * s, v[1], -v[0] * s + v[2] * c]
}

impl Model {
    /// Reads a GLB's triangles, centred and scaled so the largest side is `size`, as the site does.
    /// shortcut: applies each mesh node's own transform but not parent nodes'; both logo files are
    /// a single node. Upgrade if a model with a node hierarchy is added.
    pub fn from_glb(bytes: &[u8], size: f32) -> anyhow::Result<Self> {
        let glb = gltf::Gltf::from_slice(bytes)?;
        let blob = glb
            .blob
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("GLB without a binary chunk"))?;
        let mut triangles = Vec::new();
        for node in glb.nodes() {
            let Some(mesh) = node.mesh() else { continue };
            let m = node.transform().matrix(); // column-major
            let place = |p: [f32; 3]| -> V3 {
                [0, 1, 2].map(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r])
            };
            for primitive in mesh.primitives() {
                let reader = primitive.reader(|_| Some(blob));
                let Some(positions) = reader.read_positions() else {
                    continue;
                };
                let points: Vec<V3> = positions.map(place).collect();
                let indices: Vec<u32> = match reader.read_indices() {
                    Some(indices) => indices.into_u32().collect(),
                    None => (0..points.len() as u32).collect(),
                };
                for t in indices.as_chunks::<3>().0 {
                    triangles.push([
                        points[t[0] as usize],
                        points[t[1] as usize],
                        points[t[2] as usize],
                    ]);
                }
            }
        }
        anyhow::ensure!(!triangles.is_empty(), "no triangles in the model");
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in triangles.iter().flatten() {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        let center = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
        let scale = size / (0..3).map(|i| hi[i] - lo[i]).fold(f32::MIN, f32::max);
        for p in triangles.iter_mut().flatten() {
            *p = [0, 1, 2].map(|i| (p[i] - center[i]) * scale);
        }
        Ok(Model { triangles })
    }
}

pub struct Logo {
    border: Model,
    z: Model,
}

impl Logo {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Logo {
            border: Model::from_glb(include_bytes!("../assets/border.glb"), 3.7)?,
            z: Model::from_glb(include_bytes!("../assets/z.glb"), 2.4)?,
        })
    }

    /// Draws frame `tick` (about 10 a second) into a `width` × `height` character grid.
    pub fn render(&self, tick: u64, width: usize, height: usize) -> Vec<Vec<Cell>> {
        // The strokes are thin, so each cell is sampled at 2×2 points; a partly covered cell
        // draws dimmer instead of dropping out, which keeps the lines whole while turning.
        const SUB: usize = 2;
        let w = width * SUB;
        // Character cells are about twice as tall as wide, so x is stretched to keep the shape.
        let hits = self.raster(tick, w, height * SUB, 2.0);
        (0..height)
            .map(|cy| {
                (0..width)
                    .map(|cx| {
                        let samples: Vec<(f32, Part)> = (0..SUB * SUB)
                            .filter_map(|k| {
                                nearest(hits[(cy * SUB + k / SUB) * w + cx * SUB + k % SUB])
                            })
                            .collect();
                        let (coverage, shade, part) = blend(&samples, SUB * SUB)?;
                        let level = shade * (0.45 + 0.55 * coverage);
                        let glyph = RAMP[((level * (RAMP.len() - 1) as f32).round() as usize)
                            .min(RAMP.len() - 1)];
                        Some((glyph, level, part))
                    })
                    .collect()
            })
            .collect()
    }

    /// Frame `tick` as `width` × `height` straight RGBA pixels (0–1), glitched like the portfolio's
    /// logo (src/effects/scene.ts there): see-through border glass over the Z, then split colours,
    /// the odd jumping line, scanlines and grain. `s` is pixels per CSS pixel of the site's sizes.
    pub fn glitched(
        &self,
        tick: u64,
        (width, height): (usize, usize),
        (z, border): ([f32; 3], [f32; 3]),
        s: f32,
    ) -> Vec<[f32; 4]> {
        // 2×2 samples a pixel for smooth edges, averaged premultiplied.
        let w = width * 2;
        let hits = self.raster(tick, w, height * 2, 1.0);
        let glass = |color: [f32; 3], shade: f32| {
            color.map(|c| c * (GLASS_FLOOR + (1.0 - GLASS_FLOOR) * shade))
        };
        let sample = |layers: Layers| -> [f32; 4] {
            let [b, zl] = layers;
            let over = |top: [f32; 3], a: f32, under: [f32; 3]| {
                [0, 1, 2].map(|i| top[i] * a + under[i] * (1.0 - a))
            };
            let (rgb, a) = match (b, zl) {
                (None, None) => return [0.0; 4],
                (None, Some((_, zs))) => (glass(z, zs), 1.0),
                (Some((_, bs)), None) => (glass(border, bs), BORDER_OPACITY),
                (Some((bd, bs)), Some((zd, zs))) if bd > zd => {
                    (over(glass(border, bs), BORDER_OPACITY, glass(z, zs)), 1.0)
                }
                (_, Some((_, zs))) => (glass(z, zs), 1.0),
            };
            [rgb[0] * a, rgb[1] * a, rgb[2] * a, a]
        };
        let base: Vec<[f32; 4]> = (0..width * height)
            .map(|i| {
                let (x, y) = (i % width * 2, i / width * 2);
                let mut sum = [0.0f32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let c = sample(hits[(y + dy) * w + x + dx]);
                    (0..4).for_each(|k| sum[k] += c[k] / 4.0);
                }
                sum
            })
            .collect();
        glitch(&base, width, height, tick as f32 * 0.1, s)
    }

    /// Each part's nearest surface (depth, shade) at each of `w` × `h` sample points; `stretch`
    /// widens x for grids whose cells aren't square.
    fn raster(&self, tick: u64, w: usize, h: usize, stretch: f32) -> Vec<Layers> {
        let mut hits: Vec<Layers> = vec![[None; 2]; w * h];
        let t = tick as f32;
        let (spin, tumble, tilt) = (t * 0.05, t * 0.07, 0.25);
        // The border is 3.7 units across; this leaves a small margin around it.
        let unit = (w as f32 / stretch).min(h as f32) / 3.9;
        let light = normalize([-0.5, 0.6, 0.8]);

        for (model, part) in [(&self.border, Part::Border), (&self.z, Part::Z)] {
            for tri in &model.triangles {
                // The Z faces the viewer and stays still; only the border turns around it.
                let v = tri.map(|p| match part {
                    Part::Border => rotate_x(rotate_y(rotate_x(p, tumble), spin), tilt),
                    Part::Z => p,
                });
                let n = normalize(cross(sub(v[1], v[0]), sub(v[2], v[0])));
                // Both sides lit: the meshes' winding is not relied on.
                let shade = (0.15
                    + 0.85 * (n[0] * light[0] + n[1] * light[1] + n[2] * light[2]).abs())
                .min(1.0);
                let s = v.map(|p| {
                    [
                        w as f32 / 2.0 + p[0] * unit * stretch,
                        h as f32 / 2.0 - p[1] * unit,
                        p[2],
                    ]
                });
                let area = (s[1][0] - s[0][0]) * (s[2][1] - s[0][1])
                    - (s[2][0] - s[0][0]) * (s[1][1] - s[0][1]);
                if area.abs() < 1e-6 {
                    continue;
                }
                let span = |i: usize, max: usize| {
                    let lo = s
                        .iter()
                        .map(|p| p[i])
                        .fold(f32::MAX, f32::min)
                        .floor()
                        .max(0.0) as usize;
                    let hi = (s
                        .iter()
                        .map(|p| p[i])
                        .fold(f32::MIN, f32::max)
                        .ceil()
                        .max(0.0) as usize)
                        .min(max);
                    lo..hi
                };
                for y in span(1, h) {
                    for x in span(0, w) {
                        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                        let edge = |a: [f32; 3], b: [f32; 3]| {
                            (b[0] - a[0]) * (py - a[1]) - (b[1] - a[1]) * (px - a[0])
                        };
                        let k = [
                            edge(s[1], s[2]) / area,
                            edge(s[2], s[0]) / area,
                            edge(s[0], s[1]) / area,
                        ];
                        if k.iter().any(|&k| k < 0.0) {
                            continue;
                        }
                        let z = k[0] * s[0][2] + k[1] * s[1][2] + k[2] * s[2][2];
                        let slot = &mut hits[y * w + x][part as usize];
                        if slot.is_none_or(|(d, _)| z > d) {
                            *slot = Some((z, shade));
                        }
                    }
                }
            }
        }
        hits
    }
}

/// The border's and the Z's nearest surface at a sample point, as (depth, shade); nearer is larger.
type Layers = [Option<(f32, f32)>; 2];

/// The surface in front, as (shade, part).
fn nearest([border, z]: Layers) -> Option<(f32, Part)> {
    match (border, z) {
        (Some((bd, bs)), Some((zd, _))) if bd > zd => Some((bs, Part::Border)),
        (_, Some((_, zs))) => Some((zs, Part::Z)),
        (Some((_, bs)), None) => Some((bs, Part::Border)),
        (None, None) => None,
    }
}

/// The site's glass: the border is this opaque, so the Z shows through it.
const BORDER_OPACITY: f32 = 0.85;
/// Turned away from the light, the glass still glows at this share of its colour.
const GLASS_FLOOR: f32 = 0.5;

/// The site's shader: `fract(sin(dot(p, (12.9898, 78.233))) * 43758.5453)`.
fn random(x: f32, y: f32) -> f32 {
    let v = ((f64::from(x) * 12.9898 + f64::from(y) * 78.233).sin() * 43758.5453).fract();
    v.rem_euclid(1.0) as f32
}

/// The portfolio's glitch pass over premultiplied pixels, returning straight RGBA: a 4-pixel band
/// jumps up to 10 sideways now and then, red and blue split 2.5 to either side, and scanlines and
/// grain run over the logo only. Lengths are the site's CSS pixels, times `s`.
fn glitch(base: &[[f32; 4]], w: usize, h: usize, time: f32, s: f32) -> Vec<[f32; 4]> {
    let at = |x: f32, y: usize, k: usize| -> f32 {
        let x = x.round();
        if x < 0.0 || x >= w as f32 {
            return 0.0;
        }
        base[y * w + x as usize][k]
    };
    let chroma = 2.5 * s;
    (0..w * h)
        .map(|i| {
            let (x, y) = ((i % w) as f32, i / w);
            let band = (y as f32 / (4.0 * s)).floor();
            let jumps = random(band, time) > 0.995;
            let shift = if jumps {
                (random(time * 2.0, y as f32 / h as f32) - 0.5) * 20.0 * s
            } else {
                0.0
            };
            let x = x + shift;
            // Each channel from its own place; the alpha of whichever is there.
            let (r, g, b) = (at(x + chroma, y, 0), at(x, y, 1), at(x - chroma, y, 2));
            let a = [at(x + chroma, y, 3), at(x, y, 3), at(x - chroma, y, 3)]
                .into_iter()
                .fold(0.0, f32::max);
            if a <= 0.0 {
                return [0.0; 4];
            }
            let css_y = y as f32 / s;
            let scan = (css_y * 2.0 + time * 3.0).sin() * 0.04;
            let noise = (random(
                (i % w) as f32 / w as f32 * 200.0,
                y as f32 / h as f32 * 400.0 + time,
            ) - 0.5)
                * 0.07;
            let lift = (scan + noise) * a;
            [r / a + lift, g / a + lift, b / a + lift, a].map(|c| c.clamp(0.0, 1.0))
        })
        .collect()
}

/// Samples of one cell or pixel as (coverage, average shade, the part most of them show).
fn blend(samples: &[(f32, Part)], of: usize) -> Option<(f32, f32, Part)> {
    let first = samples.first()?;
    let coverage = samples.len() as f32 / of as f32;
    let shade = samples.iter().map(|s| s.0).sum::<f32>() / samples.len() as f32;
    let z = samples.iter().filter(|s| s.1 == Part::Z).count();
    let part = if z * 2 >= samples.len() {
        Part::Z
    } else {
        first.1
    };
    Some((coverage, shade, part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logo_draws_both_parts_and_leaves_the_corners_empty() {
        let logo = Logo::new().unwrap();
        for tick in [0, 15, 40] {
            let frame = logo.render(tick, 40, 18);
            let text: Vec<String> = frame
                .iter()
                .map(|row| row.iter().map(|c| c.map_or(' ', |c| c.0)).collect())
                .collect();
            println!("{}\n", text.join("\n"));
        }
        let frame = logo.render(0, 40, 18);
        // Line art: the strokes, not the middle, are drawn.
        assert!(
            frame.iter().flatten().flatten().count() > 150,
            "too little drawn"
        );
        assert!(
            frame[0][0].is_none() && frame[17][39].is_none(),
            "corners should be empty"
        );
        assert!(
            frame
                .iter()
                .flatten()
                .flatten()
                .any(|c| c.2 == Part::Border)
        );
        assert!(frame.iter().flatten().flatten().any(|c| c.2 == Part::Z));
    }

    #[test]
    fn the_pixel_logo_is_glass_in_the_middle_and_clear_at_the_corners() {
        let (z, border) = ([0.8, 0.6, 1.0], [0.5, 0.7, 1.0]);
        let pixels = Logo::new()
            .unwrap()
            .glitched(0, (120, 120), (z, border), 1.0);
        assert_eq!(pixels[0][3], 0.0);
        assert_eq!(pixels[120 * 120 - 1][3], 0.0);
        let drawn = pixels.iter().filter(|p| p[3] > 0.0).count();
        assert!(drawn > 1000, "{drawn}");
        // The see-through border alone is 85% opaque.
        assert!(pixels.iter().any(|p| (p[3] - BORDER_OPACITY).abs() < 0.01));
        assert!(pixels.iter().any(|p| p[3] == 1.0));
    }

    #[test]
    fn the_glitch_splits_colours_sideways() {
        // One opaque white pixel in a row: red shows to its left, blue to its right.
        let mut base = vec![[0.0; 4]; 9];
        base[4] = [1.0; 4];
        let out = glitch(&base, 9, 1, 0.0, 0.4);
        assert!(out[4][3] > 0.0);
        let (left, right) = (out[3], out[5]);
        assert!(left[0] > 0.9 && left[2] < 0.1, "{left:?}");
        assert!(right[2] > 0.9 && right[0] < 0.1, "{right:?}");
    }
}
