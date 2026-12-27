//! Frame generation set up for the card in this PC, as LarpCity's FRAME-GENERATION.md describes it:
//!
//! - RTX 50: DLSS frame generation 2x to 6x as it is.
//! - RTX 40: DLSS 2x as it is; MFG Unlocker as bin\winmm.dll and Streamline for 3x to 6x, always installed, as on
//!   RTX 20/30 but without OptiScaler. larp's built-in unlocker left players at 2x. DLSS-G 310.7 or
//!   newer in bin\dlss.
//! - RTX 20/30: DLSS-G does not start there. OptiScaler answers in its place with Intel's XeSS
//!   frame generation, MFG Unlocker raises that past 2x, and larp hands frame generation to
//!   Streamline (`LARP_MFG_UNLOCKER=1`, `LARP_FG_BACKEND=streamline`). LarpCity ships none of these
//!   files, so they are downloaded from their own GitHub releases, each pinned by SHA-256.
//! - GTX, AMD, Intel: FSR frame generation (2x) or MVFG (up to 6x), built in.
//!
//! Every file this puts in bin\ is listed in .larp-updater\framegen.txt, and every file it would
//! replace is backed up first, so `remove` can take it all away again.
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::fgfix;
use crate::gpu::{Adapter, NVIDIA};
use crate::install::{fetch, sha256, sha256_file, STATE};
use crate::task::{Worker, R};

/// OptiScaler's release and the files of it larp needs, with the name each gets in bin\.
pub const OPTI_VERSION: &str = "0.9.5";
const OPTI_URL: &str = "https://github.com/optiscaler/OptiScaler/releases/download/v0.9.5/Optiscaler_0.9.5-final.20261116.7z";
const OPTI_SHA256: &str = "77e3ed76bed04e1fb32bacb5a72799ff172f3da22ed5231c0cf3e84fe6761662";
const OPTI_SIZE: u64 = 70_418_897;
const OPTI_FILES: [(&str, &str, &str); 5] = [
    ("OptiScaler.dll", "dxgi.dll", "e2300905b2b7e6e14c8c4b02c0c555c4582fafc92a2e36e117ce027b7e259d59"),
    ("OptiScaler.ini", "OptiScaler.ini", "4f3314dc1fc4ecad800b2ce99c2adf972eda3954504dc3a273487ddaab75924d"),
    ("libxess_fg.dll", "libxess_fg.dll", "ec5e0c65e075570c6ede72618bb666d0be0c2e10b2ea9762c0fe8cb8e375ab27"),
    ("libxell.dll", "libxell.dll", "d2030dcd694fda8f2ec7e044b13e6db8f0b56d4ba9113a5efad334e3f3ded8c7"),
    ("libxess.dll", "libxess.dll", "251659dd84a3e84de67c886a4186e01f3eca49b00641906fe38bb6b807e5d5b7"),
];
/// MFG Unlocker's release; its DLL goes in bin\ as winmm.dll.
pub const MFG_VERSION: &str = "1.7.3";
const MFG_URL: &str = "https://github.com/dashdogy/MFG-Unlocker/releases/download/v1.7.3/MFGUnlocker-v1.7.3.zip";
const MFG_SHA256: &str = "004a22747fd00aa0ea906b5d9a6f2f7ef35578631b7f3849da73cba811cd1222";
const MFG_SIZE: u64 = 5_365_303;
const MFG_DLL: (&str, &str, &str) = ("MFGUnlocker.dll", "winmm.dll", "ae31d1d40ad47c017e7a61c94b40ee828475ebc544bf4a84711c70b7fa46db7c");
/// DLSS-G that larp's built-in unlocker needs on RTX 40: older ones lack the multi-frame gate and
/// larp holds them at 2x ("update DLSS-G to 310.7+" in larp.exe).
const DLSSG_MIN: [u16; 2] = [310, 7];
const MANIFEST: &str = "framegen.txt";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Gen {
    Rtx50,
    Rtx40,
    /// RTX 20 and 30: the same route.
    Rtx2030,
    /// GTX and older NVIDIA cards.
    OlderNvidia,
    /// AMD or Intel.
    Other,
    Unknown,
}

impl Gen {
    pub const CHOICES: [Gen; 5] = [Gen::Rtx50, Gen::Rtx40, Gen::Rtx2030, Gen::OlderNvidia, Gen::Other];

    pub fn label(self) -> &'static str {
        match self {
            Gen::Rtx50 => "RTX 50",
            Gen::Rtx40 => "RTX 40",
            Gen::Rtx2030 => "RTX 20/30",
            Gen::OlderNvidia => "GTX",
            Gen::Other => "AMD / Intel",
            Gen::Unknown => "Unknown",
        }
    }

    /// The multipliers this card can reach through its route.
    pub fn multipliers(self) -> &'static [u8] {
        match self {
            Gen::Rtx50 | Gen::Rtx40 => &[2, 3, 4, 5, 6],
            // OptiScaler's InterpolationCount goes to 4 (5x); the docs advise starting at 2x.
            Gen::Rtx2030 => &[2, 3, 4],
            Gen::OlderNvidia | Gen::Other | Gen::Unknown => &[2, 3, 4, 5, 6],
        }
    }

    /// The F10 frame generator this route uses.
    fn generator(self) -> &'static str {
        match self {
            Gen::Rtx50 | Gen::Rtx40 | Gen::Rtx2030 => "dlss",
            Gen::OlderNvidia | Gen::Other | Gen::Unknown => "mvfg",
        }
    }

    fn upscaler(self) -> &'static str {
        match self {
            Gen::Rtx50 | Gen::Rtx40 | Gen::Rtx2030 => "dlss",
            Gen::OlderNvidia | Gen::Other | Gen::Unknown => "fsr",
        }
    }
}

