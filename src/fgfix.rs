//! Frame generation fix: DLSS frame generation through NVIDIA Streamline instead of larp's own NGX
//! path, which judders from 3x on RTX 50 (larpcity/larp#3757).
//!
//! What larp needs for it (crates/larp-gpu/src/slfg.rs): `LARP_FG_BACKEND=streamline` and, in
//! `bin\streamline`, sl.interposer.dll, sl.common.dll, sl.dlss_g.dll, sl.reflex.dll, sl.pcl.dll
//! and nvngx_dlssg.dll. The sl.* files come from NVIDIA's Streamline SDK release on GitHub, the zip
//! pinned by its SHA-256 and every DLL by its own; nvngx_dlssg.dll is copied from bin\dlss.
//! launch.ps1 clears every LARP_* variable first, so the switch goes in after that line. From
//! v1.3.1 on launch.ps1 reads Larp\user.ps1 after its own settings and every update replaces
//! launch.ps1: then the switch goes into user.ps1, which no zip carries.
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use zip::ZipArchive;

use crate::install::{fetch, sha256, sha256_file};
use crate::task::{Worker, R};

pub const SDK_VERSION: &str = "2.14.16";
const SDK_URL: &str = "https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip";
const SDK_SHA256: &str = "32041e51db0cab709a271b72a352281b690c2abbd669a827809401a5dd23956b";
const SDK_SIZE: u64 = 276_016_170;
/// The DLLs from the SDK's bin/x64 and their SHA-256.
pub const DLLS: [(&str, &str); 5] = [
    ("sl.interposer.dll", "b1d7395aebd7b9722841d64dcf7433680020b6a8e421f851c16d5ba0c2182edf"),
    ("sl.common.dll", "38eea3b4209afc455636ea372b5933d65fcc13becec6c84d101dcfc4d8648f75"),
    ("sl.dlss_g.dll", "3ed9538df724993bea8a050195a6a78b9c8c8a566d5b05ade477aab3c390e90f"),
    ("sl.reflex.dll", "443577e869352436ff7ec8f4d9c90418d3e95368436ce219261e0f4f07a38122"),
    ("sl.pcl.dll", "5698c38e722318681f215c9fe68e45b9bedd51378acc699d8eee26e961e57770"),
];
pub const DLSSG: &str = "nvngx_dlssg.dll";
const VAR: &str = "$env:larp_fg_backend";
const LINE: &str = "$env:LARP_FG_BACKEND = 'streamline'  # frame generation fix: DLSS-G through NVIDIA Streamline (bin\\streamline), larpcity/larp#3757";
const NGX_LINE: &str = "$env:LARP_FG_BACKEND = 'ngx'  # frame generation through larp's own NGX path (set by VI Tools)";
/// The first line of a user.ps1 this program makes. ASCII only: Windows PowerShell reads it either way.
const USER_HEADER: &str = "# Your own launch lines for larp, read by bin\\launch.ps1 after its own settings (see user.example.ps1). Made by VI Tools.";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FileState {
    /// The file of the pinned SDK (or, for nvngx_dlssg.dll, the same as bin\dlss).
    Ok,
    /// Another version, validly signed.
    OtherSigned,
    /// nvngx_dlssg.dll differs from the one in bin\dlss (after an update).
    Outdated,
    Bad,
    Missing,
}

impl FileState {
    pub fn good(self) -> bool {
        matches!(self, FileState::Ok | FileState::OtherSigned)
    }

    pub fn label(self) -> &'static str {
        match self {
            FileState::Ok => "OK",
            FileState::OtherSigned => "OK (other version, signed)",
            FileState::Outdated => "outdated (differs from bin\\dlss)",
            FileState::Bad => "invalid (not signed)",
            FileState::Missing => "missing",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Launch {
    Streamline,
    Ngx,
    /// No launch.ps1, or one without the line that clears LARP_*.
    Unknown,
}

/// Where the backend larp will use comes from. Later ones win, as launch.ps1 runs them:
/// the F10 menu's value only counts without the variable.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    Default,
    Menu,
    LaunchPs1,
    UserEnv,
    UserPs1,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Default => "larp's default",
            Source::Menu => "F10 menu (menu_style.ini)",
            Source::LaunchPs1 => "bin\\launch.ps1",
            Source::UserEnv => "user.env",
            Source::UserPs1 => "user.ps1",
        }
    }
}

