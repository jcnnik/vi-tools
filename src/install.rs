//! Releases of larpcity/larp (GitHub, else git.larpcity.xyz) for this PC's graphics card, and installing the chosen UPDATE or FULL zip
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

/// Where the release list comes from. LarpCity publishes on GitHub again, so that is asked first; its
/// own Gitea, the only source while the GitHub account was suspended, is the fallback.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Host {
    GitHub,
    Gitea,
}

impl Host {
    pub fn domain(self) -> &'static str {
        match self {
            Host::GitHub => "github.com",
            Host::Gitea => "git.larpcity.xyz",
        }
    }
}

/// The same repo path on both hosts.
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
    /// Darner: Radicle lists no signature for its file (yet).
    #[serde(skip)]
    pub unsigned: bool,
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
        // Per read, not for a whole download: a server that stops sending must not hold a job forever.
        let quiet = std::time::Duration::from_secs(30);
        ureq::AgentBuilder::new().tls_config(std::sync::Arc::new(tls)).timeout_read(quiet).timeout_write(quiet).build()
    })
}

/// The release list from GitHub, else from LarpCity's Gitea, and the host it came from.
pub fn fetch_releases(w: &Worker) -> Result<(Host, Vec<Release>), String> {
    // Debug builds only: releases from a file, to try the window without the server.
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("LARP_UPDATER_RELEASES") {
        let read = || -> R<Vec<Release>> { Ok(serde_json::from_slice(&fs::read(&p)?)?) };
        return read().map(|v| (Host::GitHub, v)).map_err(|e| e.to_string());
    }
    match fetch_from(Host::GitHub) {
        Ok(v) => Ok((Host::GitHub, v)),
        Err(e) => {
            w.warn(format!("GitHub: {e}. Trying {} instead.", Host::Gitea.domain()));
            fetch_from(Host::Gitea).map(|v| (Host::Gitea, v)).map_err(|e2| format!("GitHub: {e}; {}: {e2}", Host::Gitea.domain()))
        }
    }
}

fn fetch_from(host: Host) -> R<Vec<Release>> {
    let (url, per_page) = match host {
        Host::GitHub => (format!("https://api.github.com/repos/{REPO}/releases?per_page=100"), 100),
        // Gitea serves at most 50 per page.
        Host::Gitea => (format!("https://{}/api/v1/repos/{REPO}/releases?limit=50", host.domain()), 50),
    };
    let mut all = Vec::new();
    for page in 1.. {
        let v: Vec<Release> =
            agent().get(&format!("{url}&page={page}")).set("User-Agent", UA).set("Accept", "application/vnd.github+json").call()?.into_json()?;
        let n = v.len();
        all.extend(v);
        if n < per_page {
            break;
        }
    }
    if all.is_empty() {
        return Err("no releases".into());
    }
    all.sort_by(|a, b| b.published_at.cmp(&a.published_at));
    Ok(all)
}

/// Only files from LarpCity's repo on GitHub or its Gitea are downloaded, whatever URL the release list names.
fn official(url: &str) -> bool {
    crate::builds::plain_url(url) && [Host::GitHub, Host::Gitea].iter().any(|h| url.starts_with(&format!("https://{}/{REPO}/releases/download/", h.domain())))
}

/// The asset's SHA-256: a digest in the release list if it has one (Gitea gives none), else its line in
/// the release's SHA256SUMS.txt, else the checksum list in the release notes (v1.3.0 and older).
fn asset_sha256(r: &Release, a: &Asset) -> Option<String> {
    if let Some(d) = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) {
        return Some(d.to_string());
    }
    let from_file = r.assets.iter().find(|s| s.name == "SHA256SUMS.txt" && official(&s.browser_download_url)).and_then(|s| {
        let text = agent().get(&s.browser_download_url).set("User-Agent", UA).call().ok()?.into_string().ok()?;
        sum_for(&text, &a.name)
    });
    from_file.or_else(|| sum_in_notes(r.body.as_deref()?, &a.name))
}

/// The hash on the notes' line for `name`: "name  HASH" (v1.3.0) or a table row "| `name` | ... | `HASH` |" (older).
fn sum_in_notes(body: &str, name: &str) -> Option<String> {
    body.lines().find_map(|l| {
        let mut words = l.split(|c: char| c.is_whitespace() || c == '|' || c == '`').filter(|w| !w.is_empty());
        if words.next()? != name {
            return None;
        }
        words.filter(|w| w.len() == 64 && w.chars().all(|c| c.is_ascii_hexdigit())).last().map(str::to_string)
    })
}

pub fn sum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then(|| hash.to_string())
    })
}

pub fn sha256_file(p: &Path) -> R<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut File::open(p)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}