/// The generation from an adapter name, as DXGI gives it.
pub fn generation_of(name: &str) -> Gen {
    let n = name.to_ascii_lowercase();
    if n.contains("blackwell") {
        return Gen::Rtx50;
    }
    if n.contains(" ada") {
        return Gen::Rtx40;
    }
    if n.contains("quadro rtx") {
        return Gen::Rtx2030;
    }
    // Workstation Ampere: "NVIDIA RTX A4000".
    if n.split_whitespace().any(|w| w.len() >= 4 && w.starts_with('a') && w[1..].chars().all(|c| c.is_ascii_digit())) && n.contains("rtx") {
        return Gen::Rtx2030;
    }
    if let Some(i) = n.find("rtx") {
        let digits: String = n[i + 3..].trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 4 {
            return match &digits[..2] {
                "50" | "60" => Gen::Rtx50,
                "40" => Gen::Rtx40,
                "20" | "30" => Gen::Rtx2030,
                _ => Gen::Unknown,
            };
        }
    }
    if n.contains("gtx") || n.contains("geforce") || n.contains("quadro") {
        return Gen::OlderNvidia;
    }
    Gen::Unknown
}

/// The generation of the card that counts: the NVIDIA card with the most memory, else AMD/Intel.
pub fn generation(adapters: &[Adapter]) -> Gen {
    match adapters.iter().filter(|a| a.vendor == NVIDIA).max_by_key(|a| a.vram) {
        Some(a) => generation_of(&a.name),
        None if adapters.is_empty() => Gen::Unknown,
        None => Gen::Other,
    }
}

/// One thing a route needs, and whether it is there.
#[derive(Clone, Debug)]
pub struct Need {
    pub what: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct MfgStatus {
    pub gen: Gen,
    pub needs: Vec<Need>,
    /// The F10 settings file exists (larp has started once).
    pub has_settings: bool,
    /// Files of the RTX 20/30 route that VI Tools put there.
    pub installed: Vec<String>,
}

impl MfgStatus {
    pub fn ready(&self) -> bool {
        self.needs.iter().all(|n| n.ok)
    }
}

fn bin(root: &Path) -> PathBuf {
    root.join("bin")
}

fn manifest(root: &Path) -> PathBuf {
    root.join(STATE).join(MANIFEST)
}

fn read_manifest(root: &Path) -> Vec<String> {
    fs::read_to_string(manifest(root)).map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()).unwrap_or_default()
}

/// The settings file larp keeps the F10 values in, if larp has started once.
fn settings_file(root: &Path) -> Option<PathBuf> {
    fgfix::data_files(root).into_iter().map(|d| d.join("settings.ini")).find(|p| p.is_file())
}

fn setting(root: &Path, key: &str) -> Option<String> {
    settings_file(root).and_then(|p| fgfix::read_text(&p)).and_then(|t| fgfix::ini_value(&t, key))
}

/// The version of a DLL from its resource, as (major, minor, build, patch).
#[cfg(windows)]
pub fn file_version(path: &Path) -> Option<[u16; 4]> {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
    let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: buffers sized as the API asks; the pointer VerQueryValueW returns points into `buf`.
    unsafe {
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut info: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let root: Vec<u16> = "\\\0".encode_utf16().collect();
        if VerQueryValueW(buf.as_ptr().cast(), root.as_ptr(), &mut info, &mut len) == 0 || info.is_null() {
            return None;
        }
        let f = &*(info as *const VS_FIXEDFILEINFO);
        Some([(f.dwFileVersionMS >> 16) as u16, f.dwFileVersionMS as u16, (f.dwFileVersionLS >> 16) as u16, f.dwFileVersionLS as u16])
    }
}

#[cfg(not(windows))]
pub fn file_version(_: &Path) -> Option<[u16; 4]> {
    None
}