#[derive(Clone, Debug)]
pub struct FgStatus {
    pub files: Vec<(&'static str, FileState)>,
    pub launch: Launch,
    /// Where the switch belongs: user.ps1 (new layout, v1.3.1 on) or bin\launch.ps1 (old layout).
    pub user_ps1: bool,
    /// Where `launch` comes from.
    pub source: Source,
    /// The frame generation multiplier: the variable if a script sets it, else the F10 setting.
    pub multiplier: Option<(String, Source)>,
}

impl FgStatus {
    pub fn done(&self) -> bool {
        self.launch == Launch::Streamline && self.files.iter().all(|f| f.1.good())
    }
}

fn dir(root: &Path) -> PathBuf {
    root.join("bin").join("streamline")
}

fn launch_ps1(root: &Path) -> PathBuf {
    root.join("bin").join("launch.ps1")
}

fn user_ps1(root: &Path) -> PathBuf {
    root.join("user.ps1")
}

/// launch.ps1 of v1.3.1 and later runs Larp\user.ps1.
pub fn reads_user_ps1(launch: &str) -> bool {
    launch.contains("user.ps1")
}

pub fn read_text(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|t| t.trim_start_matches('\u{feff}').to_string())
}

pub fn status(root: &Path) -> FgStatus {
    let d = dir(root);
    let mut files: Vec<(&'static str, FileState)> = DLLS
        .iter()
        .map(|&(name, hash)| {
            let p = d.join(name);
            let st = if !p.is_file() {
                FileState::Missing
            } else if sha256_file(&p).is_ok_and(|h| h == hash) {
                FileState::Ok
            } else if signed(&p) {
                FileState::OtherSigned
            } else {
                FileState::Bad
            };
            (name, st)
        })
        .collect();
    let ours = d.join(DLSSG);
    let theirs = root.join("bin").join("dlss").join(DLSSG);
    let st = match (ours.is_file(), theirs.is_file()) {
        (false, _) => FileState::Missing,
        (true, true) if sha256_file(&ours).ok() != sha256_file(&theirs).ok() => FileState::Outdated,
        (true, _) if signed(&ours) => FileState::Ok,
        (true, _) => FileState::Bad,
    };
    files.push((DLSSG, st));
    let launch_text = read_text(&launch_ps1(root));
    let uses_user = launch_text.as_deref().is_some_and(reads_user_ps1);
    let scripts = Scripts {
        launch: launch_text.as_deref().and_then(after_clear),
        user_env: if uses_user { read_text(&root.join("user.env")) } else { None },
        user_ps1: if uses_user { read_text(&user_ps1(root)) } else { None },
    };
    let data = data_files(root);
    let (launch, source) = if scripts.launch.is_none() {
        (Launch::Unknown, Source::Default)
    } else {
        let menu = data.iter().find_map(|d| read_text(&d.join("menu_style.ini")).and_then(|t| ini_value(&t, "fg_backend")));
        match scripts.effective("larp_fg_backend", menu) {
            Some((v, src)) if v == "streamline" || v == "sl" => (Launch::Streamline, src),
            Some((_, src)) => (Launch::Ngx, src),
            None => (Launch::Ngx, Source::Default),
        }
    };
    let setting = data.iter().find_map(|d| read_text(&d.join("settings.ini")).and_then(|t| ini_value(&t, "frame_generation")));
    let multiplier = scripts.effective("larp_frame_generation", setting).map(|(v, src)| (v, src));
    FgStatus { files, launch, user_ps1: uses_user, source, multiplier }
}

/// larp's data folders (Larp\data\<title id>), where the F10 settings are kept.
pub fn data_files(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root.join("data")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
}

/// The part of launch.ps1 after its clearing line; None for an unknown layout.
fn after_clear(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let at = clear_line(&lines)?;
    Some(lines[at + 1..].join("\n"))
}

/// The value of an active `key = value` line of an ini file, lowercased; "default" counts as unset.
pub fn ini_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .filter_map(|l| {
            let t = l.trim();
            if t.starts_with([';', '#']) {
                return None;
            }
            let (k, v) = t.split_once('=')?;
            (k.trim().eq_ignore_ascii_case(key)).then(|| v.trim().to_ascii_lowercase())
        })
        .last()
        .filter(|v| !v.is_empty() && v != "default")
}

