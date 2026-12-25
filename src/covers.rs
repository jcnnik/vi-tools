//! Cover pictures for the builds: each kind gets one panel of the game's own splash picture
//! (xbs_splash.png), read from the game folder on this PC. VI Tools ships no picture of the game.
use std::fs;
use std::path::PathBuf;

use eframe::egui::ColorImage;

use crate::builds::Kind;

const SPLASH: &str = "xbs_splash.png";
const SPLASH_SIZE: (u32, u32) = (1920, 1080);
/// Twice the size drawn in the Library and on a build's page: wgpu makes no mipmaps, so each has its own.
const SMALL: (u32, u32) = (298, 168);
const LARGE: (u32, u32) = (426, 240);

pub struct Cover {
    pub kind: Kind,
    pub small: ColorImage,
    pub large: ColorImage,
}

/// x, y, width and height of a 16:9 cut inside one panel, clear of the logo.
fn panel(kind: Kind) -> (u32, u32, u32, u32) {
    match kind {
        Kind::LarpCity => (405, 34, 533, 300),
        Kind::Vodka => (975, 38, 519, 292),
        Kind::Tequila => (394, 760, 375, 211),
        Kind::Kelvaroq => (842, 850, 316, 178),
        Kind::LarpMoreBetter => (36, 110, 336, 189),
        Kind::Coroq => (1243, 562, 256, 144),
        Kind::Darner => (1524, 40, 359, 202),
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
                let i = cut.resize_exact(w, h, image::imageops::FilterType::Lanczos3).to_rgba8();
                ColorImage::from_rgba_unmultiplied([w as usize, h as usize], i.as_raw())
            };
            Cover { kind, small: sized(SMALL), large: sized(LARGE) }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panels_are_wide_and_inside_the_splash() {
        for k in [Kind::LarpCity, Kind::Vodka, Kind::Tequila, Kind::Kelvaroq, Kind::LarpMoreBetter, Kind::Coroq, Kind::Darner, Kind::Custom] {
            let (x, y, w, h) = panel(k);
            assert!(x + w <= SPLASH_SIZE.0 && y + h <= SPLASH_SIZE.1, "{}", k.name());
            assert!((w as f32 / h as f32 - 16.0 / 9.0).abs() < 0.02, "{}", k.name());
        }
    }
}
