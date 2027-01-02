//! Cover pictures for the builds: each kind gets one panel of the game's own splash picture
//! (xbs_splash.png), read from the game folder on this PC. VI Tools ships no picture of the game.
//! The backdrop behind the window is made here too: the cover in ice colors, seen through broken ice.
use std::fs;
use std::path::PathBuf;

use eframe::egui::{Color32, ColorImage};

use crate::builds::Kind;

const SPLASH: &str = "xbs_splash.png";
const SPLASH_SIZE: (u32, u32) = (1920, 1080);
/// About twice the size drawn in lists, in tiles and on the Play page: wgpu makes no mipmaps, so each has its own.
const MINI: (u32, u32) = (176, 99);
const SMALL: (u32, u32) = (320, 180);
const LARGE: (u32, u32) = (640, 360);
const BACK: (usize, usize) = (800, 450);
/// The window's own color, which the backdrop fades into.
pub const NIGHT: [u8; 3] = [7, 11, 22];

pub struct Cover {
    pub kind: Kind,
    pub mini: ColorImage,
    pub small: ColorImage,
    /// Fades out to the left.
    pub large: ColorImage,
    pub back: ColorImage,
}

/// x, y, width and height of a 16:9 cut inside one panel, clear of the logo.
fn panel(kind: Kind) -> (u32, u32, u32, u32) {
    match kind {
        Kind::LarpCity => (1524, 40, 359, 202),
        Kind::Vodka => (975, 38, 519, 292),
        Kind::VodkaContinued => (36, 520, 336, 189),
        Kind::Tequila => (394, 760, 375, 211),
        Kind::Kelvaroq => (842, 850, 316, 178),
        Kind::LarpMoreBetter => (36, 110, 336, 189),
        Kind::Coroq => (1243, 562, 256, 144),
        Kind::Darner => (405, 34, 533, 300),
        Kind::Suspect => (1524, 812, 359, 202),
        // Kelvaroq's: every panel has a build already.
        Kind::Cnf => (842, 850, 316, 178),
        Kind::Custom => (1524, 605, 359, 202),
    }
}

/// The covers of `kinds` from the first splash picture in `dirs` or one level below; none without one.
pub fn load(dirs: &[PathBuf], kinds: &[Kind]) -> Vec<Cover> {
    let below = dirs.iter().flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()));
    let Some(file) = dirs.iter().cloned().chain(below).map(|d| d.join(SPLASH)).find(|p| p.is_file()) else { return Vec::new() };
    let Some(img) = fs::read(file).ok().and_then(|b| image::load_from_memory_with_format(&b, image::ImageFormat::Png).ok()) else { return Vec::new() };
    if (img.width(), img.height()) != SPLASH_SIZE {
        return Vec::new();
    }
    let mut kinds = kinds.to_vec();
    kinds.dedup();
    kinds
        .into_iter()
        .map(|kind| {
            let (x, y, w, h) = panel(kind);
            let cut = img.crop_imm(x, y, w, h);
            let sized = |(w, h): (u32, u32)| {
                cut.resize_exact(w, h, image::imageops::FilterType::Lanczos3).to_rgba8()
            };
            let color = |i: &image::RgbaImage| ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw());
            let mut large = sized(LARGE);
            for (x, _, p) in large.enumerate_pixels_mut() {
                p[3] = (255.0 * smooth(x as f32 / (LARGE.0 as f32 * 0.55))) as u8;
            }
            let soft = image::imageops::blur(&image::imageops::grayscale(&sized((96, 54))), 3.0);
            let back = backdrop(|u, v| {
                // Between the four pixels around the point: the picture is far smaller than the backdrop.
                let (x, y) = (u.clamp(0.0, 1.0) * 94.99, v.clamp(0.0, 1.0) * 52.99);
                let at = |x: u32, y: u32| soft.get_pixel(x, y)[0] as f32 / 255.0;
                let (xi, yi, fx, fy) = (x as u32, y as u32, x.fract(), y.fract());
                let row = |y| at(xi, y) * (1.0 - fx) + at(xi + 1, y) * fx;
                row(yi) * (1.0 - fy) + row(yi + 1) * fy
            });
            Cover { kind, mini: color(&sized(MINI)), small: color(&sized(SMALL)), large: color(&large), back }
        })
        .collect()
}

