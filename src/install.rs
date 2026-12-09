//! Releases of larpcity/larp for this PC's graphics card, and installing the chosen UPDATE or FULL zip
//! in place. Saves, cache and settings are never touched, every replaced file is backed up, and
//! scripts you changed yourself are merged with the new version.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::task::{Throttle, Worker, R};

pub const REPO: &str = "larpcity/larp";
pub const UA: &str = concat!("vi-tools/", env!("CARGO_PKG_VERSION"));
/// Where installed zips and backups are kept. The name predates VI Tools and stays for existing folders.
pub const STATE: &str = ".larp-updater";
pub const GAME_EXE: &str = "game_scarlett_master.exe";

#[derive(Deserialize, Clone)]
pub struct Release {
    pub tag_name: String,
    pub name: Option<String>,
    pub prerelease: bool,
    pub draft: bool,
    pub published_at: Option<String>,
    pub body: Option<String>,
    pub assets: Vec<Asset>,
}

#[derive(Deserialize, Clone)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
    pub digest: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Gpu {
    Nvidia,
    Amd,
    Arc,
}

impl Gpu {
    pub const ALL: [Gpu; 3] = [Gpu::Nvidia, Gpu::Amd, Gpu::Arc];

    pub fn label(self) -> &'static str {
        match self {
            Gpu::Nvidia => "NVIDIA",
            Gpu::Amd => "AMD Radeon",
            Gpu::Arc => "Intel Arc",
        }
    }
}

/// GPU and FULL (true) or UPDATE (false) from an asset name such as larp-v1.3.0-amd-windows-amd-FULL.zip.
/// Linux and other assets give None.
pub fn asset_kind(name: &str) -> Option<(Gpu, bool)> {
    let (stem, full) = match (name.strip_suffix("-FULL.zip"), name.strip_suffix("-UPDATE.zip")) {
        (Some(s), _) => (s, true),
        (_, Some(s)) => (s, false),
        _ => return None,
    };
    let gpu = if stem.ends_with("-windows-amd") {
        Gpu::Amd
    } else if stem.ends_with("-windows-arc") {
        Gpu::Arc
    } else if stem.ends_with("-windows-nvidia") || stem.ends_with("-windows") {
        Gpu::Nvidia
    } else {
        return None;
    };
    Some((gpu, full))
}

pub fn asset(r: &Release, gpu: Gpu, full: bool) -> Option<&Asset> {
    r.assets.iter().find(|a| asset_kind(&a.name) == Some((gpu, full)))
}

/// The version tag in BUILD.txt's first line, as "LarpCity v1.3.0-rc.1 - Windows NVIDIA ...".
pub fn parse_tag(line: &str) -> Option<String> {
    line.split_whitespace()
        .find(|w| w.starts_with('v') && w[1..].starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_string)
}

/// The tag in BUILD.txt, or in TEST-BUILD.txt when that one is newer: test build zips carry only
/// larp.exe and TEST-BUILD.txt, so BUILD.txt still names the release they went on top of.
pub fn installed_tag(root: &Path) -> Option<String> {
    let (b, t) = (root.join("BUILD.txt"), root.join("TEST-BUILD.txt"));
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    let file = if modified(&t) > modified(&b) { t } else { b };
    fs::read_to_string(file).ok().and_then(|s| parse_tag(s.trim_start_matches('\u{feff}').lines().next()?))
}

/// Files and folders that belong to the player: kept when they exist, whatever the zip has.
fn is_protected(rel: &str) -> bool {
    ["data/", "cache/", "logs/", "mods/", "mfg/", ".larp-updater/"].iter().any(|p| rel.starts_with(p))
        || ["game-dir.txt", "options.ini", "controls.ini", "user.ps1", "user.env"].contains(&rel)
}

/// Text files players edit by hand; these are merged instead of overwritten.
fn is_script(rel: &str) -> bool {
    [".ps1", ".cmd", ".bat"].iter().any(|e| rel.to_ascii_lowercase().ends_with(e))
}

pub fn is_larp_folder(d: &Path) -> bool {
    d.join("bin").join("larp.exe").is_file()
}

/// The Larp folder: a folder given as argument, the exe's folder or the working folder.
pub fn find_root(args: &[String]) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = args.iter().map(PathBuf::from).collect();
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        candidates.push(d);
    }
    if let Ok(d) = std::env::current_dir() {
        candidates.push(d);
    }
    candidates.into_iter().find(|d| is_larp_folder(d))
}