/// The scripts launch.ps1 of this folder runs, and whether it runs user.ps1.
pub fn scripts(root: &Path) -> (Scripts, bool) {
    let launch_text = read_text(&launch_ps1(root));
    let uses_user = launch_text.as_deref().is_some_and(reads_user_ps1);
    let s = Scripts {
        launch: launch_text.as_deref().and_then(after_clear),
        user_env: if uses_user { read_text(&root.join("user.env")) } else { None },
        user_ps1: if uses_user { read_text(&user_ps1(root)) } else { None },
    };
    (s, uses_user)
}

/// A value of the F10 menu's own file (menu_style.ini), lowercased.
pub fn menu_value(root: &Path, key: &str) -> Option<String> {
    data_files(root).iter().find_map(|d| read_text(&d.join("menu_style.ini")).and_then(|t| ini_value(&t, key)))
}

/// `text` with `$env:NAME` set to `value`, or with no active line for it (None). In user.ps1 the
/// line goes at the end, in launch.ps1 right after the line that clears LARP_*. Earlier lines for
/// it become comments. None: launch.ps1 without that line.
pub fn set_var_text(text: &str, name: &str, value: Option<&str>, in_launch: bool) -> Option<String> {
    let var = format!("$env:{}", name.to_ascii_lowercase());
    let lines: Vec<&str> = text.lines().collect();
    let start = if in_launch { clear_line(&lines)? + 1 } else { 0 };
    let current = lines[start..].iter().filter_map(|l| assign_of(l, &var)).last();
    if current.as_deref() == value.map(str::to_ascii_lowercase).as_deref() {
        return Some(text.to_string());
    }
    let new_line = value.map(|v| format!("$env:{name} = '{v}'  # set by VI Tools"));
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 1);
    for (i, l) in lines.iter().enumerate() {
        if in_launch && i == start {
            out.extend(new_line.clone());
        }
        if i >= start && assign_of(l, &var).is_some() {
            // A line VI Tools wrote goes; one of the player's stays as a comment.
            if !l.contains("# set by VI Tools") {
                out.push(format!("# {l}"));
            }
        } else {
            out.push(l.to_string());
        }
    }
    if in_launch && start == lines.len() {
        out.extend(new_line.clone());
    }
    if !in_launch {
        out.extend(new_line);
    }
    let nl = newline(text);
    let mut s = out.join(nl);
    if text.ends_with('\n') || (!in_launch && !text.is_empty()) || text.is_empty() {
        s.push_str(nl);
    }
    Some(s)
}

/// The `$env:LARP_* = '...'` lines of a script with a literal value: name and value as written,
/// the last one per name.
pub fn literal_assignments(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for l in text.lines() {
        let t = l.trim_start();
        let Some(rest) = t.strip_prefix("$env:").or_else(|| t.strip_prefix("$ENV:")).or_else(|| t.strip_prefix("$Env:")) else { continue };
        let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if !name.to_ascii_uppercase().starts_with("LARP_") {
            continue;
        }
        let Some(v) = rest[name.len()..].trim_start().strip_prefix('=').map(str::trim_start) else { continue };
        let Some(q) = v.chars().next().filter(|c| *c == '\'' || *c == '"') else { continue };
        let Some(end) = v[1..].find(q) else { continue };
        let value = v[1..1 + end].to_string();
        out.retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
        out.push((name, value));
    }
    out
}

/// After going back to a launch.ps1 that does not read user.ps1: the player's LARP_* lines from
/// user.ps1 go into launch.ps1, so they keep working. Returns the lines written.
pub fn user_lines_into_launch(root: &Path) -> R<Vec<String>> {
    let Some(launch) = read_text(&launch_ps1(root)) else { return Ok(Vec::new()) };
    if reads_user_ps1(&launch) || clear_line(&launch.lines().collect::<Vec<_>>()).is_none() {
        return Ok(Vec::new());
    }
    let Some(user) = read_text(&user_ps1(root)) else { return Ok(Vec::new()) };
    let vars = literal_assignments(&user);
    if vars.is_empty() {
        return Ok(Vec::new());
    }
    let lines: Vec<String> = vars.iter().map(|(n, v)| format!("$env:{n} = '{v}'")).collect();
    let changed = rewrite_launch(root, |t| {
        let mut t = t.to_string();
        for (n, v) in &vars {
            t = set_var_text(&t, n, Some(v), true)?;
        }
        Some(t)
    })?;
    Ok(if changed { lines } else { Vec::new() })
}