/// The backdrop of pages without a build, and of builds without a cover: soft northern lights.
pub fn aurora() -> ColorImage {
    backdrop(|u, v| {
        let band = |at: f32, wide: f32| (-((v - at) / wide).powi(2)).exp();
        0.62 * band(0.22 + 0.12 * (u * 5.0 + 0.6).sin(), 0.17) + 0.38 * band(0.5 + 0.1 * (u * 7.0 + 2.0).cos(), 0.12) * u
    })
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `light` (0 to 1 at a place from 0 to 1) in ice colors behind flat shards, each of which shifts what is
/// behind it a little, with thin bright edges between them. Darker on the left, NIGHT at the bottom.
fn backdrop(light: impl Fn(f32, f32) -> f32) -> ColorImage {
    const COLORS: [(f32, [f32; 3]); 4] = [(0.0, [7.0, 12.0, 30.0]), (0.4, [24.0, 48.0, 124.0]), (0.7, [92.0, 86.0, 214.0]), (1.0, [128.0, 226.0, 255.0])];
    // The golden ratio spreads the shards evenly without a random generator.
    let shards: Vec<(f32, f32, f32)> = (0..16).map(|i| (((i as f32 * 0.618_034 + 0.13) % 1.0) * 1.78, (i as f32 + 0.5) / 16.0, (i as f32 * 0.381_966 * 7.0) % 1.0 - 0.5)).collect();
    let (w, h) = BACK;
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            // Slanted, so the edges run like cracks and not like tiles.
            let (sx, sy) = (u * 1.78 + v * 0.35, v - u * 0.25);
            let (mut near, mut next, mut turn) = (f32::MAX, f32::MAX, 0.0);
            for &(a, b, t) in &shards {
                let d = (sx - a).powi(2) + (sy - b).powi(2) * 1.6;
                if d < near {
                    (next, near, turn) = (near, d, t);
                } else if d < next {
                    next = d;
                }
            }
            let edge = (1.0 - (next.sqrt() - near.sqrt()) / 0.006).clamp(0.0, 1.0);
            let l = (light(u + turn * 0.14, v + turn * 0.1) + turn * 0.16 + edge * 0.16).clamp(0.0, 1.0);
            let i = COLORS.iter().rposition(|c| c.0 <= l).unwrap_or(0).min(COLORS.len() - 2);
            let ((a, from), (b, to)) = (COLORS[i], COLORS[i + 1]);
            let t = (l - a) / (b - a);
            let show = (1.0 - smooth((v - 0.15) / 0.85)) * (0.42 + 0.43 * u);
            let c = |n: usize| {
                let night = NIGHT[n] as f32;
                (night + (from[n] + (to[n] - from[n]) * t - night) * show).round().clamp(0.0, 255.0) as u8
            };
            px.push(Color32::from_rgb(c(0), c(1), c(2)));
        }
    }
    ColorImage::new([w, h], px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_ends_in_the_window_color() {
        let i = aurora();
        let [r, g, b] = NIGHT;
        assert!(i.pixels()[i.pixels().len() - BACK.0..].iter().all(|p| *p == Color32::from_rgb(r, g, b)));
        assert!(i.pixels().iter().any(|p| p.b() > 60), "and is not just that color");
    }

    #[test]
    fn panels_are_wide_and_inside_the_splash() {
        for k in [Kind::LarpCity, Kind::Vodka, Kind::VodkaContinued, Kind::Tequila, Kind::Kelvaroq, Kind::LarpMoreBetter, Kind::Coroq, Kind::Darner, Kind::Suspect, Kind::Cnf, Kind::Custom] {
            let (x, y, w, h) = panel(k);
            assert!(x + w <= SPLASH_SIZE.0 && y + h <= SPLASH_SIZE.1, "{}", k.name());
            assert!((w as f32 / h as f32 - 16.0 / 9.0).abs() < 0.02, "{}", k.name());
        }
    }
}