/// The HTTP client for every download: Mozilla's root certificates and the system's together, so
/// it works on a fresh Windows (which loads some roots only on demand) and behind a proxy or an
/// antivirus that inspects TLS (whose root is only in the system store).
pub fn agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    // ring, as ureq itself uses; aws-lc-rs would need a C toolchain to build.
    #[allow(deprecated)]
    AGENT.get_or_init(|| {
        let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        let tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        ureq::AgentBuilder::new().tls_config(std::sync::Arc::new(tls)).build()
    })
}

pub fn fetch_releases() -> R<Vec<Release>> {
    // Debug builds only: releases from a file, to try the window without GitHub.
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("LARP_UPDATER_RELEASES") {
        return Ok(serde_json::from_slice(&fs::read(p)?)?);
    }
    let mut all = Vec::new();
    for page in 1.. {
        let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=100&page={page}");
        let v: Vec<Release> =
            agent().get(&url).set("User-Agent", UA).set("Accept", "application/vnd.github+json").call()?.into_json()?;
        let n = v.len();
        all.extend(v);
        if n < 100 {
            break;
        }
    }
    all.sort_by(|a, b| b.published_at.cmp(&a.published_at));
    Ok(all)
}

pub fn sha256_file(p: &Path) -> R<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut File::open(p)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}

pub fn sha256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// Downloads url into dest unless a file with the wanted SHA-256 is already there, and checks it.
pub fn fetch(url: &str, dest: &Path, want: Option<&str>, size: u64, label: &str, w: &Worker) -> R<()> {
    let want = want.map(str::to_lowercase);
    if dest.is_file() && want.as_deref().is_some_and(|x| sha256_file(dest).is_ok_and(|h| h == x)) {
        w.log(format!("{label}: already downloaded."));
        return Ok(());
    }
    let tmp = dest.with_extension("part");
    let resp = agent().get(url).set("User-Agent", UA).call()?;
    let total = resp.header("Content-Length").and_then(|s| s.parse().ok()).unwrap_or(size);
    let mut reader = resp.into_reader();
    let mut out = File::create(&tmp)?;
    let mut h = Sha256::new();
    let (mut buf, mut done, mut tick) = (vec![0u8; 1 << 16], 0u64, Throttle::new());
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        h.update(&buf[..n]);
        done += n as u64;
        if tick.due() {
            w.progress(label, done, total);
        }
    }
    w.progress(label, done, total.max(done));
    drop(out);
    let got = format!("{:x}", h.finalize());
    match want {
        Some(x) if x != got => {
            let _ = fs::remove_file(&tmp);
            return Err(format!("Wrong checksum for {label} (expected {x}, got {got})").into());
        }
        Some(_) => w.ok(format!("{label}: SHA-256 verified.")),
        None => w.warn(format!("{label}: no checksum published, not verified.")),
    }
    fs::rename(&tmp, dest)?;
    Ok(())
}

fn download(a: &Asset, dest: &Path, w: &Worker) -> R<()> {
    let want = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:"));
    fetch(&a.browser_download_url, dest, want, a.size, &a.name, w)
}

/// The zip of the installed version, opened on first use: tells which files the player changed.
struct Base<'a> {
    asset: Option<&'a Asset>,
    dir: PathBuf,
    zip: Option<Option<ZipArchive<File>>>,
    w: &'a Worker,
}

impl Base<'_> {
    fn get(&mut self, rel: &str) -> Option<Vec<u8>> {
        if self.zip.is_none() {
            let w = self.w;
            self.zip = Some(self.asset.and_then(|a| {
                let p = self.dir.join(&a.name);
                w.log(format!("Downloading the installed version to compare ({}) ...", a.name));
                match download(a, &p, w).and_then(|_| Ok(ZipArchive::new(File::open(&p)?)?)) {
                    Ok(z) => Some(z),
                    Err(e) => {
                        w.warn(format!("Cannot compare: {e}"));
                        None
                    }
                }
            }));
        }
        let mut e = self.zip.as_mut()?.as_mut()?.by_name(&format!("Larp/{rel}")).ok()?;
        let mut v = Vec::new();
        e.read_to_end(&mut v).ok()?;
        Some(v)
    }
}

/// Without the runtime folders only FULL gives a working install.
pub fn full_by_default(root: &Path) -> bool {
    !root.join("bin").join("dlss").is_dir()
}