/// Sets a LARP_ variable where this layout keeps own lines: user.ps1 (made if missing) or launch.ps1.
pub fn set_var(root: &Path, name: &str, value: Option<&str>) -> R<bool> {
    if read_text(&launch_ps1(root)).as_deref().is_some_and(reads_user_ps1) {
        let start = format!("{USER_HEADER}\r\n");
        rewrite(&user_ps1(root), Some(&start), |t| set_var_text(t, name, value, false))
    } else {
        rewrite_launch(root, |t| set_var_text(t, name, value, true))
    }
}

/// The scripts launch.ps1 runs, in its order: its own lines (after the clearing line), user.env, user.ps1.
pub struct Scripts {
    pub launch: Option<String>,
    pub user_env: Option<String>,
    pub user_ps1: Option<String>,
}

impl Scripts {
    /// The value a LARP_ variable (lowercase name without $env:) ends up with and where it is set;
    /// without the variable the F10 menu's value, if any.
    pub fn effective(&self, var: &str, menu: Option<String>) -> Option<(String, Source)> {
        let ps = format!("$env:{var}");
        let mut out: Option<(String, Source)> = None;
        if let Some(v) = self.launch.as_deref().and_then(|t| t.lines().filter_map(|l| assign_of(l, &ps)).last()) {
            out = Some((v, Source::LaunchPs1));
        }
        if let Some(t) = &self.user_env {
            match env_file_value(t, var) {
                Some(Some(v)) => out = Some((v, Source::UserEnv)),
                Some(None) => out = None,
                None => {}
            }
        }
        if let Some(v) = self.user_ps1.as_deref().and_then(|t| t.lines().filter_map(|l| assign_of(l, &ps)).last()) {
            out = Some((v, Source::UserPs1));
        }
        out.or_else(|| menu.map(|v| (v, Source::Menu)))
    }
}

/// What user.env does to a variable: Some(Some(value)) sets it, Some(None) takes it away (empty value).
fn env_file_value(text: &str, var: &str) -> Option<Option<String>> {
    text.lines()
        .filter_map(|l| {
            let t = l.trim();
            if t.is_empty() || t.starts_with(['#', ';']) {
                return None;
            }
            let (k, v) = t.split_once('=')?;
            if !k.trim().eq_ignore_ascii_case(var) {
                return None;
            }
            let v = v.trim();
            let v = v.strip_prefix('"').and_then(|x| x.strip_suffix('"')).or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\''))).unwrap_or(v);
            Some((!v.is_empty()).then(|| v.to_ascii_lowercase()))
        })
        .last()
}

/// The index of launch.ps1's line that clears every LARP_* variable.
fn clear_line(lines: &[&str]) -> Option<usize> {
    lines.iter().position(|l| l.contains("env:LARP_*") && l.contains("Remove-Item"))
}

/// The value an active `$env:LARP_FG_BACKEND = '...'` line sets, lowercased.
fn backend_of(line: &str) -> Option<String> {
    assign_of(line, VAR)
}

/// The quoted value an active `$env:NAME = '...'` line sets, lowercased; `var` is "$env:name" lowercase.
fn assign_of(line: &str, var: &str) -> Option<String> {
    let t = line.trim_start();
    let lower = t.to_ascii_lowercase();
    // The name must end there: $env:LARP_FG_BACKEND_X is another variable.
    if !lower.starts_with(var) || lower[var.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let v = t[var.len()..].trim_start().strip_prefix('=')?.trim_start();
    let q = v.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    let end = v[1..].find(q)?;
    Some(v[1..1 + end].to_ascii_lowercase())
}

/// The value the last active backend line of a script sets.
fn last_backend(text: &str) -> Option<String> {
    text.lines().filter_map(backend_of).last()
}

/// user.ps1 with the switch on: other backends become comments, the line goes at the end.
pub fn enable_user(text: &str) -> String {
    set_user_backend(text, true)
}

/// user.ps1 naming one backend: every other active backend line becomes a comment, the new one goes
/// at the end. Explicit for NGX too, so neither user.env nor the F10 menu picks Streamline instead.
pub fn set_user_backend(text: &str, streamline: bool) -> String {
    let want = |b: &str| if streamline { b == "streamline" || b == "sl" } else { b == "ngx" };
    if last_backend(text).is_some_and(|b| want(&b)) {
        return text.to_string();
    }
    let nl = newline(text);
    let mut s = disable(text);
    if !s.is_empty() && !s.ends_with('\n') {
        s.push_str(nl);
    }
    s.push_str(if streamline { LINE } else { NGX_LINE });
    s.push_str(nl);
    s
}

/// The LARP_* lines the player set in an old launch.ps1 (after its clearing line) that the new one does
/// not have as they are: these belong in user.ps1 now.
pub fn own_launch_lines(old: &str, new: &str) -> Vec<String> {
    let lines: Vec<&str> = old.lines().collect();
    let Some(at) = clear_line(&lines) else { return Vec::new() };
    let theirs: std::collections::HashSet<&str> = new.lines().map(str::trim).collect();
    lines[at + 1..]
        .iter()
        .map(|l| l.trim())
        .filter(|l| l.to_ascii_lowercase().starts_with("$env:larp_") && !theirs.contains(l))
        .map(str::to_string)
        .collect()
}

/// Adds lines to Larp\user.ps1 (made if missing, with BOM), skipping those already in it.
pub fn append_user_lines(root: &Path, add: &[String]) -> R<Vec<String>> {
    let p = user_ps1(root);
    let old = read_text(&p).unwrap_or_else(|| format!("{USER_HEADER}\r\n"));
    let have: std::collections::HashSet<&str> = old.lines().map(str::trim).collect();
    let nl = newline(&old);
    let mut text = old.clone();
    let mut added = Vec::new();
    for l in add.iter().filter(|l| !have.contains(l.trim())) {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push_str(nl);
        }
        text.push_str(l);
        text.push_str(nl);
        added.push(l.clone());
    }
    if !added.is_empty() {
        write_bom(&p, &text)?;
    }
    Ok(added)
}