/// The ProductVersion text of a program's version resource ("0.9.0-rc.4"), in its first language.
#[cfg(windows)]
pub fn product_version(path: &Path) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let file = wide(&path.to_string_lossy());
    // SAFETY: buffers sized as the API asks; the pointers VerQueryValueW returns point into `buf`.
    unsafe {
        let size = GetFileVersionInfoSizeW(file.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(file.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let (mut p, mut len): (*mut std::ffi::c_void, u32) = (std::ptr::null_mut(), 0);
        if VerQueryValueW(buf.as_ptr().cast(), wide("\\VarFileInfo\\Translation").as_ptr(), &mut p, &mut len) == 0 || len < 4 {
            return None;
        }
        let (lang, cp) = (*(p as *const u16), *(p as *const u16).add(1));
        let key = wide(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\ProductVersion"));
        if VerQueryValueW(buf.as_ptr().cast(), key.as_ptr(), &mut p, &mut len) == 0 || len == 0 {
            return None;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p as *const u16, len as usize));
        Some(s.trim_end_matches('\0').trim().to_string()).filter(|s| !s.is_empty())
    }
}

#[cfg(not(windows))]
pub fn product_version(_: &Path) -> Option<String> {
    None
}

/// What the OptiScaler.ini has to say for this route, by section.
const OPTI_INI: [(&str, &str, &str); 4] = [("Upscalers", "Dx12Upscaler", "dlss"), ("FrameGen", "Enabled", "true"), ("FrameGen", "FGInput", "dlssg"), ("FrameGen", "FGOutput", "xefg")];

/// The value of `key` in `[section]` of an ini file, lowercased.
pub fn ini_get(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for l in text.lines() {
        let t = l.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            inside = name.eq_ignore_ascii_case(section);
            continue;
        }
        if inside && !t.starts_with([';', '#']) {
            if let Some((k, v)) = t.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    return Some(v.trim().to_ascii_lowercase());
                }
            }
        }
    }
    None
}

/// `text` with `key` in `[section]` set to `value`: the first such line is replaced, keeping its
/// spacing around `=`; without one the key goes at the end of the section (made if missing).
pub fn ini_set(text: &str, section: &str, key: &str, value: &str) -> String {
    let nl = fgfix::newline(text);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut inside = false;
    let mut section_end = None;
    for i in 0..lines.len() {
        let t = lines[i].trim().to_string();
        if let Some(name) = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            if inside {
                section_end = Some(i);
                break;
            }
            inside = name.eq_ignore_ascii_case(section);
            if inside {
                section_end = Some(lines.len());
            }
            continue;
        }
        if inside && !t.starts_with([';', '#']) {
            if let Some((k, _)) = t.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    let spaced = lines[i].contains(" = ");
                    lines[i] = if spaced { format!("{} = {value}", k.trim()) } else { format!("{}={value}", k.trim()) };
                    return finish(lines, nl, text);
                }
            }
        }
    }
    let spaced = text.contains(" = ");
    let line = if spaced { format!("{key} = {value}") } else { format!("{key}={value}") };
    match section_end {
        Some(mut end) => {
            // After the section's last non-empty line.
            while end > 0 && lines[end - 1].trim().is_empty() {
                end -= 1;
            }
            lines.insert(end, line);
        }
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.push(line);
        }
    }
    finish(lines, nl, text)
}

fn finish(lines: Vec<String>, nl: &str, old: &str) -> String {
    let mut s = lines.join(nl);
    if old.ends_with('\n') || old.is_empty() {
        s.push_str(nl);
    }
    s
}

/// A DLL in bin\: the pinned one, another one with that name, or none.
fn dll_state(p: &Path, hash: &str) -> (bool, String) {
    if !p.is_file() {
        return (false, "missing".into());
    }
    if sha256_file(p).is_ok_and(|h| h == hash) {
        (true, "installed".into())
    } else {
        (true, "present (another version)".into())
    }
}

/// Streamline's DLLs and its nvngx_dlssg.dll copy in bin\streamline, file by file.
fn streamline_need(root: &Path) -> Need {
    let st = fgfix::status(root);
    let bad: Vec<&str> = st.files.iter().filter(|f| !f.1.good()).map(|f| f.0).collect();
    Need {
        what: format!("NVIDIA Streamline {} (bin\\streamline)", fgfix::SDK_VERSION),
        ok: bad.is_empty(),
        detail: if bad.is_empty() { "installed".into() } else { format!("missing or outdated: {}", bad.join(", ")) },
    }
}

/// What larp said about the MFG Unlocker at its last start (logs\play.log): the proof it runs, beyond
/// files and switches. None before a start with it.
fn last_start(root: &Path) -> Option<Need> {
    mfg_verdict(&String::from_utf8_lossy(&fs::read(root.join("logs").join("play.log")).ok()?))
}

fn mfg_verdict(log: &str) -> Option<Need> {
    // A failure anywhere wins: larp may say "active" before it checks DLSS-G's multi-frame gate.
    const BAD: [&str; 7] = ["held at", "holding", "rejected", "not loaded", "failed to load", "did not load", "not found"];
    const GOOD: [&str; 3] = ["patched", "loaded", "active"];
    let lines: Vec<&str> = log.lines().filter(|l| l.contains("MFG Unlocker")).collect();
    let pick = |words: &[&str]| lines.iter().find(|l| words.iter().any(|w| l.contains(w))).copied();
    let (ok, line) = match (pick(&BAD), pick(&GOOD)) {
        (Some(l), _) => (false, l),
        (None, Some(l)) => (true, l),
        (None, None) => return None,
    };
    // From "MFG Unlocker" (or "Built-in MFG Unlocker") to the log's colour codes or key=value fields.
    let at = line.find("Built-in MFG Unlocker").or_else(|| line.find("MFG Unlocker")).unwrap();
    let msg: String = line[at..].split('\u{1b}').next().unwrap_or_default().chars().take(140).collect();
    Some(Need { what: "MFG Unlocker at the last game start (play.log)".into(), ok, detail: msg.trim().to_string() })
}