pub fn sha256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// Downloads url into dest unless a file with the wanted SHA-256 is already there, and checks it. The player can cancel it.
pub fn fetch(url: &str, dest: &Path, want: Option<&str>, size: u64, label: &str, w: &Worker) -> R<()> {
    w.go_on()?;
    w.set_downloading(true);
    let r = fetch_now(url, dest, want, size, label, w);
    w.set_downloading(false);
    // Cancelled in its last moment: the file stays for the next try, the job ends.
    r.and_then(|_| w.go_on())
}

fn fetch_now(url: &str, dest: &Path, want: Option<&str>, size: u64, label: &str, w: &Worker) -> R<()> {
    let want = want.map(str::to_lowercase);
    if dest.is_file() && want.as_deref().is_some_and(|x| sha256_file(dest).is_ok_and(|h| h == x)) {
        w.log(format!("{label}: already downloaded."));
        return Ok(());
    }
    let tmp = dest.with_extension("part");
    w.progress(label, 0, size);
    let resp = agent().get(url).set("User-Agent", UA).call()?;
    let total = resp.header("Content-Length").and_then(|s| s.parse().ok()).unwrap_or(size);
    let mut reader = resp.into_reader();
    let mut out = File::create(&tmp)?;
    let mut h = Sha256::new();
    let (mut buf, mut done, mut tick) = (vec![0u8; 1 << 16], 0u64, Throttle::new());
    loop {
        let read = w.go_on().and_then(|_| reader.read(&mut buf).map_err(|e| format!("{label}: the download stopped ({e})").into()));
        let n = match read {
            Ok(n) => n,
            Err(e) => {
                drop(out);
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        };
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
        None => {}
    }
    fs::rename(&tmp, dest)?;
    Ok(())
}

/// Downloads a release file from LarpCity's server, checked against the release's SHA256SUMS.txt.
fn download(r: &Release, a: &Asset, dest: &Path, w: &Worker) -> R<()> {
    if !official(&a.browser_download_url) {
        return Err(format!("{} is not in LarpCity's repo on GitHub or {}: not downloaded", a.browser_download_url, Host::Gitea.domain()).into());
    }
    let sha = asset_sha256(r, a);
    if sha.is_none() {
        w.warn(format!("{}: no checksum published, not verified.", a.name));
    }
    fetch(&a.browser_download_url, dest, sha.as_deref(), a.size, &a.name, w)
}

/// The zip of the installed version, opened on first use: tells which files the player changed.
struct Base<'a> {
    asset: Option<(&'a Release, &'a Asset)>,
    dir: PathBuf,
    zip: Option<Option<ZipArchive<File>>>,
    w: &'a Worker,
}