/// Installs `rel` (its FULL zip if `full`) into root. `installed` is the tag in BUILD.txt.
pub fn install(root: &Path, all: &[Release], rel: &Release, gpu: Gpu, installed: Option<&str>, full: bool, w: &Worker) -> R<String> {
    let new_asset = asset(rel, gpu, full).ok_or("this package does not exist for this graphics card")?;

    // A running exe cannot be opened for writing on Windows (error 32, sharing violation).
    if let Err(e) = fs::OpenOptions::new().write(true).open(root.join("bin").join("larp.exe")) {
        if e.raw_os_error() == Some(32) {
            return Err("larp.exe is still running: close the game first".into());
        }
    }

    let state = root.join(STATE);
    fs::create_dir_all(&state)?;
    let zip_path = state.join(&new_asset.name);
    download(new_asset, &zip_path, w)?;

    // Prefer whichever zip of the installed version is still cached.
    let base_asset = installed.and_then(|t| all.iter().find(|r| r.tag_name == t)).and_then(|r| {
        let (u, f) = (asset(r, gpu, false), asset(r, gpu, true));
        if f.is_some_and(|f| state.join(&f.name).is_file()) {
            f
        } else {
            u.or(f)
        }
    });
    let mut base = Base { asset: base_asset, dir: state.clone(), zip: None, w };

    let from = installed.unwrap_or("unknown");
    let mut backup = state.join("backup").join(format!("{from}_to_{}", rel.tag_name));
    for n in 2.. {
        if !backup.exists() {
            break;
        }
        backup = state.join("backup").join(format!("{from}_to_{}_{n}", rel.tag_name));
    }
    w.log(format!("Unpacking {} ...", new_asset.name));
    let s = apply(root, &zip_path, &mut base, &backup, w)?;

    // Keep only the installed zip: it is the comparison for the next update.
    for e in fs::read_dir(&state)?.flatten() {
        let p = e.path();
        if p.is_file() && p != zip_path {
            let _ = fs::remove_file(p);
        }
    }

    w.ok(format!("{} installed: {} added, {} replaced, {} outdated removed.", rel.tag_name, s.added, s.replaced, s.removed));
    for m in &s.merged {
        w.ok(format!("Merged {m}: your changes are kept in the new version"));
    }
    for k in &s.kept {
        w.log(format!("Kept {k}"));
    }
    if !s.moved.is_empty() {
        w.ok("Your own lines from bin\\launch.ps1 are now in user.ps1, where updates leave them alone:");
        for m in &s.moved {
            w.log(format!("  {m}"));
        }
    }
    if backup.exists() {
        w.log(format!("Backup of the replaced files: {}", backup.display()));
    }
    if let Ok(b) = fs::read_to_string(root.join("BUILD.txt")) {
        if let Some(l) = b.lines().find(|l| l.starts_with("Shader Cache Impact")) {
            w.warn(l.to_string());
        }
    }
    Ok(format!("{} installed", rel.tag_name))
}

#[derive(Default)]
struct Summary {
    added: usize,
    replaced: usize,
    removed: usize,
    merged: Vec<String>,
    kept: Vec<String>,
    /// Own launch.ps1 lines moved into user.ps1.
    moved: Vec<String>,
}