pub fn status(root: &Path, gen: Gen) -> MfgStatus {
    let (scripts, _) = fgfix::scripts(root);
    let unlocker = scripts.effective("larp_mfg_unlocker", fgfix::menu_value(root, "mfg_unlocker")).map(|(v, _)| v);
    let backend = scripts.effective("larp_fg_backend", fgfix::menu_value(root, "fg_backend")).map(|(v, _)| v);
    let generator = scripts.effective("larp_frame_generator", setting(root, "frame_generator")).map(|(v, _)| v);
    let upscaler = scripts.effective("larp_upscaler", setting(root, "upscaler")).map(|(v, _)| v);
    let multiplier = scripts.effective("larp_frame_generation", setting(root, "frame_generation")).map(|(v, _)| v);
    let mut needs = Vec::new();
    let on = |v: &Option<String>| v.as_deref().is_some_and(|v| v == "1" || v == "on" || v == "true");
    // MFG Unlocker's DLL where larp looks for it, Streamline, larp's switches and what larp made of them.
    let unlocker_needs = |needs: &mut Vec<Need>| {
        let (ok, detail) = dll_state(&bin(root).join(MFG_DLL.1), MFG_DLL.2);
        let alt = ["bin\\mfg\\winmm.dll", "bin\\mfg\\MFGUnlocker.dll", "mfg\\winmm.dll", "mfg\\MFGUnlocker.dll"].into_iter().find(|p| root.join(p).is_file());
        let detail = match alt {
            Some(p) if !ok => format!("present as {p}"),
            _ => detail,
        };
        needs.push(Need { what: format!("MFG Unlocker {MFG_VERSION} (bin\\winmm.dll)"), ok: ok || alt.is_some(), detail });
        needs.push(streamline_need(root));
        needs.push(Need { what: "LARP_MFG_UNLOCKER = 1".into(), ok: on(&unlocker), detail: unlocker.clone().unwrap_or("not set".into()) });
        let sl = backend.as_deref().is_some_and(|b| b == "streamline" || b == "sl");
        needs.push(Need { what: "LARP_FG_BACKEND = streamline".into(), ok: sl, detail: backend.clone().unwrap_or("not set".into()) });
        needs.extend(last_start(root));
    };

    match gen {
        Gen::Rtx40 => {
            let dll = bin(root).join("dlss").join(fgfix::DLSSG);
            let ver = file_version(&dll);
            // Without the file larp has no DLSS frame generation; an unreadable version gets the benefit of the doubt.
            let ok = dll.is_file() && ver.is_none_or(|v| [v[0], v[1]] >= DLSSG_MIN);
            needs.push(Need {
                what: "DLSS-G 310.7 or newer".into(),
                ok,
                detail: match ver {
                    Some(v) => format!("{}.{}.{}", v[0], v[1], v[2]),
                    None if dll.is_file() => "bin\\dlss\\nvngx_dlssg.dll".into(),
                    None => "bin\\dlss\\nvngx_dlssg.dll missing: install the full package".into(),
                },
            });
            // Always, whatever the multiplier is now: switching to 3x in the game has to work at once.
            unlocker_needs(&mut needs);
        }
        Gen::Rtx2030 => {
            for (_, dst, hash) in OPTI_FILES.iter().filter(|f| f.0 != "OptiScaler.ini") {
                let (ok, detail) = dll_state(&bin(root).join(dst), hash);
                let what = if *dst == "dxgi.dll" { format!("OptiScaler {OPTI_VERSION} (dxgi.dll)") } else { (*dst).to_string() };
                needs.push(Need { what, ok, detail });
            }
            let ini = fgfix::read_text(&bin(root).join("OptiScaler.ini"));
            let ini_ok = ini.as_deref().is_some_and(|t| OPTI_INI.iter().all(|(s, k, v)| ini_get(t, s, k).as_deref() == Some(*v)));
            needs.push(Need {
                what: "OptiScaler.ini: DLSS-G in, XeFG out".into(),
                ok: ini_ok,
                detail: if ini.is_none() { "missing".into() } else if ini_ok { "set".into() } else { "not set for larp".into() },
            });
            unlocker_needs(&mut needs);
        }
        _ => {}
    }
    // The F10 values every route needs. larp's "default" for both is "DLSS where the card has it,
    // else FSR" (larp-game settings.rs): DLSS on RTX 40/50; on RTX 20/30 only the upscaler, since
    // DLSS-G does not start there, so OptiScaler's route has to name DLSS as the generator.
    let shown = |v: &Option<String>, dflt: &str| v.clone().unwrap_or(format!("default ({dflt})"));
    let (gen_ok, gen_what, gen_default) = match gen {
        Gen::Rtx50 | Gen::Rtx40 => (generator.as_deref().is_none_or(|g| g == "dlss"), "DLSS", "DLSS"),
        Gen::Rtx2030 => (generator.as_deref() == Some("dlss"), "DLSS (set, not default)", "FSR on this card"),
        _ => (generator.as_deref().is_none_or(|g| g != "dlss"), "MVFG or FSR", "FSR"),
    };
    needs.push(Need { what: format!("F10 frame generator: {gen_what}"), ok: gen_ok, detail: shown(&generator, gen_default) });
    let (up_ok, up_what, up_default) = match gen {
        Gen::Rtx50 | Gen::Rtx40 | Gen::Rtx2030 => (upscaler.as_deref().is_none_or(|u| u == "dlss"), "DLSS", "DLSS"),
        _ => (upscaler.as_deref() != Some("off"), "FSR or another upscaler", "FSR"),
    };
    needs.push(Need { what: format!("F10 upscaler: {up_what}"), ok: up_ok, detail: shown(&upscaler, up_default) });
    let mult_ok = multiplier.as_deref().is_some_and(|m| m != "off");
    needs.push(Need { what: "F10 frame generation on".into(), ok: mult_ok, detail: multiplier.clone().unwrap_or("default (off)".into()) });

    MfgStatus { gen, needs, has_settings: settings_file(root).is_some(), installed: read_manifest(root) }
}