impl Base<'_> {
    fn get(&mut self, rel: &str) -> Option<Vec<u8>> {
        if self.zip.is_none() {
            let w = self.w;
            self.zip = Some(self.asset.and_then(|(r, a)| {
                let p = self.dir.join(&a.name);
                w.log(format!("Downloading the installed version to compare ({}) ...", a.name));
                match download(r, a, &p, w).and_then(|_| Ok(ZipArchive::new(File::open(&p)?)?)) {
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
    // An update package only carries what changed since the release before it: going back, it
    // would leave the newer version's files in place. A downgrade takes the full package.
    let downgrade = is_older(all, &rel.tag_name, installed);
    let full = if downgrade && !full && asset(rel, gpu, true).is_some() {
        w.log("Going back to an older version: installing its full package.");
        true
    } else {
        full
    };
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
    download(rel, new_asset, &zip_path, w)?;

    // Prefer whichever zip of the installed version is still cached.
    let base_asset = installed.and_then(|t| all.iter().find(|r| r.tag_name == t)).and_then(|r| {
        let (u, f) = (asset(r, gpu, false), asset(r, gpu, true));
        let a = if f.is_some_and(|f| state.join(&f.name).is_file()) { f } else { u.or(f) };
        a.map(|a| (r, a))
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
    let mut s = Summary::default();
    // The player's own launch.ps1 lines move into it before the files are replaced.
    let user_ps1 = root.join("user.ps1");
    let user = if user_ps1.exists() { Some(fs::read(&user_ps1)?) } else { None };
    if let Err(e) = apply(root, all, rel, &zip_path, &mut base, &backup, downgrade, &mut s, w).and_then(|_| write_journal(&backup, from, &rel.tag_name, full, &s.added_files)) {
        let e = undo(root, &backup, &s.added_files, &*e);
        let _ = match user {
            Some(u) => fs::write(&user_ps1, u),
            None => fs::remove_file(&user_ps1),
        };
        return Err(e);
    }
    prune_backups(&state.join("backup"));

    // Keep only the installed zip: it is the comparison for the next update. Other state files
    // (framegen.txt, backups) stay.
    for e in fs::read_dir(&state)?.flatten() {
        let p = e.path();
        if p.is_file() && p != zip_path && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) {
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
    w.log(format!("Backup for a rollback: {}", backup.display()));
    let back = crate::fgfix::user_lines_into_launch(root)?;
    if !back.is_empty() {
        w.ok("This version's launch.ps1 does not read user.ps1, so your lines from it are now in bin\\launch.ps1:");
        for l in &back {
            w.log(format!("  {l}"));
        }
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
    /// Files the package added (none there before): a rollback takes them away again.
    added_files: Vec<String>,
}

/// Writes the zip's Larp\ files into root. A file both you and the new version changed that could
/// not be merged is asked about in the window.
#[allow(clippy::too_many_arguments)]
fn apply(root: &Path, all: &[Release], to: &Release, zip_path: &Path, base: &mut Base, backup: &Path, downgrade: bool, s: &mut Summary, w: &Worker) -> R<()> {
    let save = |rel: &str| keep(root, backup, rel);
    let write = |rel: &str, data: &[u8]| -> R<()> {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap())?;
        Ok(fs::write(p, data)?)
    };

    let mut zip = ZipArchive::new(File::open(zip_path)?)?;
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
        let local = match fs::read(root.join(&rel)) {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Noted first: an undo has to remove half a file too.
                s.added_files.push(rel.clone());
                write(&rel, &new)?;
                s.added += 1;
                continue;
            }
            Err(e) => return Err(format!("{rel}: {e}").into()),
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
        // That may have been a download.
        w.go_on()?;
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
    // Going back: files that installs of newer versions added and this version does not have.
    if downgrade {
        for rel in added_by_newer(root, all, &to.tag_name) {
            if !seen.contains(&rel) && !is_protected(&rel) && root.join(&rel).is_file() {
                save(&rel)?;
                fs::remove_file(root.join(&rel))?;
                s.removed += 1;
            }
        }
    }
    Ok(())
}

/// Copies a file an install replaces or removes into its backup.
pub fn keep(root: &Path, backup: &Path, rel: &str) -> R<()> {
    let dst = backup.join(rel);
    fs::create_dir_all(dst.parent().unwrap())?;
    if let Err(e) = fs::copy(root.join(rel), &dst) {
        // An undo must never put half a copy back.
        let _ = fs::remove_file(&dst);
        return Err(format!("{rel}: {e}").into());
    }
    Ok(())
}

/// Takes an install back that failed on the way: the files it added go, those it replaced or removed
/// come back from `backup`. Returns the error to report.
pub fn undo(root: &Path, backup: &Path, added: &[String], why: &dyn std::fmt::Display) -> Box<dyn std::error::Error + Send + Sync> {
    let mut stuck = Vec::new();
    // First, as a full disk may be what stopped the install.
    for rel in added {
        let p = root.join(rel);
        match fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => stuck.push(rel.clone()),
            // The folders it made: remove_dir takes only empty ones.
            _ => p.ancestors().skip(1).take_while(|d| *d != root).take_while(|d| fs::remove_dir(d).is_ok()).for_each(drop),
        }
    }
    for rel in files_below(backup).into_iter().filter(|r| r != JOURNAL && r != ADDED) {
        let (old, p) = (backup.join(&rel), root.join(&rel));
        // A file in use was not changed, and cannot be replaced either.
        if matches!((fs::read(&old), fs::read(&p)), (Ok(a), Ok(b)) if a == b) {
            continue;
        }
        let _ = fs::create_dir_all(p.parent().unwrap_or(root));
        crate::fgfix::make_writable(&p);
        // Moved, not copied: that needs no space.
        if fs::rename(&old, &p).is_err() && fs::copy(&old, &p).is_err() {
            stuck.push(rel);
        }
    }
    if stuck.is_empty() {
        let _ = fs::remove_dir_all(backup);
        let why = why.to_string();
        return if why == crate::task::CANCELLED { why.into() } else { format!("{why}. The installed version is as before.").into() };
    }
    format!("{why}. Not everything could be put back: {}. The files as they were are in {}", stuck.join(", "), backup.display()).into()
}

/// Whether `tag` is older than the installed version, by release date.
pub fn is_older(all: &[Release], tag: &str, installed: Option<&str>) -> bool {
    let pos = |t: &str| all.iter().position(|r| r.tag_name == t);
    matches!((pos(tag), installed.and_then(pos)), (Some(a), Some(b)) if a > b)
}

const JOURNAL: &str = "install.txt";
const ADDED: &str = "added.txt";
const RESTORED: &str = ".restored";
const ROLLED_BACK: &str = "_rolled_back_to_";

/// Notes in the backup folder of an install what it went from and to and which files it added.
pub fn write_journal(dir: &Path, from: &str, to: &str, full: bool, added: &[String]) -> R<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(JOURNAL), format!("from = {from}\r\nto = {to}\r\npackage = {}\r\n", if full { "full" } else { "update" }))?;
    fs::write(dir.join(ADDED), added.iter().map(|a| format!("{a}\r\n")).collect::<String>())?;
    Ok(())
}

/// An install that can be taken back: its backup folder, and the versions it went from and to.
#[derive(Clone, Debug)]
pub struct Rollback {
    pub dir: PathBuf,
    pub from: String,
    pub to: String,
    /// It recorded the files it added (VI Tools 0.4 and later), so those can go again.
    pub complete: bool,
}

fn installs(root: &Path) -> Vec<Rollback> {
    installs_in(&root.join(STATE).join("backup"))
}

/// How many install backups stay: the newest of them is what Roll back uses.
pub const KEEP_BACKUPS: usize = 3;

/// Removes all but the newest KEEP_BACKUPS folders in `backup` (rolled back ones count too).
pub fn prune_backups(backup: &Path) {
    for d in backups_by_age(backup).into_iter().skip(KEEP_BACKUPS) {
        let _ = fs::remove_dir_all(d);
    }
}

/// The folders in `backup`, newest first.
pub fn backups_by_age(backup: &Path) -> Vec<PathBuf> {
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(backup).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), e.path())).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|(_, p)| p).collect()
}

/// The install backups in `backup`, newest first, without those already rolled back.
fn installs_in(backup: &Path) -> Vec<Rollback> {
    let mut v: Vec<(std::time::SystemTime, Rollback)> = fs::read_dir(backup)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let dir = e.path();
            let name = dir.file_name()?.to_string_lossy().into_owned();
            // Used backups, and the copies a rollback keeps of the version it took back.
            if !dir.is_dir() || name.ends_with(RESTORED) || name.contains(ROLLED_BACK) {
                return None;
            }
            let journal = fs::read_to_string(dir.join(JOURNAL)).ok();
            let get = |k: &str| journal.as_deref().and_then(|j| j.lines().find_map(|l| l.split_once('=').filter(|(a, _)| a.trim() == k).map(|(_, b)| b.trim().to_string())));
            let (from, to) = match (get("from"), get("to")) {
                (Some(f), Some(t)) => (f, t),
                _ => {
                    // Backups of earlier versions: only the folder name, "<from>_to_<to>[_n]".
                    let (f, t) = name.split_once("_to_")?;
                    let t = t.rsplit_once('_').filter(|(_, n)| n.chars().all(|c| c.is_ascii_digit())).map_or(t, |(t, _)| t);
                    (f.to_string(), t.to_string())
                }
            };
            let when = e.metadata().and_then(|m| m.modified()).ok()?;
            Some((when, Rollback { complete: dir.join(ADDED).is_file(), dir, from, to }))
        })
        .collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    v.into_iter().map(|(_, r)| r).collect()
}