pub fn write_bom(p: &Path, text: &str) -> R<()> {
    let mut out = vec![0xEF, 0xBB, 0xBF];
    out.extend_from_slice(text.as_bytes());
    Ok(fs::write(p, out)?)
}

/// What launch.ps1 sets after its clearing line: the last such line wins, as in PowerShell.
pub fn launch_state(text: &str) -> Launch {
    let lines: Vec<&str> = text.lines().collect();
    let Some(at) = clear_line(&lines) else { return Launch::Unknown };
    match lines[at + 1..].iter().filter_map(|l| backend_of(l)).last().as_deref() {
        Some("streamline" | "sl") => Launch::Streamline,
        _ => Launch::Ngx,
    }
}

pub fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// launch.ps1 with the switch on. None: the layout is unknown.
pub fn enable(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let at = clear_line(&lines)?;
    if launch_state(text) == Launch::Streamline {
        return Some(text.to_string());
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 1);
    for (i, l) in lines.iter().enumerate() {
        // Another backend set after the clearing line becomes a comment.
        if i > at && backend_of(l).is_some() {
            out.push(format!("# {l}"));
        } else {
            out.push(l.to_string());
        }
        if i == at {
            out.push(LINE.to_string());
        }
    }
    let nl = newline(text);
    let mut s = out.join(nl);
    if text.ends_with('\n') {
        s.push_str(nl);
    }
    Some(s)
}

/// launch.ps1 back on larp's own NGX path: every active backend line becomes a comment.
pub fn disable(text: &str) -> String {
    let nl = newline(text);
    let mut s = text.lines().map(|l| if backend_of(l).is_some() { format!("# {l}") } else { l.to_string() }).collect::<Vec<_>>().join(nl);
    if text.ends_with('\n') {
        s.push_str(nl);
    }
    s
}

/// Writes launch.ps1 anew, keeping its BOM, with a copy of the old one as launch.ps1.bak.
fn rewrite_launch(root: &Path, f: impl FnOnce(&str) -> Option<String>) -> R<bool> {
    rewrite(&launch_ps1(root), None, f)
}

/// Writes a script anew through f, keeping its BOM, with a copy of the old one as <name>.bak.
/// `new_file`: the text to start from when the file does not exist yet (it gets a BOM).
fn rewrite(p: &Path, new_file: Option<&str>, f: impl FnOnce(&str) -> Option<String>) -> R<bool> {
    let p = p.to_path_buf();
    if !p.is_file() {
        if let Some(start) = new_file {
            let new = f(start).ok_or("unknown layout")?;
            write_bom(&p, &new)?;
            return Ok(true);
        }
    }
    let bytes = fs::read(&p)?;
    let bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
    let text = String::from_utf8(if bom { bytes[3..].to_vec() } else { bytes.clone() })?;
    let new = f(&text).ok_or("launch.ps1 has an unknown layout. Add this line yourself after the line with Remove-Item env:LARP_*: $env:LARP_FG_BACKEND = 'streamline'")?;
    if new == text {
        return Ok(false);
    }
    make_writable(&p.with_extension("ps1.bak"));
    fs::write(p.with_extension("ps1.bak"), &bytes)?;
    make_writable(&p);
    let mut out = if bom { vec![0xEF, 0xBB, 0xBF] } else { Vec::new() };
    out.extend_from_slice(new.as_bytes());
    fs::write(&p, out)?;
    Ok(true)
}