/// Writes the zip's Larp\ files into root. A file both you and the new version changed that could
/// not be merged is asked about in the window.
fn apply(root: &Path, zip_path: &Path, base: &mut Base, backup: &Path, w: &Worker) -> R<Summary> {
    let save = |rel: &str| -> R<()> {
        let dst = backup.join(rel);
        fs::create_dir_all(dst.parent().unwrap())?;
        fs::copy(root.join(rel), dst)?;
        Ok(())
    };
    let write = |rel: &str, data: &[u8]| -> R<()> {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap())?;
        Ok(fs::write(p, data)?)
    };

    let mut zip = ZipArchive::new(File::open(zip_path)?)?;
    let mut s = Summary::default();
    let mut seen = HashSet::new();
    let mut tick = Throttle::new();
    let count = zip.len() as u64;
    for idx in 0..zip.len() {
        if tick.due() {
            w.progress("Files", idx as u64, count);
        }
        let (rel, new) = {
            let mut e = zip.by_index(idx)?;
            // enclosed_name rejects ../ and absolute paths in the zip.
            let Some(p) = e.enclosed_name() else { continue };
            let Ok(r) = p.strip_prefix("Larp") else { continue }; // INSTALL-UPDATE.txt and such
            if e.is_dir() {
                continue;
            }
            let mut v = Vec::new();
            e.read_to_end(&mut v)?;
            (r.to_string_lossy().replace('\\', "/"), v)
        };
        seen.insert(rel.clone());
        let Ok(local) = fs::read(root.join(&rel)) else {
            write(&rel, &new)?;
            s.added += 1;
            continue;
        };
        if local == new {
            continue;
        }
        if is_protected(&rel) {
            s.kept.push(format!("{rel} (yours)"));
            continue;
        }
        // From v1.3.1 on launch.ps1 runs user.ps1 and every update replaces it: the player's own
        // LARP_* lines move into user.ps1 instead of being merged into the new launch.ps1.
        if rel == "bin/launch.ps1" {
            if let (Ok(l), Ok(n)) = (std::str::from_utf8(&local), std::str::from_utf8(&new)) {
                let (l, n) = (l.trim_start_matches('\u{feff}'), n.trim_start_matches('\u{feff}'));
                if crate::fgfix::reads_user_ps1(n) && !crate::fgfix::reads_user_ps1(l) {
                    let mine = crate::fgfix::own_launch_lines(l, n);
                    s.moved = crate::fgfix::append_user_lines(root, &mine)?;
                    save(&rel)?;
                    write(&rel, &new)?;
                    s.replaced += 1;
                    continue;
                }
            }
        }
        let b = base.get(&rel);
        // Without a base only scripts count as possibly changed by hand; the rest is the package's.
        let changed_by_you = b.as_ref().map_or(is_script(&rel), |b| *b != local);
        if !changed_by_you {
            save(&rel)?;
            write(&rel, &new)?;
            s.replaced += 1;
            continue;
        }
        if b.as_ref() == Some(&new) {
            s.kept.push(format!("{rel} (your change; the new version does not touch it)"));
            continue;
        }
        if is_script(&rel) {
            if let (Some(Ok(b)), Ok(l), Ok(n)) = (b.clone().map(String::from_utf8), std::str::from_utf8(&local), std::str::from_utf8(&new)) {
                if let Ok(m) = diffy::merge(&b, l, n) {
                    save(&rel)?;
                    write(&rel, m.as_bytes())?;
                    s.merged.push(rel);
                    continue;
                }
            }
        }
        if w.ask(&rel, b.is_some()) {
            save(&rel)?;
            write(&rel, &new)?;
            s.replaced += 1;
        } else {
            s.kept.push(format!("{rel} (you kept yours)"));
        }
    }

    // bin\shader-replace belongs to the package: a leftover replacement from an older version would
    // replace a shader the new larp.exe translates itself.
    if seen.iter().any(|r| r.starts_with("bin/shader-replace/")) {
        let mut stack = vec![root.join("bin").join("shader-replace")];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let r = p.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
                if !seen.contains(&r) {
                    save(&r)?;
                    fs::remove_file(&p)?;
                    s.removed += 1;
                }
            }
        }
    }
    Ok(s)
}

/// The folder game-dir.txt names, and whether the game's exe is in it.
pub fn game_dir(root: &Path) -> (String, bool) {
    let cur = fs::read_to_string(root.join("game-dir.txt"))
        .ok()
        .map(|s| s.trim_start_matches('\u{feff}').lines().next().unwrap_or("").trim().to_string())
        .unwrap_or_default();
    let ok = !cur.is_empty() && Path::new(&cur).join(GAME_EXE).is_file();
    (cur, ok)
}

pub fn set_game_dir(root: &Path, d: &str) -> R<String> {
    let d = d.trim().trim_matches('"');
    if !Path::new(d).join(GAME_EXE).is_file() {
        return Err(format!("no {GAME_EXE} in {d}").into());
    }
    // With BOM, as configure.ps1 writes it: Windows PowerShell reads a file without one as ANSI.
    fs::write(root.join("game-dir.txt"), format!("\u{feff}{d}\r\n"))?;
    Ok(d.to_string())
}

/// The command line the shortcut runs: launch.ps1 as series-x.cmd starts it, the window stays open only on an error.
fn shortcut_args(root: &Path) -> String {
    format!("/c powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\" || pause", root.join("bin").join("launch.ps1").display())
}

/// Puts "GTA VI.lnk" on the desktop and in the Start menu's Programs. Its icon is gta6.ico from the
/// Larp folder if the player put one there (larp ships none and its exe has no icon), else the icon
/// of VI Tools.
#[cfg(windows)]
pub fn shortcuts(root: &Path) -> R<String> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, SHGetKnownFolderPath, ShellLink, KF_FLAG_DEFAULT};

    let ico = root.join("gta6.ico");
    let icon = if ico.is_file() { ico } else { std::env::current_exe()? };
    let cmd = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
    unsafe {
        // A worker thread of its own: COM stays initialized until the thread ends.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(cmd))?;
        link.SetArguments(&HSTRING::from(shortcut_args(root)))?;
        link.SetWorkingDirectory(&HSTRING::from(root.as_os_str()))?;
        link.SetIconLocation(&HSTRING::from(icon.as_os_str()), 0)?;
        link.SetDescription(&HSTRING::from("Start GTA VI with larp"))?;
        let save = link.cast::<IPersistFile>()?;
        let mut made = Vec::new();
        for id in [FOLDERID_Desktop, FOLDERID_Programs] {
            let p = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None)?;
            let dir = PathBuf::from(p.to_string()?);
            CoTaskMemFree(Some(p.0 as _));
            let file = dir.join("GTA VI.lnk");
            save.Save(&HSTRING::from(file.as_os_str()), true)?;
            made.push(file.display().to_string());
        }
        Ok(format!("made {}", made.join(" and ")))
    }
}