/// The last install, if it is the one in place now and the version before it is known.
pub fn last_install(root: &Path) -> Option<Rollback> {
    last_in(&root.join(STATE).join("backup"), installed_tag(root).as_deref())
}

/// The newest install in `backup`, if it went to `installed` from a known version.
pub fn last_in(backup: &Path, installed: Option<&str>) -> Option<Rollback> {
    let installed = installed?;
    installs_in(backup).into_iter().next().filter(|r| r.to == installed && r.from != "unknown")
}

/// Files that installs of versions newer than `tag` added.
fn added_by_newer(root: &Path, all: &[Release], tag: &str) -> Vec<String> {
    let pos = |t: &str| all.iter().position(|r| r.tag_name == t);
    let Some(target) = pos(tag) else { return Vec::new() };
    installs(root)
        .into_iter()
        .filter(|r| pos(&r.to).is_some_and(|p| p < target))
        .flat_map(|r| fs::read_to_string(r.dir.join(ADDED)).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect::<Vec<_>>())
        .collect()
}

/// Every file below `dir`, by its path relative to it with forward slashes.
fn files_below(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(r) = p.strip_prefix(dir) {
                out.push(r.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out
}

/// Takes the last install back: the files it replaced come back, the files it added go, and the
/// version in place now is kept in a backup of its own. The backup used is marked, so the next
/// rollback goes one install further back.
pub fn roll_back(root: &Path, w: &Worker) -> R<String> {
    if let Err(e) = fs::OpenOptions::new().write(true).open(root.join("bin").join("larp.exe")) {
        if e.raw_os_error() == Some(32) {
            return Err("larp.exe is still running: close the game first".into());
        }
    }
    let r = last_install(root).ok_or("there is no install to roll back")?;
    restore(root, &r, is_protected, w)?;
    for l in crate::fgfix::user_lines_into_launch(root)? {
        w.log(format!("  moved back into bin\\launch.ps1: {l}"));
    }
    Ok(format!("rolled back from {} to {}", r.to, r.from))
}

/// Puts back the files the install `r` replaced and removes the files it added (except those
/// `protected` names); the version in place now is kept in a backup of its own, and `r` is marked
/// as used, so the next rollback goes one install further back.
pub fn restore(root: &Path, r: &Rollback, protected: fn(&str) -> bool, w: &Worker) -> R<()> {
    let keep = r.dir.parent().unwrap_or(&r.dir).join(format!("{}{ROLLED_BACK}{}", r.to, r.from));
    let save = |rel: &str| -> R<()> {
        let src = root.join(rel);
        if src.is_file() {
            let dst = keep.join(rel);
            fs::create_dir_all(dst.parent().unwrap())?;
            fs::copy(&src, &dst)?;
        }
        Ok(())
    };
    let mut restored = 0;
    for rel in files_below(&r.dir) {
        if rel == JOURNAL || rel == ADDED {
            continue;
        }
        save(&rel)?;
        let dst = root.join(&rel);
        fs::create_dir_all(dst.parent().unwrap())?;
        crate::fgfix::make_writable(&dst);
        fs::copy(r.dir.join(&rel), &dst)?;
        // A copy keeps the old time stamp, and BUILD.txt against TEST-BUILD.txt goes by it.
        if let Ok(f) = fs::OpenOptions::new().write(true).open(&dst) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        restored += 1;
    }
    let mut removed = 0;
    for rel in fs::read_to_string(r.dir.join(ADDED)).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()) {
        if protected(rel) {
            continue;
        }
        let p = root.join(rel);
        if p.is_file() {
            save(rel)?;
            crate::fgfix::make_writable(&p);
            fs::remove_file(&p)?;
            removed += 1;
        }
    }
    let mut done = r.dir.clone().into_os_string();
    done.push(RESTORED);
    fs::rename(&r.dir, PathBuf::from(done))?;
    w.ok(format!("{restored} files restored, {removed} files of {} removed.", r.to));
    if !r.complete {
        w.warn(format!("This backup is from before VI Tools 0.4 and does not list the files {} added; they stay.", r.to));
    }
    w.log(format!("The rolled back version is kept in {}", keep.display()));
    Ok(())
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

/// An .ico of the game's own logos (xbs_logo_*.png in the game folder) with PNG entries; the
/// logos of 256 px and more are left out, an ico entry holds at most 256. None without any.
fn game_icon(game: &Path) -> Option<Vec<u8>> {
    let mut pngs: Vec<(u32, Vec<u8>)> = fs::read_dir(game)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().to_ascii_lowercase().starts_with("xbs_logo_"))
        .filter_map(|e| fs::read(e.path()).ok())
        .filter(|b| b.len() > 24 && b.starts_with(b"\x89PNG\r\n\x1a\n"))
        .map(|b| (u32::from_be_bytes([b[16], b[17], b[18], b[19]]), b))
        .filter(|(w, _)| *w < 256)
        .collect();
    if pngs.is_empty() {
        return None;
    }
    pngs.sort_by_key(|p| p.0);
    let n = pngs.len() as u16;
    let mut out = vec![0, 0, 1, 0];
    out.extend(n.to_le_bytes());
    let mut offset = 6 + 16 * n as u32;
    for (w, b) in &pngs {
        out.extend([*w as u8, *w as u8, 0, 0, 1, 0, 32, 0]);
        out.extend((b.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += b.len() as u32;
    }
    for (_, b) in pngs {
        out.extend(b);
    }
    Some(out)
}

/// Puts "GTA VI.lnk" on the desktop and in the Start menu's Programs. Its icon is gta6.ico from the
/// Larp folder (larp ships none and its exe has no icon). Without one, it is made from the game's
/// logos; without those, the icon of VI Tools.
pub fn shortcuts(root: &Path) -> R<String> {
    let ico = root.join("gta6.ico");
    if !ico.is_file() {
        if let Some(b) = game_icon(Path::new(&game_dir(root).0)) {
            fs::write(&ico, b)?;
        }
    }
    let icon = if ico.is_file() { ico } else { std::env::current_exe()? };
    let cmd = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
    let mut made = Vec::new();
    for dir in [known_folder(true)?, known_folder(false)?] {
        let file = dir.join("GTA VI.lnk");
        make_link(&file, Path::new(&cmd), &shortcut_args(root), root, &icon, "Start GTA VI with larp", false)?;
        made.push(file.display().to_string());
    }
    Ok(format!("made {}", made.join(" and ")))
}

/// VI Tools' own entry in the Start menu.
fn own_link() -> R<PathBuf> {
    Ok(known_folder(false)?.join("VI Tools.lnk"))
}

pub fn in_start_menu() -> bool {
    own_link().is_ok_and(|f| f.is_file())
}

pub fn add_to_start_menu() -> R<String> {
    let exe = std::env::current_exe()?;
    make_link(&own_link()?, &exe, "", exe.parent().unwrap_or(&exe), &exe, "Manages GTA VI builds, mods and saves", false)?;
    Ok("VI Tools is in the Start menu".into())
}

/// The desktop (true) or the Start menu's Programs folder.
#[cfg(windows)]
pub fn known_folder(desktop: bool) -> R<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(if desktop { &FOLDERID_Desktop } else { &FOLDERID_Programs }, KF_FLAG_DEFAULT, None)?;
        let dir = PathBuf::from(p.to_string()?);
        CoTaskMemFree(Some(p.0 as _));
        Ok(dir)
    }
}

#[cfg(not(windows))]
pub fn known_folder(_: bool) -> R<PathBuf> {
    Err("Windows only".into())
}

/// Writes a .lnk file; `minimized` starts the program's window minimized (a console that only waits).
#[cfg(windows)]
pub fn make_link(file: &Path, target: &Path, args: &str, dir: &Path, icon: &Path, desc: &str, minimized: bool) -> R<()> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWMINNOACTIVE, SW_SHOWNORMAL};
    unsafe {
        // A worker thread of its own: COM stays initialized until the thread ends.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        link.SetArguments(&HSTRING::from(args))?;
        link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        link.SetIconLocation(&HSTRING::from(icon.as_os_str()), 0)?;
        link.SetDescription(&HSTRING::from(desc))?;
        link.SetShowCmd(if minimized { SW_SHOWMINNOACTIVE } else { SW_SHOWNORMAL })?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(file.as_os_str()), true)?;
    }
    Ok(())
}