/// larp.exe is running: Windows refuses to open it for writing (sharing violation).
pub fn game_running(root: &Path) -> bool {
    matches!(fs::OpenOptions::new().write(true).open(bin(root).join("larp.exe")), Err(e) if e.raw_os_error() == Some(32))
}

/// Copies a file that is about to be replaced into the backup folder of this run.
fn backup(root: &Path, rel: &str, dir: &Path) -> R<()> {
    let src = bin(root).join(rel);
    if src.is_file() {
        let dst = dir.join(rel);
        fs::create_dir_all(dst.parent().unwrap())?;
        fs::copy(&src, &dst)?;
    }
    Ok(())
}

fn backup_dir(root: &Path, what: &str) -> PathBuf {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    root.join(STATE).join("backup").join(format!("{what}-{t}"))
}

/// Sets up frame generation for `gen` at `mult`x. Returns what it did, in one line.
pub fn setup(root: &Path, gen: Gen, mult: u8, w: &Worker) -> R<String> {
    if game_running(root) {
        return Err("larp.exe is running: close the game first".into());
    }
    match gen {
        Gen::Rtx2030 => setup_unlocker(root, mult, true, w)?,
        Gen::Rtx40 => {
            let dll = bin(root).join("dlss").join(fgfix::DLSSG);
            if !dll.is_file() {
                return Err("bin\\dlss\\nvngx_dlssg.dll is missing: install the latest full package first".into());
            }
            if file_version(&dll).is_some_and(|v| [v[0], v[1]] < DLSSG_MIN) {
                return Err("bin\\dlss\\nvngx_dlssg.dll is older than 310.7: install the latest full package first".into());
            }
            // larp's built-in unlocker left RTX 40 players at 2x; MFG Unlocker itself gets past it. Installed
            // at 2x too, so that 3x and more can be switched on in the game later.
            setup_unlocker(root, mult, false, w)?;
        }
        _ => {}
    }
    set_settings(root, gen, mult, w)?;
    Ok(format!("{} set up for {mult}x. Start the game; frames are generated once a save is loaded.", gen.label()))
}

