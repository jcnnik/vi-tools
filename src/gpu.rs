//! The graphics cards Windows uses right now, through DXGI: names, vendor ids and dedicated memory.
//! Vendor ids instead of names, so a Ryzen iGPU ("Radeon") or an Intel iGPU does not count as a card.
use crate::install::Gpu;

pub const NVIDIA: u32 = 0x10DE;
pub const AMD: u32 = 0x1002;
pub const INTEL: u32 = 0x8086;
const GIB: u64 = 1 << 30;

#[derive(Clone, Debug)]
pub struct Adapter {
    pub name: String,
    pub vendor: u32,
    pub vram: u64,
}

impl Adapter {
    pub fn label(&self) -> String {
        format!("{} ({:.0} GB)", self.name, self.vram as f64 / GIB as f64)
    }
}

#[cfg(windows)]
pub fn adapters() -> Vec<Adapter> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    let mut out = Vec::new();
    // SAFETY: plain DXGI calls; every interface is released when it drops.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return out };
    for i in 0.. {
        let Ok(a) = (unsafe { factory.EnumAdapters1(i) }) else { break };
        let Ok(d) = (unsafe { a.GetDesc1() }) else { continue };
        if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
        let name = String::from_utf16_lossy(&d.Description[..end]).trim().to_string();
        let vram = d.DedicatedVideoMemory as u64;
        // A virtual display driver (MuMuPlayer, Parsec, ...) repeats its render card under a new LUID.
        // shortcut: two real cards of the same model also collapse into one entry; fine for a label.
        if out.iter().any(|o: &Adapter| o.name == name && o.vram == vram) {
            continue;
        }
        out.push(Adapter { name, vendor: d.VendorId, vram });
    }
    out
}

#[cfg(not(windows))]
pub fn adapters() -> Vec<Adapter> {
    // Debug builds only: a pretend card, to try the window elsewhere.
    #[cfg(debug_assertions)]
    if let Ok(v) = std::env::var("LARP_UPDATER_FAKE_NVIDIA") {
        let name = if v.len() > 3 { v } else { "NVIDIA GeForce RTX 5080".into() };
        return vec![Adapter { name, vendor: NVIDIA, vram: 10 * GIB }];
    }
    Vec::new()
}

/// Which release family fits: an NVIDIA card first, then a discrete AMD or Intel card (2 GB or
/// more of its own memory), then any AMD graphics.
pub fn classify(list: &[Adapter]) -> Option<Gpu> {
    let has = |vendor: u32, min: u64| list.iter().any(|a| a.vendor == vendor && a.vram >= min);
    if has(NVIDIA, 0) {
        Some(Gpu::Nvidia)
    } else if has(AMD, 2 * GIB) {
        Some(Gpu::Amd)
    } else if has(INTEL, 2 * GIB) {
        Some(Gpu::Arc)
    } else if has(AMD, 0) {
        Some(Gpu::Amd)
    } else {
        None
    }
}

/// The memory of the biggest NVIDIA card, for the heap size to recommend.
pub fn nvidia_vram(list: &[Adapter]) -> Option<u64> {
    list.iter().filter(|a| a.vendor == NVIDIA).map(|a| a.vram).max()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(vendor: u32, gb: u64) -> Adapter {
        Adapter { name: String::new(), vendor, vram: gb * GIB }
    }

    #[test]
    fn discrete_cards_win_over_integrated_ones() {
        assert_eq!(classify(&[a(AMD, 0), a(NVIDIA, 16)]), Some(Gpu::Nvidia));
        assert_eq!(classify(&[a(INTEL, 0), a(AMD, 16)]), Some(Gpu::Amd));
        assert_eq!(classify(&[a(INTEL, 0), a(INTEL, 8)]), Some(Gpu::Arc));
        assert_eq!(classify(&[a(AMD, 0)]), Some(Gpu::Amd));
        assert_eq!(classify(&[a(INTEL, 0)]), None);
    }
}