/// The shortcuts on the desktop and in the Start menu that start in `dir` or a folder below it. Only the
/// working folder is read: VI Tools' own shortcuts to scripts have cmd.exe as their target.
#[cfg(windows)]
pub fn links_into(dir: &Path) -> Vec<PathBuf> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    let starts_in = |file: &Path| -> R<PathBuf> {
        let mut buf = [0u16; 1024];
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?.Load(&HSTRING::from(file.as_os_str()), STGM_READ)?;
            link.GetWorkingDirectory(&mut buf)?;
        }
        Ok(PathBuf::from(String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)])))
    };
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let mut files: Vec<PathBuf> = known_folder(true).ok().and_then(|d| fs::read_dir(d).ok()).into_iter().flatten().flatten().map(|e| e.path()).collect();
    if let Ok(programs) = known_folder(false) {
        files.extend(files_below(&programs).iter().map(|f| programs.join(f)));
    }
    files.retain(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) && starts_in(f).is_ok_and(|d| crate::builds::within(&d, dir)));
    files
}

#[cfg(not(windows))]
pub fn links_into(_: &Path) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn make_link(_: &Path, _: &Path, _: &str, _: &Path, _: &Path, _: &str, _: bool) -> R<()> {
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
    fn builds_icon_from_game_logos() {
        let d = std::env::temp_dir().join("vi-tools-icon-test");
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let png = |w: u32| [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &w.to_be_bytes(), &w.to_be_bytes(), b"rest"].concat();
        fs::write(d.join("xbs_logo_150.png"), png(150)).unwrap();
        fs::write(d.join("xbs_logo_44.png"), png(44)).unwrap();
        fs::write(d.join("xbs_logo_480.png"), png(480)).unwrap();
        fs::write(d.join("other.png"), png(32)).unwrap();
        let ico = game_icon(&d).unwrap();
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 2, 0]);
        assert_eq!((ico[6], ico[22]), (44, 150));
        let at = u32::from_le_bytes(ico[18..22].try_into().unwrap()) as usize;
        assert_eq!(&ico[at..at + 4], b"\x89PNG");
        assert_eq!(ico.len(), 6 + 32 + 2 * png(1).len());
        assert!(game_icon(&d.join("nothing")).is_none());
        let _ = fs::remove_dir_all(&d);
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
    fn reads_sha256sums() {
        let s = "BC00  larp-v1.3.1-windows-FULL.zip\r\n592E  larp-v1.3.1-windows-UPDATE.zip\n3791  larp.exe (inside both zips)\n";
        assert_eq!(sum_for(s, "larp-v1.3.1-windows-UPDATE.zip").as_deref(), Some("592E"));
        assert_eq!(sum_for(s, "larp.exe"), None);
        let notes = "### Checksums (SHA-256)\nlarp-v1.3.0-windows-FULL.zip                 4B8E5AA91FEB90FF199679624EFEF402DC9864D11773533FC7D075D734873BE7\nbin\\larp.exe (NVIDIA)                        486050EC3B81A4688138F298DB549116249FFE67E558EEB55B51638903C4115C\n";
        assert_eq!(sum_in_notes(notes, "larp-v1.3.0-windows-FULL.zip").as_deref(), Some("4B8E5AA91FEB90FF199679624EFEF402DC9864D11773533FC7D075D734873BE7"));
        assert_eq!(sum_in_notes(notes, "larp-v1.3.0-windows-UPDATE.zip"), None);
        let table = "| `larp-v1.1.12-windows-nvidia-FULL.zip` | Windows NVIDIA (First Install) | 133.1 MB | `26EAB6AF6213767B671CA43051541E0BAD38EE9A826B1352A8AA4A9D1E2B02BD` |\n";
        assert_eq!(sum_in_notes(table, "larp-v1.1.12-windows-nvidia-FULL.zip").as_deref(), Some("26EAB6AF6213767B671CA43051541E0BAD38EE9A826B1352A8AA4A9D1E2B02BD"));
    }

    #[test]
    fn downloads_only_from_larpcity() {
        assert!(official("https://git.larpcity.xyz/larpcity/larp/releases/download/v1.3.0/larp-v1.3.0-windows-FULL.zip"));
        assert!(official("https://github.com/larpcity/larp/releases/download/v1.3.0/larp-v1.3.0-windows-FULL.zip"));
        assert!(!official("https://github.com/someone/larp/releases/download/v1.3.0/larp-v1.3.0-windows-FULL.zip"));
        assert!(!official("https://github.com.evil.example/larpcity/larp/releases/download/v1.3.0/x.zip"));
        assert!(!official("https://git.gtahub.st/gamingwithhomie69/larpcity/releases/download/v1.3.0/x.zip"));
        assert!(!official("https://git.larpcity.xyz.evil.example/larpcity/larp/releases/download/v1.3.0/x.zip"));
        assert!(!official("http://git.larpcity.xyz/larpcity/larp/releases/download/v1.3.0/x.zip"));
    }

    /// Live: the release list and one UPDATE zip from each host, checked against its SHA-256.
    #[test]
    #[ignore]
    fn live_larpcity() {
        for host in [Host::GitHub, Host::Gitea] {
            live_host(host);
        }
    }

    fn live_host(host: Host) {
        let all = fetch_from(host).unwrap();
        let r = all.iter().find(|r| r.tag_name == "v1.3.0").expect("v1.3.0 listed");
        println!("{} releases, newest {}", all.len(), all[0].tag_name);
        for r in &all {
            for a in r.assets.iter().filter(|a| asset_kind(&a.name).is_some()) {
                if asset_sha256(r, a).is_none() {
                    println!("no checksum: {} {}", r.tag_name, a.name);
                }
            }
        }
        let a = asset(r, Gpu::Nvidia, false).expect("NVIDIA UPDATE zip");
        let want = asset_sha256(r, a).expect("SHA256SUMS.txt line");
        let dest = std::env::temp_dir().join(&a.name);
        let _ = fs::remove_file(&dest);
        download(r, a, &dest, &Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default())).unwrap();
        assert_eq!(sha256_file(&dest).unwrap(), want.to_lowercase());
        println!("{} {} bytes, sha256 {want}", a.name, fs::metadata(&dest).unwrap().len());
        let _ = fs::remove_file(&dest);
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

    /// A Larp folder of v1.3.0, cached FULL zips of v1.3.0 and v1.3.1, then: update, roll back,
    /// update again, downgrade.
    #[test]
    fn rolls_back_and_downgrades() {
        use std::io::Write;
        let d = std::env::temp_dir().join(format!("vi-tools-rollback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let root = d.join("Larp");
        let state = root.join(STATE);
        fs::create_dir_all(&state).unwrap();
        let old_launch = "$x = 1\nGet-ChildItem env:LARP_* | Remove-Item\n$env:LARP_PROMPTS = 'xbox'\n& larp.exe\n";
        let base_launch = "$x = 1\nGet-ChildItem env:LARP_* | Remove-Item\n& larp.exe\n";
        let new_launch = "$x = 1\nGet-ChildItem env:LARP_* | Remove-Item\n. $PSScriptRoot\\..\\user.ps1\n& larp.exe\n";
        let files_130: &[(&str, &str)] = &[("BUILD.txt", "LarpCity v1.3.0 - Windows NVIDIA"), ("bin/larp.exe", "exe 1"), ("bin/launch.ps1", base_launch), ("bin/old.dll", "old")];
        let files_131: &[(&str, &str)] = &[("BUILD.txt", "LarpCity v1.3.1 - Windows NVIDIA"), ("bin/larp.exe", "exe 2"), ("bin/launch.ps1", new_launch), ("bin/old.dll", "old"), ("bin/new.dll", "new")];
        for (rel, t) in files_130 {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, if *rel == "bin/launch.ps1" { old_launch } else { t }).unwrap();
        }
        let mk = |tag: &str, date: &str, files: &[(&str, &str)]| {
            let name = format!("larp-{tag}-windows-nvidia-FULL.zip");
            let p = state.join(&name);
            let mut z = zip::ZipWriter::new(File::create(&p).unwrap());
            for (rel, t) in files {
                z.start_file(format!("Larp/{rel}"), zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(t.as_bytes()).unwrap();
            }
            z.finish().unwrap();
            let asset = Asset { name, size: fs::metadata(&p).unwrap().len(), browser_download_url: format!("https://github.com/{REPO}/releases/download/{tag}/x"), digest: Some(format!("sha256:{}", sha256_file(&p).unwrap())) };
            (Release { tag_name: tag.into(), name: None, prerelease: false, draft: false, unsigned: false, published_at: Some(date.into()), body: None, assets: vec![asset] }, p)
        };
        let (r131, z131) = mk("v1.3.1", "2026-12-01", files_131);
        let (r130, z130) = mk("v1.3.0", "2026-11-01", files_130);
        let all = vec![r131, r130];
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let read = |rel: &str| fs::read_to_string(root.join(rel)).unwrap_or_default();
        // The cleanup after an install keeps only the installed zip; the test needs both.
        let z131_bytes = fs::read(&z131).unwrap();
        let z130_bytes = fs::read(&z130).unwrap();
        let restore_zips = || {
            fs::write(&z131, &z131_bytes).unwrap();
            fs::write(&z130, &z130_bytes).unwrap();
        };

        // Update: new.dll added, the PROMPTS line moved into user.ps1, a journal written.
        install(&root, &all, &all[0], Gpu::Nvidia, Some("v1.3.0"), true, &w).unwrap();
        assert_eq!(installed_tag(&root).as_deref(), Some("v1.3.1"));
        assert!(root.join("bin/new.dll").is_file());
        assert!(read("user.ps1").contains("LARP_PROMPTS = 'xbox'"));
        let r = last_install(&root).unwrap();
        assert_eq!((r.from.as_str(), r.to.as_str(), r.complete), ("v1.3.0", "v1.3.1", true));

        // Roll back: v1.3.0's files are back, new.dll is gone, the next rollback has nothing.
        fs::write(state.join("framegen.txt"), "x").unwrap();
        roll_back(&root, &w).unwrap();
        assert_eq!(installed_tag(&root).as_deref(), Some("v1.3.0"));
        assert!(!root.join("bin/new.dll").exists());
        assert_eq!(read("bin/launch.ps1"), old_launch);
        assert!(last_install(&root).is_none());
        assert!(state.join("framegen.txt").is_file(), "the install cleanup kept framegen.txt");

        // Update again, then install v1.3.0 as a downgrade: its full package, new.dll removed,
        // and the user.ps1 line back in launch.ps1.
        restore_zips();
        install(&root, &all, &all[0], Gpu::Nvidia, Some("v1.3.0"), true, &w).unwrap();
        assert!(is_older(&all, "v1.3.0", Some("v1.3.1")));
        restore_zips();
        install(&root, &all, &all[1], Gpu::Nvidia, Some("v1.3.1"), false, &w).unwrap();
        assert_eq!(installed_tag(&root).as_deref(), Some("v1.3.0"));
        assert!(!root.join("bin/new.dll").exists());
        assert!(root.join("bin/old.dll").is_file());
        let l = read("bin/launch.ps1");
        assert!(!l.contains("user.ps1"));
        assert!(l.contains("$env:LARP_PROMPTS = 'xbox'"), "{l}");
        let _ = fs::remove_dir_all(&d);
    }

    /// A server that sends one byte every 20 ms (`stall`: only one), on a port of its own.
    fn slow_server(stall: bool) -> String {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = s.read(&mut [0; 4096]);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n.");
            while stall || s.write_all(b".").is_ok() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        url
    }

    #[test]
    fn cancels_a_download() {
        let d = std::env::temp_dir().join(format!("vi-tools-cancel-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let (w2, url) = (w.clone(), slow_server(false));
        std::thread::spawn(move || {
            while !w2.downloading() {
                std::thread::yield_now();
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            w2.cancel();
        });
        let e = fetch(&url, &d.join("x.zip"), None, 1_000_000, "x", &w).unwrap_err();
        assert_eq!(e.to_string(), crate::task::CANCELLED);
        assert!(!w.downloading() && fs::read_dir(&d).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&d);
    }

    /// Takes 30 seconds, the time a server may stay silent.
    #[test]
    #[ignore]
    fn gives_up_on_a_silent_server() {
        let d = std::env::temp_dir().join(format!("vi-tools-silent-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let e = fetch(&slow_server(true), &d.join("x.zip"), None, 1_000_000, "x", &w).unwrap_err().to_string();
        assert!(e.starts_with("x: the download stopped"), "{e}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_old_backup_names() {
        let d = std::env::temp_dir().join(format!("vi-tools-names-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join(STATE).join("backup").join("v1.3.0_to_v1.3.1-rc.1_2")).unwrap();
        fs::write(d.join("BUILD.txt"), "LarpCity v1.3.1-rc.1").unwrap();
        let r = last_install(&d).unwrap();
        assert_eq!((r.from.as_str(), r.to.as_str(), r.complete), ("v1.3.0", "v1.3.1-rc.1", false));
        let _ = fs::remove_dir_all(&d);
    }

}