/// MFG Unlocker as winmm.dll, Streamline and larp's switches; on RTX 20/30 (`opti`) OptiScaler first.
fn setup_unlocker(root: &Path, mult: u8, opti: bool, w: &Worker) -> R<()> {
    // Checked first: failing at Streamline after step 2 left OptiScaler and the unlocker in bin\ with
    // nothing for them to answer, and larp's switches unset.
    fgfix::check_streamline_source(root)?;
    let b = bin(root);
    let back = backup_dir(root, "framegen");
    let mut installed = read_manifest(root);
    let mut note = |rel: &str| {
        if !installed.iter().any(|x| x.eq_ignore_ascii_case(rel)) {
            installed.push(rel.to_string());
        }
    };

    let tmp = std::env::temp_dir().join("vi-tools-framegen");
    fs::create_dir_all(&tmp)?;
    // 1. OptiScaler (RTX 20/30 only): the five files larp needs, out of its 7z.
    if !opti {
        w.log("[1/5] OptiScaler: not needed on this card.");
    } else {
        let need_opti = OPTI_FILES.iter().any(|(_, dst, hash)| *dst != "OptiScaler.ini" && !sha256_file(&b.join(dst)).is_ok_and(|h| h == *hash))
            || !b.join("OptiScaler.ini").is_file();
        if need_opti {
            let p = tmp.join(format!("optiscaler-{OPTI_VERSION}.7z"));
            w.log(format!("[1/5] Downloading OptiScaler {OPTI_VERSION} from GitHub (about 70 MB) ..."));
            fetch(OPTI_URL, &p, Some(OPTI_SHA256), OPTI_SIZE, &format!("OptiScaler {OPTI_VERSION}"), w)?;
            let files = extract_7z(&p, &OPTI_FILES.iter().map(|f| f.0).collect::<Vec<_>>())?;
            for (src, _, hash) in OPTI_FILES {
                let data = files.iter().find(|f| f.0 == src).map(|f| &f.1).ok_or(format!("{src} is not in the OptiScaler archive"))?;
                if sha256(data) != hash {
                    return Err(format!("{src} in the OptiScaler archive has the wrong checksum: nothing copied").into());
                }
            }
            for (src, dst, _) in OPTI_FILES {
                // The player's own OptiScaler.ini stays if there is one; only its frame generation keys change.
                if dst == "OptiScaler.ini" && b.join(dst).is_file() {
                    continue;
                }
                backup(root, dst, &back)?;
                fgfix::make_writable(&b.join(dst));
                let data = &files.iter().find(|f| f.0 == src).unwrap().1;
                fs::write(b.join(dst), data)?;
                note(dst);
                w.log(format!("      {dst}"));
            }
        } else {
            w.log(format!("[1/5] OptiScaler {OPTI_VERSION} is already there."));
        }
        let ini = b.join("OptiScaler.ini");
        let mut text = fgfix::read_text(&ini).unwrap_or_default();
        for (s, k, v) in OPTI_INI {
            text = ini_set(&text, s, k, v);
        }
        text = ini_set(&text, "XeFG", "InterpolationCount", &(mult.clamp(2, 5) - 1).to_string());
        // A forced DLSS preset makes surfaces shimmer (FRAME-GENERATION.md, known issues).
        if ini_get(&text, "DLSS", "RenderPresetOverride").is_some_and(|v| v == "true") {
            text = ini_set(&text, "DLSS", "RenderPresetOverride", "auto");
        }
        fgfix::make_writable(&ini);
        fs::write(&ini, text)?;
        w.log(format!("      OptiScaler.ini: DLSS-G in, XeFG out, {mult}x"));
    }

    // 2. MFG Unlocker as winmm.dll.
    let (src, dst, hash) = MFG_DLL;
    if sha256_file(&b.join(dst)).is_ok_and(|h| h == hash) {
        w.log(format!("[2/5] MFG Unlocker {MFG_VERSION} is already there."));
    } else {
        let p = tmp.join(format!("mfg-unlocker-{MFG_VERSION}.zip"));
        w.log(format!("[2/5] Downloading MFG Unlocker {MFG_VERSION} from GitHub (about 5 MB) ..."));
        fetch(MFG_URL, &p, Some(MFG_SHA256), MFG_SIZE, &format!("MFG Unlocker {MFG_VERSION}"), w)?;
        let mut zip = zip::ZipArchive::new(File::open(&p)?)?;
        let mut data = Vec::new();
        zip.by_name(src)?.read_to_end(&mut data)?;
        if sha256(&data) != hash {
            return Err(format!("{src} has the wrong checksum: nothing copied").into());
        }
        backup(root, dst, &back)?;
        fgfix::make_writable(&b.join(dst));
        fs::write(b.join(dst), data)?;
        note(dst);
        w.log(format!("      {dst}"));
    }
    // MFG Unlocker opens its menu by itself at the first start until this key says it was shown
    // (overlay_platform.cpp). larp's F10 sets the multiplier, so the menu is not needed; Backspace opens it.
    let ui = b.join("RTX40MFG-UI.ini");
    match if ui.is_file() { fgfix::read_text(&ui) } else { Some(String::new()) } {
        // Not UTF-8 (Windows may write ini files as UTF-16): left alone, rewriting it would lose its settings.
        None => w.warn("      RTX40MFG-UI.ini could not be read: the menu may open once by itself (Backspace closes it)."),
        Some(text) => {
            if let Some(new) = menu_shown(&text) {
                fgfix::make_writable(&ui);
                fs::write(&ui, new)?;
                w.log("      RTX40MFG-UI.ini: the menu no longer opens by itself (Backspace opens it)");
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(root.join(STATE))?;
    fs::write(manifest(root), installed.join("\r\n") + "\r\n")?;

    // 3. Streamline: larp hands frame generation to it when MFG Unlocker is there.
    w.log("[3/5] NVIDIA Streamline ...");
    fgfix::ensure_streamline(root, w)?;

    // 4. Tell larp to use them.
    fgfix::set_var(root, "LARP_MFG_UNLOCKER", Some("1"))?;
    fgfix::set_var(root, "LARP_FG_BACKEND", Some("streamline"))?;
    w.log("[4/5] LARP_MFG_UNLOCKER = 1, LARP_FG_BACKEND = streamline");
    if back.is_dir() {
        w.log(format!("      Replaced files backed up to {}", back.display()));
    }
    Ok(())
}

/// RTX40MFG-UI.ini with [Overlay] FirstLaunchMenuShown=1 and its other settings kept; None when it already says so.
fn menu_shown(old: &str) -> Option<String> {
    if ini_get(old, "Overlay", "FirstLaunchMenuShown").as_deref() == Some("1") {
        return None;
    }
    Some(if old.trim().is_empty() { "[Overlay]\r\nFirstLaunchMenuShown=1\r\n".into() } else { ini_set(old, "Overlay", "FirstLaunchMenuShown", "1") })
}

/// The F10 values of the route, in larp's settings.ini; nothing if larp has not started yet.
fn set_settings(root: &Path, gen: Gen, mult: u8, w: &Worker) -> R<()> {
    let Some(p) = settings_file(root) else {
        w.warn("[5/5] No settings.ini yet: start the game once, then set the F10 values here or in the game.");
        return Ok(());
    };
    let text = fs::read_to_string(&p)?;
    let bom = text.starts_with('\u{feff}');
    let mut t = text.trim_start_matches('\u{feff}').to_string();
    t = ini_set(&t, "picture", "upscaler", gen.upscaler());
    t = ini_set(&t, "picture", "frame_generator", gen.generator());
    t = ini_set(&t, "picture", "frame_generation", &format!("{mult}x"));
    if matches!(gen, Gen::Rtx50 | Gen::Rtx40 | Gen::Rtx2030) {
        t = ini_set(&t, "picture", "reflex", "on");
    }
    fs::write(&p, if bom { format!("\u{feff}{t}") } else { t })?;
    w.log(format!("[5/5] F10: upscaler {}, frame generator {}, {mult}x", gen.upscaler(), gen.generator()));
    Ok(())
}

/// Takes the RTX 20/30 route away again: its files go to a backup folder, larp's switches are reset.
pub fn remove(root: &Path) -> R<String> {
    if game_running(root) {
        return Err("larp.exe is running: close the game first".into());
    }
    let back = backup_dir(root, "framegen-removed");
    let mut moved = 0;
    for rel in read_manifest(root) {
        let p = bin(root).join(&rel);
        if p.is_file() {
            backup(root, &rel, &back)?;
            fgfix::make_writable(&p);
            fs::remove_file(&p)?;
            moved += 1;
        }
    }
    let _ = fs::remove_file(manifest(root));
    fgfix::set_var(root, "LARP_MFG_UNLOCKER", None)?;
    fgfix::set_var(root, "LARP_FG_BACKEND", None)?;
    Ok(format!("Removed {moved} files (kept in {}) and reset LARP_MFG_UNLOCKER and LARP_FG_BACKEND. bin\\streamline stays.", back.display()))
}

/// The named files out of a 7z archive.
fn extract_7z(path: &Path, names: &[&str]) -> R<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut r = sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::empty()).map_err(|e| e.to_string())?;
    r.for_each_entries(|e, rd| {
        let name = e.name().replace('\\', "/");
        if names.contains(&name.as_str()) {
            let mut buf = Vec::new();
            std::io::copy(rd, &mut buf)?;
            out.push((name, buf));
        } else {
            // Solid archive: the stream has to be read through anyway.
            std::io::copy(rd, &mut std::io::sink())?;
        }
        Ok(true)
    })
    .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_product_version() {
        // build.rs puts the package version into every binary's resource, this test's too.
        assert_eq!(product_version(&std::env::current_exe().unwrap()).as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(product_version(Path::new("C:/no/such/file.exe")), None);
    }

    #[test]
    fn reads_the_generation_from_the_name() {
        assert_eq!(generation_of("NVIDIA GeForce RTX 5080"), Gen::Rtx50);
        assert_eq!(generation_of("NVIDIA GeForce RTX 4070"), Gen::Rtx40);
        assert_eq!(generation_of("NVIDIA GeForce RTX 4060 Laptop GPU"), Gen::Rtx40);
        assert_eq!(generation_of("NVIDIA GeForce RTX 3080 Ti"), Gen::Rtx2030);
        assert_eq!(generation_of("NVIDIA GeForce RTX 2060 SUPER"), Gen::Rtx2030);
        assert_eq!(generation_of("NVIDIA RTX A4000"), Gen::Rtx2030);
        assert_eq!(generation_of("NVIDIA RTX 4000 Ada Generation"), Gen::Rtx40);
        assert_eq!(generation_of("NVIDIA RTX PRO 6000 Blackwell Workstation Edition"), Gen::Rtx50);
        assert_eq!(generation_of("Quadro RTX 5000"), Gen::Rtx2030);
        assert_eq!(generation_of("NVIDIA GeForce GTX 1080 Ti"), Gen::OlderNvidia);
        assert_eq!(generation_of("AMD Radeon RX 7900 XTX"), Gen::Unknown);
    }

    #[test]
    fn sets_ini_keys_by_section() {
        let ini = "[Upscalers]\r\n; comment\r\nDx12Upscaler=auto\r\n\r\n[FrameGen]\r\nEnabled=auto\r\n\r\n[XeFG]\r\n";
        let t = ini_set(ini, "Upscalers", "Dx12Upscaler", "dlss");
        assert_eq!(ini_get(&t, "Upscalers", "Dx12Upscaler").as_deref(), Some("dlss"));
        let t = ini_set(&t, "FrameGen", "FGInput", "dlssg");
        assert!(t.contains("Enabled=auto\r\nFGInput=dlssg\r\n\r\n[XeFG]"));
        let t = ini_set(&t, "XeFG", "InterpolationCount", "1");
        assert_eq!(ini_get(&t, "XeFG", "InterpolationCount").as_deref(), Some("1"));
        assert_eq!(ini_get(&t, "FrameGen", "Dx12Upscaler"), None);
        let s = ini_set("[picture]\nupscaler = default\nframe_generation = off\n\n[untested]\nx = 1\n", "picture", "frame_generation", "2x");
        assert!(s.contains("frame_generation = 2x") && s.ends_with("x = 1\n"));
        let s = ini_set("[picture]\nupscaler = default\n", "picture", "reflex", "on");
        assert!(s.ends_with("upscaler = default\nreflex = on\n"));
    }

    #[test]
    fn marks_mfg_menu_as_shown() {
        assert_eq!(menu_shown("").as_deref(), Some("[Overlay]\r\nFirstLaunchMenuShown=1\r\n"));
        let mine = "[Overlay]\r\nToggleKey=119\r\nLanguage=de\r\n\r\n[Compatibility]\r\nRtx30FlipMetering=1\r\n";
        let t = menu_shown(mine).unwrap();
        assert!(t.contains("ToggleKey=119\r\nLanguage=de\r\nFirstLaunchMenuShown=1\r\n") && t.ends_with("[Compatibility]\r\nRtx30FlipMetering=1\r\n"), "{t}");
        assert_eq!(menu_shown(&t), None);
        let off = menu_shown("[Overlay]\r\nFirstLaunchMenuShown=0\r\n").unwrap();
        assert_eq!(off, "[Overlay]\r\nFirstLaunchMenuShown=1\r\n");
    }

    #[test]
    fn reads_larps_verdict_from_play_log() {
        let line = |m: &str| format!("\u{1b}[2m2026-12-10T10:00:00Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \u{1b}[2mlarp_gpu::mods\u{1b}[0m\u{1b}[2m:\u{1b}[0m {m}\n");
        let ok = line("Built-in MFG Unlocker active (Ada).") + &line("MFG Unlocker: Ada ngx_mfg_gate patched");
        let v = mfg_verdict(&ok).unwrap();
        assert!(v.ok && v.detail == "Built-in MFG Unlocker active (Ada).", "{}", v.detail);
        let held = line("Built-in MFG Unlocker active (Ada).") + &line("MFG Unlocker: nvngx_dlssg lacks multi-frame gate; holding Ada at 2x");
        let v = mfg_verdict(&held).unwrap();
        assert!(!v.ok && v.detail.ends_with("holding Ada at 2x"), "{}", v.detail);
        let gone = line("MFG Unlocker: its winmm.dll was not found (looked for: bin\\winmm.dll)");
        assert!(!mfg_verdict(&gone).unwrap().ok);
        let warn_only = line("MFG Unlocker (external): on RTX 20/30 the unlocker's NGX detours often make larp's DLSS upscaler fail with 0xBAD00004");
        assert!(mfg_verdict(&warn_only).is_none());
        assert!(mfg_verdict(&line("frame generation by DLSS available")).is_none());
    }

    #[test]
    fn rtx40_without_dlssg_is_not_ready() {
        let root = std::env::temp_dir().join(format!("vi-tools-test-{}", std::process::id()));
        fs::create_dir_all(root.join("bin").join("dlss")).unwrap();
        fs::create_dir_all(root.join("data").join("7952987A")).unwrap();
        fs::write(root.join("data").join("7952987A").join("settings.ini"), "[picture]\nframe_generation = 2x\n").unwrap();
        let needs = status(&root, Gen::Rtx40).needs;
        // Even at 2x the unlocker's DLL has to be in the folder, so that 3x works when it is picked in the game.
        assert!(needs.iter().any(|n| n.what.starts_with("MFG Unlocker") && n.what.contains("winmm.dll") && !n.ok && n.detail == "missing"));
        assert!(needs.iter().any(|n| n.what.starts_with("NVIDIA Streamline") && !n.ok));
        let need = needs.into_iter().find(|n| n.what.starts_with("DLSS-G")).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let res = setup(&root, Gen::Rtx40, 4, &Worker::new(tx, eframe::egui::Context::default()));
        let _ = fs::remove_dir_all(&root);
        assert!(!need.ok && need.detail.contains("missing"));
        assert!(res.is_err_and(|e| e.to_string().contains("missing")));
    }

    #[test]
    fn rtx2030_without_dlssg_writes_nothing() {
        let root = std::env::temp_dir().join(format!("vi-tools-test-2030-{}", std::process::id()));
        fs::create_dir_all(root.join("bin").join("dlss")).unwrap();
        fs::write(root.join("bin").join("larp.exe"), "").unwrap();
        fs::write(root.join("bin").join("launch.ps1"), "").unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let res = setup(&root, Gen::Rtx2030, 2, &Worker::new(tx, eframe::egui::Context::default()));
        let files = fs::read_dir(root.join("bin")).unwrap().count();
        let _ = fs::remove_dir_all(&root);
        assert!(res.is_err_and(|e| e.to_string().contains("nvngx_dlssg.dll")));
        assert_eq!(files, 3, "only larp.exe, launch.ps1 and dlss\\ in bin");
    }
}