pub fn apply(root: &Path, w: &Worker) -> R<String> {
    ensure_streamline(root, w)?;
    // 3. The switch: in user.ps1 from v1.3.1 on, else in launch.ps1.
    if read_text(&launch_ps1(root)).as_deref().is_some_and(reads_user_ps1) {
        let start = format!("{USER_HEADER}\r\n");
        if rewrite(&user_ps1(root), Some(&start), |t| Some(enable_user(t)))? {
            w.log("[3/3] user.ps1: set LARP_FG_BACKEND = streamline.");
        } else {
            w.log("[3/3] user.ps1 already uses Streamline.");
        }
    } else if rewrite_launch(root, enable)? {
        w.log("[3/3] Switched launch.ps1 (backup: bin\\launch.ps1.bak).");
    } else {
        w.log("[3/3] launch.ps1 already uses Streamline.");
    }
    Ok("Streamline is on. Start the game and turn on DLSS frame generation in the F10 menu.".into())
}

/// Clears the read-only flag of a file about to be replaced (fs::copy keeps it from the source).
pub fn make_writable(p: &Path) {
    if let Ok(m) = fs::metadata(p) {
        let mut perm = m.permissions();
        if perm.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = fs::set_permissions(p, perm);
        }
    }
}

/// What ensure_streamline needs before it starts: a complete Larp folder and a signed bin\dlss\nvngx_dlssg.dll.
pub fn check_streamline_source(root: &Path) -> R<()> {
    if !root.join("bin").join("larp.exe").is_file() || !launch_ps1(root).is_file() {
        return Err("not a complete Larp folder (bin\\larp.exe or bin\\launch.ps1 is missing)".into());
    }
    let dlssg = root.join("bin").join("dlss").join(DLSSG);
    if !dlssg.is_file() || !signed(&dlssg) {
        return Err(format!("{} is missing or not signed: install the FULL package first", dlssg.display()).into());
    }
    Ok(())
}

/// Streamline's DLLs and nvngx_dlssg.dll in bin\streamline, downloaded and copied as needed.
pub fn ensure_streamline(root: &Path, w: &Worker) -> R<()> {
    check_streamline_source(root)?;
    let dlssg = root.join("bin").join("dlss").join(DLSSG);
    let d = dir(root);
    fs::create_dir_all(&d)?;

    // 1. Streamline's DLLs, only those missing or not as they should be.
    let st = status(root);
    let need: Vec<&str> = st.files.iter().filter(|(n, s)| *n != DLSSG && !s.good()).map(|(n, _)| *n).collect();
    if need.is_empty() {
        w.log("[1/3] Streamline DLLs are already there.");
    } else {
        let tmp = std::env::temp_dir().join("larp-framegen-fix");
        fs::create_dir_all(&tmp)?;
        let zip_path = tmp.join(format!("streamline-sdk-v{SDK_VERSION}.zip"));
        w.log(format!("[1/3] Downloading NVIDIA Streamline {SDK_VERSION} from GitHub (about 265 MB) ..."));
        fetch(SDK_URL, &zip_path, Some(SDK_SHA256), SDK_SIZE, &format!("Streamline SDK {SDK_VERSION}"), w)?;
        let mut zip = ZipArchive::new(File::open(&zip_path)?)?;
        // Every file is read and checked before the first one is written.
        let mut got = Vec::new();
        for &(name, hash) in DLLS.iter().filter(|(n, _)| need.contains(n)) {
            let mut v = Vec::new();
            zip.by_name(&format!("bin/x64/{name}"))?.read_to_end(&mut v)?;
            if sha256(&v) != hash {
                return Err(format!("{name} in the SDK has the wrong checksum: nothing copied").into());
            }
            got.push((name, v));
        }
        for (name, v) in got {
            make_writable(&d.join(name));
            fs::write(d.join(name), v)?;
            w.log(format!("      copied {name}"));
        }
        drop(zip);
        let _ = fs::remove_dir_all(&tmp);
    }

    // 2. The frame generation model next to Streamline, the same as in bin\dlss.
    let ours = d.join(DLSSG);
    make_writable(&ours);
    if ours.is_file() && sha256_file(&ours)? == sha256_file(&dlssg)? {
        w.log(format!("[2/3] {DLSSG} is up to date."));
    } else {
        fs::copy(&dlssg, &ours)?;
        w.log(format!("[2/3] Copied {DLSSG} from bin\\dlss."));
    }

    Ok(())
}