#[cfg(not(windows))]
pub fn shortcuts(_: &Path) -> R<String> {
    Err("Windows only".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn shortcut_runs_launch_ps1() {
        assert_eq!(
            shortcut_args(Path::new(r"E:\GTA-VI\Larp")),
            r#"/c powershell -NoProfile -ExecutionPolicy Bypass -File "E:\GTA-VI\Larp\bin\launch.ps1" || pause"#
        );
    }

    #[test]
    fn classifies_assets() {
        assert_eq!(asset_kind("larp-v1.3.0-windows-UPDATE.zip"), Some((Gpu::Nvidia, false)));
        assert_eq!(asset_kind("larp-v1.1.12-windows-nvidia-FULL.zip"), Some((Gpu::Nvidia, true)));
        assert_eq!(asset_kind("larp-v1.3.0-amd-windows-amd-FULL.zip"), Some((Gpu::Amd, true)));
        assert_eq!(asset_kind("larp-v1.3.0-arc-rc.1-windows-arc-UPDATE.zip"), Some((Gpu::Arc, false)));
        assert_eq!(asset_kind("larp-v1.3.0-linux-linux-FULL.zip"), None);
        assert_eq!(asset_kind("larp-v1.1.12-linux-proton-UPDATE.zip"), None);
        assert_eq!(asset_kind("sha256.txt"), None);
    }

    #[test]
    fn reads_tag() {
        assert_eq!(parse_tag("LarpCity v1.3.0-rc.1 - Windows NVIDIA (UPDATE)").as_deref(), Some("v1.3.0-rc.1"));
        assert_eq!(parse_tag("LARP v1.2.3").as_deref(), Some("v1.2.3"));
        assert_eq!(parse_tag("no version"), None);
    }

    #[test]
    fn test_build_counts_while_newer() {
        let d = std::env::temp_dir().join(format!("vi-tools-tag-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let at = |name: &str, text: &str, secs: u64| {
            fs::write(d.join(name), text).unwrap();
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            File::options().write(true).open(d.join(name)).unwrap().set_modified(t).unwrap();
        };
        at("BUILD.txt", "LarpCity v1.3.1-rc.2 - Windows NVIDIA (UPDATE)", 1_000);
        assert_eq!(installed_tag(&d).as_deref(), Some("v1.3.1-rc.2"));
        at("TEST-BUILD.txt", "LarpCity v1.3.1-rc.3-test1 (Windows NVIDIA) - TEST BUILD", 2_000);
        assert_eq!(installed_tag(&d).as_deref(), Some("v1.3.1-rc.3-test1"));
        // A later release writes BUILD.txt anew.
        at("BUILD.txt", "LarpCity v1.3.1-rc.3 - Windows NVIDIA (UPDATE)", 3_000);
        assert_eq!(installed_tag(&d).as_deref(), Some("v1.3.1-rc.3"));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn protects_player_files() {
        assert!(is_protected("data/7952987A/saves/a"));
        assert!(is_protected("options.ini"));
        assert!(!is_protected("bin/launch.ps1"));
        assert!(is_script("bin/launch.ps1") && !is_script("bin/larp.exe"));
    }

    #[test]
    fn merges_own_launch_lines() {
        let base = "a\n$env:LARP_PROMPTS = 'auto'\n$env:LARP_TRAINER = '1'\nb\nc\nd\nthrow x\n";
        let mine = "a\n$env:LARP_PROMPTS = 'xbox'\n$env:LARP_TRAINER = '1'\n$env:LARP_FG_BACKEND = 'streamline'\nb\nc\nd\nthrow x\n";
        let new = "a\n$env:LARP_PROMPTS = 'auto'\n$env:LARP_TRAINER = '1'\nb\nc\nd\nWrite-Warning x\n";
        let m = diffy::merge(base, mine, new).unwrap();
        assert!(m.contains("'xbox'") && m.contains("streamline") && m.contains("Write-Warning") && !m.contains("throw"));
    }
}