pub fn revert(root: &Path) -> R<String> {
    if read_text(&launch_ps1(root)).as_deref().is_some_and(reads_user_ps1) {
        let start = format!("{USER_HEADER}\r\n");
        let changed = rewrite(&user_ps1(root), Some(&start), |t| Some(set_user_backend(t, false)))?;
        return Ok(if changed { "user.ps1 now sets LARP_FG_BACKEND = ngx (backup: user.ps1.bak). bin\\streamline stays." } else { "user.ps1 already uses NGX." }.into());
    }
    if rewrite_launch(root, |t| Some(disable(t)))? {
        Ok("launch.ps1 is back on larp's own NGX path (backup: bin\\launch.ps1.bak). bin\\streamline stays.".into())
    } else {
        Ok("launch.ps1 already uses the NGX path.".into())
    }
}

/// A valid Authenticode signature, as larp checks sl.interposer.dll before loading it.
#[cfg(windows)]
pub fn signed(path: &Path) -> bool {
    use windows_sys::Win32::Security::WinTrust::*;
    let file: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: file.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: filled structures that live through both calls; the second closes what the first opened.
    let code = unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    code == 0
}

#[cfg(not(windows))]
pub fn signed(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAUNCH: &str = "a\r\nGet-ChildItem env:LARP_* | ForEach-Object { Remove-Item \"env:$($_.Name)\" }\r\n$env:LARP_TRAINER = '1'\r\n$x = 1\r\n";

    #[test]
    fn switches_launch_ps1_on_and_off() {
        assert_eq!(launch_state(LAUNCH), Launch::Ngx);
        let on = enable(LAUNCH).unwrap();
        assert_eq!(launch_state(&on), Launch::Streamline);
        assert!(on.contains("\r\n$env:LARP_FG_BACKEND = 'streamline'") && on.ends_with("\r\n"));
        assert_eq!(enable(&on).unwrap(), on);
        let off = disable(&on);
        assert_eq!(launch_state(&off), Launch::Ngx);
        assert_eq!(launch_state(&enable(&off).unwrap()), Launch::Streamline);
    }

    /// The part of launch.ps1 that matters, as v1.3.0 (with a player's own lines) and v1.3.1 ship it.
    const OLD_LAUNCH: &str = "param([switch]$Intro)\r\nGet-ChildItem env:LARP_* | ForEach-Object { Remove-Item \"env:$($_.Name)\" }\r\n$env:LARP_CACHE_DIR = Join-Path $here 'cache'\r\n$env:LARP_PROMPTS = 'xbox'\r\n$env:LARP_TRAINER = '1'\r\n$env:LARP_FG_BACKEND = 'streamline'\r\n# $env:LARP_HDR = '1'\r\n";
    const NEW_LAUNCH: &str = "param([switch]$Intro)\nGet-ChildItem env:LARP_* | ForEach-Object { Remove-Item \"env:$($_.Name)\" }\n$env:LARP_CACHE_DIR = Join-Path $here 'cache'\n$env:LARP_PROMPTS = 'auto'\n$env:LARP_TRAINER = '1'\n# $env:LARP_HDR = '1'\n$userPs1 = Join-Path $here 'user.ps1'\n";

    #[test]
    fn moves_own_lines_to_user_ps1() {
        assert!(reads_user_ps1(NEW_LAUNCH) && !reads_user_ps1(OLD_LAUNCH));
        let mine = own_launch_lines(OLD_LAUNCH, NEW_LAUNCH);
        assert_eq!(mine, ["$env:LARP_PROMPTS = 'xbox'", "$env:LARP_FG_BACKEND = 'streamline'"]);
        assert_eq!(launch_state(NEW_LAUNCH), Launch::Ngx);
        assert_eq!(launch_state(OLD_LAUNCH), Launch::Streamline);
    }

    #[test]
    fn finds_where_the_backend_comes_from() {
        let launch = Some("$env:LARP_TRAINER = '1'\n$env:LARP_FG_BACKEND = 'streamline'".to_string());
        let sc = |l: Option<String>, e: Option<&str>, u: Option<&str>| Scripts { launch: l, user_env: e.map(str::to_string), user_ps1: u.map(str::to_string) };
        let none = sc(None, None, None);
        assert_eq!(none.effective("larp_fg_backend", None), None);
        assert_eq!(none.effective("larp_fg_backend", Some("streamline".into())), Some(("streamline".into(), Source::Menu)));
        assert_eq!(sc(launch.clone(), None, None).effective("larp_fg_backend", Some("ngx".into())).unwrap().1, Source::LaunchPs1);
        let s = sc(launch.clone(), Some("LARP_FG_BACKEND=ngx\n"), None);
        assert_eq!(s.effective("larp_fg_backend", None), Some(("ngx".into(), Source::UserEnv)));
        let s = sc(launch.clone(), Some("LARP_FG_BACKEND=\n"), None);
        assert_eq!(s.effective("larp_fg_backend", Some("streamline".into())).unwrap().1, Source::Menu);
        let s = sc(launch, Some("LARP_FG_BACKEND=ngx"), Some("# x\r\n$env:LARP_FG_BACKEND = 'sl'\r\n"));
        assert_eq!(s.effective("larp_fg_backend", None), Some(("sl".into(), Source::UserPs1)));
        assert_eq!(assign_of("$env:LARP_FG_BACKEND_X = 'a'", VAR), None);
        assert_eq!(ini_value("; c\nframe_generation = 2x\n", "frame_generation").as_deref(), Some("2x"));
        assert_eq!(ini_value("frame_generation = default", "frame_generation"), None);
        let ngx = set_user_backend(&enable_user(""), false);
        assert_eq!(last_backend(&ngx).as_deref(), Some("ngx"));
        assert_eq!(last_backend(&enable_user(&ngx)).as_deref(), Some("streamline"));
    }

    #[test]
    fn sets_any_variable() {
        let u = set_var_text("# x\r\n$env:LARP_MFG_UNLOCKER = '0'\r\n", "LARP_MFG_UNLOCKER", Some("1"), false).unwrap();
        assert!(u.contains("# $env:LARP_MFG_UNLOCKER = '0'") && u.ends_with("$env:LARP_MFG_UNLOCKER = '1'  # set by VI Tools\r\n"));
        assert_eq!(set_var_text(&u, "LARP_MFG_UNLOCKER", Some("1"), false).unwrap(), u);
        let off = set_var_text(&u, "LARP_MFG_UNLOCKER", None, false).unwrap();
        assert!(!off.lines().any(|l| l.starts_with("$env:LARP_MFG_UNLOCKER")));
        assert!(!off.contains("set by VI Tools"), "our own line goes, not a comment of it: {off}");
        let l = set_var_text(NEW_LAUNCH, "LARP_MFG_UNLOCKER", Some("1"), true).unwrap();
        let lines: Vec<&str> = l.lines().collect();
        assert!(lines[1].contains("Remove-Item") && lines[2].starts_with("$env:LARP_MFG_UNLOCKER = '1'"));
        assert_eq!(set_var_text("no clearing line", "LARP_X", Some("1"), true), None);
        let fresh = set_var_text("", "LARP_FG_BACKEND", Some("streamline"), false).unwrap();
        assert_eq!(last_backend(&fresh).as_deref(), Some("streamline"));
    }

    #[test]
    fn switches_user_ps1() {
        let u = enable_user("# x\r\n$env:LARP_HDR = '1'\r\n");
        assert!(u.ends_with("larpcity/larp#3757\r\n") && u.contains("$env:LARP_HDR = '1'"));
        assert_eq!(enable_user(&u), u);
        assert_eq!(last_backend(&disable(&u)), None);
        assert_eq!(enable_user("").lines().count(), 1);
    }

    #[test]
    fn reads_the_users_own_line() {
        let own = LAUNCH.replace("$env:LARP_TRAINER = '1'", "$env:LARP_FG_BACKEND = 'streamline'  # comment");
        assert_eq!(launch_state(&own), Launch::Streamline);
        let ngx = LAUNCH.replace("$env:LARP_TRAINER = '1'", "$env:LARP_FG_BACKEND = \"ngx\"");
        let on = enable(&ngx).unwrap();
        assert!(on.contains("# $env:LARP_FG_BACKEND = \"ngx\""));
        assert_eq!(launch_state(&on), Launch::Streamline);
        // Set before the clearing line it is cleared again.
        let early = format!("$env:LARP_FG_BACKEND = 'streamline'\n{LAUNCH}");
        assert_eq!(launch_state(&early), Launch::Ngx);
        assert_eq!(enable("no clearing line"), None);
    }
}

