//! The builds VI Tools manages side by side (LarpCity, Vodka, Kelvaroq, larp-more-better): which one a
//! folder holds, the version in it, its releases (GitHub, else the project's mirror) and installing a
//! release in place. LarpCity keeps its own installer (install.rs: packages per graphics card, merged
//! scripts); the others take their one Windows zip, keep the player's files and back up what they replace.
//! Builds the player adds from a repository link are "custom": their folder holds .vi-tools\source.json
//! with the name and the link, which is all VI Tools needs to find and update them.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::install::{self, agent, Asset, Release, Rollback, UA};
use crate::nv;
use crate::task::{Throttle, Worker, R};

/// Where installed zips and backups of a build are kept (LarpCity: install::STATE).
pub const STATE: &str = ".vi-tools";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    LarpCity,
    Vodka,
    Kelvaroq,
    LarpMoreBetter,
    /// Added by the player from a repository link.
    Custom,
}

/// Where a project publishes: (host, owner/repo) pairs, asked in order. github.com goes through
/// GitHub's API; any other host through the Gitea and Forgejo API, which lists releases the same way.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub hosts: Vec<(String, String)>,
}

impl Source {
    pub fn of(hosts: &[(&str, &str)]) -> Self {
        Self { hosts: hosts.iter().map(|(h, r)| (h.to_string(), r.to_string())).collect() }
    }

    /// The host and owner/repo of a repository link: "https://github.com/owner/repo",
    /// "git.example.org/owner/repo/releases", "...repo.git". Only https.
    pub fn parse(link: &str) -> Result<Self, String> {
        let l = link.trim().trim_matches('"');
        if l.starts_with("http://") {
            return Err("only https links".into());
        }
        let l = l.strip_prefix("https://").unwrap_or(l);
        let mut parts = l.split(['/', '?', '#']).filter(|p| !p.is_empty());
        let host = parts.next().unwrap_or("").to_ascii_lowercase();
        let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
        let owner = parts.next().unwrap_or("");
        let repo = parts.next().unwrap_or("").trim_end_matches(".git");
        let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && s != "." && s != "..";
        if !host.contains('.') || !ok(&host) || !ok(owner) || !ok(repo) {
            return Err(format!("not a repository link: {link} (like https://github.com/owner/repo)"));
        }
        Ok(Self::of(&[(&host, &format!("{owner}/{repo}"))]))
    }

    /// The first host's repo, for messages: "github.com/owner/repo".
    pub fn label(&self) -> String {
        self.hosts.first().map_or(String::new(), |(h, r)| format!("{h}/{r}"))
    }

    /// The repository's last name: "larp-more-better" of larp-more-better/larp-more-better.
    pub fn repo_name(&self) -> &str {
        self.hosts.first().and_then(|(_, r)| r.rsplit('/').next()).unwrap_or("")
    }

    /// Only files from the project's own release pages are downloaded, whatever URL a list names.
    pub fn owns(&self, url: &str) -> bool {
        let url = url.to_ascii_lowercase();
        self.hosts.iter().any(|(host, repo)| url.starts_with(&format!("https://{host}/{repo}/releases/download/").to_ascii_lowercase()))
    }

    /// The release page of `tag` on the host the list came from.
    pub fn page(&self, host: &str, tag: &str) -> String {
        let repo = self.hosts.iter().find(|(h, _)| h == host).or(self.hosts.first()).map_or("", |(_, r)| r.as_str());
        format!("https://{host}/{repo}/releases/tag/{tag}")
    }
}

/// What .vi-tools\source.json of a custom build holds.
#[derive(Serialize, Deserialize)]
struct SourceFile {
    name: String,
    repo: String,
}

pub const SOURCE_FILE: &str = "source.json";
/// The version a custom build has: what VI Tools installed last (or rolled back to).
const VERSION_FILE: &str = "installed.txt";

/// A custom build: its name, where it publishes, and its programs (paths below its folder).
#[derive(Debug, PartialEq)]
pub struct Custom {
    pub name: String,
    pub source: Source,
    pub exes: Vec<String>,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::LarpCity => "LarpCity",
            Kind::Vodka => "Vodka",
            Kind::Kelvaroq => "Kelvaroq",
            Kind::LarpMoreBetter => "larp-more-better",
            Kind::Custom => "Custom",
        }
    }

    pub fn source(self) -> Source {
        match self {
            Kind::LarpCity => Source::of(&[("github.com", install::REPO), ("git.larpcity.xyz", install::REPO)]),
            Kind::Vodka => Source::of(&[("github.com", "skuza-oss/vodka"), ("git.gtahub.st", "skuza/vodka")]),
            Kind::Kelvaroq => Source::of(&[("github.com", "fablinoo/kelvaroq")]),
            Kind::LarpMoreBetter => Source::of(&[("github.com", "larp-more-better/larp-more-better"), ("git.gtahub.st", "larp-more-better/larp-more-better")]),
            Kind::Custom => Source::of(&[]),
        }
    }

    /// The programs whose NVIDIA profile matters, and the profile they go into when none holds them.
    /// The profile names are the ones the projects' own tools use.
    pub fn nv(self) -> nv::Target {
        match self {
            Kind::LarpCity => nv::Target::new("Larp (shader heap)", &["larp.exe"]),
            Kind::Vodka => nv::Target::new("VODKA (G-SYNC)", &["vodka.exe"]),
            Kind::Kelvaroq => nv::Target::new("Kelvaroq", &["kelvaroq-engine.exe"]),
            Kind::LarpMoreBetter => nv::Target::new("Larp (shader heap)", &["larp.exe", "larp-znver5.exe"]),
            Kind::Custom => nv::Target::new("", &[]),
        }
    }

    /// Kelvaroq's launcher writes its profile's shader heap itself and would undo a change from here.
    pub fn sets_heap(self) -> bool {
        self != Kind::Kelvaroq
    }

    /// The programs that hold the build's files open while it runs.
    fn programs(self) -> &'static [&'static str] {
        match self {
            Kind::LarpCity => &["bin/larp.exe"],
            Kind::Vodka => &["vodka.exe", "vodka-launcher.exe"],
            Kind::Kelvaroq => &["Kelvaroq.exe", "kelvaroq-desktop.exe", "native/kelvaroq-engine.exe"],
            Kind::LarpMoreBetter => &["bin/larp.exe", "bin/larp-znver5.exe", "larp-launcher.exe"],
            Kind::Custom => &[],
        }
    }

    /// Which build `dir` holds. Both larps have bin\larp.exe: BUILD.txt tells them apart.
    pub fn detect(dir: &Path) -> Option<Kind> {
        let build = first_line(&dir.join("BUILD.txt")).unwrap_or_default().to_ascii_lowercase();
        if build.starts_with("larpcity") && dir.join("bin").join("larp.exe").is_file() {
            Some(Kind::LarpCity)
        } else if build.starts_with("larp-more-better") || first_line(&dir.join("bin").join("BUILD.txt")).is_some_and(|l| l.to_ascii_lowercase().starts_with("larpmorebetter")) {
            Some(Kind::LarpMoreBetter)
        } else if dir.join("vodka.exe").is_file() {
            Some(Kind::Vodka)
        } else if dir.join("Kelvaroq.exe").is_file() && dir.join("kelvaroq-files.json").is_file() {
            Some(Kind::Kelvaroq)
        } else {
            None
        }
    }

    /// The version in `dir`, as the build itself names it: "## 0.7.7 - ..." at the top of Vodka's
    /// CHANGELOG.md, "# Kelvaroq 0.3.1-test.46" in RELEASE_NOTES.md, BUILD.txt for both larps. larp-more-better's bin\version.json
    /// comes first: from 0.7.0 on its package has no BUILD.txt beside the launcher.
    pub fn installed(self, dir: &Path) -> Option<String> {
        match self {
            Kind::LarpCity => install::installed_tag(dir),
            Kind::LarpMoreBetter => fs::read(dir.join("bin").join("version.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()?.get("version")?.as_str().map(str::to_string))
                .or_else(|| install::parse_tag(&first_line(&dir.join("BUILD.txt"))?)),
            Kind::Vodka => fs::read_to_string(dir.join("CHANGELOG.md")).ok()?.lines().find_map(|l| l.strip_prefix("## ")?.split_whitespace().next().map(str::to_string)),
            Kind::Kelvaroq => first_line(&dir.join("RELEASE_NOTES.md"))?.split_whitespace().last().map(str::to_string),
            Kind::Custom => first_line(&dir.join(STATE).join(VERSION_FILE)).filter(|s| !s.is_empty()),
        }
    }

    /// The release's Windows zip (LarpCity's are per graphics card: install::asset).
    // shortcut: git.gtahub.st splits larp-more-better's zip into .zip.001 parts, so its fallback list offers no package; join the parts if GitHub goes away.
    pub fn asset(self, r: &Release) -> Option<&Asset> {
        r.assets.iter().find(|a| match self {
            Kind::Vodka => a.name == "vodka-win64.zip",
            Kind::Kelvaroq => a.name.ends_with("-windows-x64.zip"),
            // 0.6: larp-more-better-v0.6.3-universal.zip; 0.7: LarpMoreBetter-0.7.0-hotfix1.zip (the -dropin one only patches a 0.7.0 folder).
            Kind::LarpMoreBetter => a.name.ends_with("-universal.zip") || (a.name.starts_with("LarpMoreBetter-") && a.name.ends_with(".zip") && !a.name.ends_with("-dropin.zip")),
            Kind::LarpCity => false,
            Kind::Custom => windows_zip(&a.name),
        })
    }

    /// Files and folders of the player: kept when they exist, whatever the zip has.
    fn protected(self) -> fn(&str) -> bool {
        match self {
            Kind::Vodka => |rel| {
                ["cache/", "data/", "logs/", "mods/", "webview/", "Kerosene-backup/", ".vi-tools/"].iter().any(|p| rel.starts_with(p))
                    || ["launcher-config.json", "launcher-window.json", "bindings.ini", "xinput1_4.dll"].contains(&rel)
            },
            Kind::LarpMoreBetter => |rel| {
                ["data/", "cache", "logs/", "mods/", "screenshots/", "settings-backup/", "hdrcalibration/", "controls/", ".vi-tools/"].iter().any(|p| rel.starts_with(p))
                    || ["game-dir.txt", "options.ini", "controls.ini", "env.ini", "launcher.ini", "bindings.ini", "user.ps1", "user.env"].contains(&rel)
            },
            Kind::Kelvaroq | Kind::LarpCity => |rel| rel.starts_with(".vi-tools/") || rel.starts_with(".larp-updater/"),
            // A project VI Tools does not know: the usual folders of a player, and every settings file kept as it is.
            Kind::Custom => |rel| {
                ["cache", "data/", "logs/", "mods/", "saves/", "screenshots/", ".vi-tools/"].iter().any(|p| rel.starts_with(p))
                    || [".ini", ".cfg", ".env"].iter().any(|e| rel.to_ascii_lowercase().ends_with(e))
                    || ["game-dir.txt", "user.ps1", "launcher-config.json"].contains(&rel)
            },
        }
    }

    /// Folders the package owns: a file in them the new package does not have goes (into the backup),
    /// so no replacement shader of an older version stays.
    fn owned(self) -> &'static [&'static str] {
        match self {
            Kind::Vodka => &["shader-replace/"],
            // What older packages had and newer ones dropped: the 0.5 shader pack (0.6.3 warns that its .dxil
            // files override the native shaders) and the 0.6 scripts, which 0.7's larp-launcher.exe replaces.
            Kind::LarpMoreBetter => &[
                "bin/shader-replace/", "bin/launch.ps1", "bin/launcher.ps1", "bin/configure.ps1", "bin/setup.ps1", "bin/updater.ps1", "bin/buildview.ps1", "bin/display.ps1",
                "bin/dlssversions.ps1", "bin/gamesettings.ps1", "bin/hdrshots.ps1", "bin/saves.ps1", "bin/tracks.ps1", "configure.cmd", "high-end-pc.cmd", "launcher.cmd",
                "ps5-pro.cmd", "series-s.cmd", "series-x.cmd", "BUILD.txt",
            ],
            _ => &[],
        }
    }
}

fn first_line(p: &Path) -> Option<String> {
    Some(fs::read_to_string(p).ok()?.trim_start_matches('\u{feff}').lines().next()?.trim().to_string())
}

/// "v0.7.7" and "0.7.7" name the same version.
pub fn same_version(a: &str, b: &str) -> bool {
    a.trim().trim_start_matches('v') == b.trim().trim_start_matches('v')
}

/// A Windows zip by its name, for a project VI Tools does not know: no source, Linux, macOS or symbols.
fn windows_zip(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".zip") && !["source", "src", "linux", "macos", "darwin", "osx", "android", "symbols", "pdb", "debug"].iter().any(|x| n.contains(x))
}

/// The Windows zip of a custom build's release: one that names Windows if any does, else the only zip.
fn custom_asset(r: &Release) -> Option<&Asset> {
    let zips: Vec<&Asset> = r.assets.iter().filter(|a| windows_zip(&a.name)).collect();
    let windows = |a: &&&Asset| ["win", "x64", "x86_64"].iter().any(|x| a.name.to_ascii_lowercase().contains(x));
    zips.iter().find(windows).or(if zips.len() == 1 { zips.first() } else { None }).copied()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Build {
    pub kind: Kind,
    pub dir: PathBuf,
    /// For Kind::Custom: what source.json says.
    pub custom: Option<Arc<Custom>>,
}

impl Build {
    pub fn fixed(kind: Kind, dir: PathBuf) -> Self {
        Self { kind, dir, custom: None }
    }

    /// The build in `dir`: a custom one by its source.json, else one VI Tools knows by its files.
    pub fn open(dir: &Path) -> Option<Self> {
        if let Some(f) = fs::read(dir.join(STATE).join(SOURCE_FILE)).ok().and_then(|b| serde_json::from_slice::<SourceFile>(&b).ok()) {
            let source = Source::parse(&f.repo).ok()?;
            let custom = Custom { name: f.name, source, exes: programs_in(dir) };
            return Some(Self { kind: Kind::Custom, dir: dir.to_path_buf(), custom: Some(Arc::new(custom)) });
        }
        Kind::detect(dir).map(|k| Self::fixed(k, dir.to_path_buf()))
    }

    pub fn name(&self) -> &str {
        // VODKA-Setup.exe leaves Uninstall.exe beside vodka.exe; the portable zip has none.
        if self.kind == Kind::Vodka && self.dir.join("Uninstall.exe").is_file() {
            return "Vodka (Setup)";
        }
        self.custom.as_ref().map_or(self.kind.name(), |c| c.name.as_str())
    }

    pub fn source(&self) -> Source {
        self.custom.as_ref().map_or_else(|| self.kind.source(), |c| c.source.clone())
    }

    /// The programs whose NVIDIA profile matters; a custom build's go into a profile of its name.
    pub fn nv(&self) -> nv::Target {
        match &self.custom {
            None => self.kind.nv(),
            Some(c) => {
                let names: Vec<&str> = c.exes.iter().filter_map(|p| p.rsplit('/').next()).collect();
                nv::Target::new(&c.name, &names)
            }
        }
    }

    pub fn asset<'a>(&self, r: &'a Release) -> Option<&'a Asset> {
        if self.kind == Kind::Custom { custom_asset(r) } else { self.kind.asset(r) }
    }

    pub fn installed(&self) -> Option<String> {
        self.kind.installed(&self.dir)
    }

    /// The program of the build that runs now, if one does.
    pub fn running(&self) -> Option<String> {
        let progs: Vec<String> = match &self.custom {
            Some(c) => c.exes.clone(),
            None => self.kind.programs().iter().map(|p| p.to_string()).collect(),
        };
        progs.into_iter().find(|p| matches!(fs::OpenOptions::new().write(true).open(self.dir.join(p)), Err(e) if e.raw_os_error() == Some(32)))
    }

    /// The ways to start the build, as its README describes them: its launcher, and the game straight
    /// away with the launcher's settings. Only those whose program is there.
    pub fn starts(&self) -> Vec<(&'static str, Start)> {
        let exe = |p: &str, args: &[&'static str]| Start::Exe(self.dir.join(p), args.to_vec());
        let v = match self.kind {
            // No launcher: series-x.cmd and series-s.cmd start the game.
            Kind::LarpCity => vec![("Play Series X", exe("series-x.cmd", &[])), ("Play Series S", exe("series-s.cmd", &[]))],
            // --play: the launcher's Quick Play, with its settings and no window.
            Kind::Vodka => vec![("Play", exe("vodka-launcher.exe", &["--play"])), ("Launcher", exe("vodka-launcher.exe", &[]))],
            // shortcut: plays the first game of Kelvaroq's library; pass its path once the library holds more than one.
            Kind::Kelvaroq => vec![("Play", Start::Hidden(self.dir.join("kelvaroq-cli.exe"), vec!["launch", "1"])), ("Launcher", exe("Kelvaroq.exe", &[]))],
            // launch.ps1 without -Profile takes the preset saved in the launcher.
            // 0.7 on: larp-launcher.exe --play, as its README says.
            Kind::LarpMoreBetter if !self.dir.join("bin").join("launch.ps1").is_file() => vec![("Play", exe("larp-launcher.exe", &["--play"])), ("Launcher", exe("larp-launcher.exe", &[]))],
            Kind::LarpMoreBetter => vec![("Play", Start::Script(self.dir.join("bin").join("launch.ps1"))), ("Launcher", exe("larp-launcher.exe", &[]))],
            Kind::Custom => self.custom.iter().flat_map(|c| c.exes.last()).map(|p| (if p.to_ascii_lowercase().contains("launcher") { "Launcher" } else { "Start" }, exe(p, &[]))).collect(),
        };
        v.into_iter().filter(|(_, s)| s.program().is_file()).collect()
    }

    fn backups(&self) -> PathBuf {
        self.dir.join(STATE).join("backup")
    }

    /// The last install, if it can be taken back.
    pub fn last_install(&self) -> Option<Rollback> {
        install::last_in(&self.backups(), self.installed().as_deref())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    /// A program (or .cmd) with its arguments; console programs get a window of their own.
    Exe(PathBuf, Vec<&'static str>),
    /// A console program without its window.
    Hidden(PathBuf, Vec<&'static str>),
    /// A PowerShell script in a window that waits for a key at the end, as the builds' .cmd files do.
    Script(PathBuf),
}

impl Start {
    pub fn program(&self) -> &Path {
        match self {
            Start::Exe(p, _) | Start::Hidden(p, _) | Start::Script(p) => p,
        }
    }

    /// Starts it in `dir` and does not wait.
    #[cfg(windows)]
    pub fn run(&self, dir: &Path) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = match self {
            Start::Exe(p, args) => {
                let mut c = std::process::Command::new(p);
                c.args(args);
                c
            }
            Start::Hidden(p, args) => {
                let mut c = std::process::Command::new(p);
                c.args(args).creation_flags(CREATE_NO_WINDOW);
                c
            }
            Start::Script(p) => {
                let mut c = std::process::Command::new("cmd.exe");
                c.raw_arg(format!("/c powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\" & pause", p.display()));
                c
            }
        };
        c.current_dir(dir).spawn().map(drop)
    }

    #[cfg(not(windows))]
    pub fn run(&self, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("Windows only"))
    }
}

/// The folders where VI Tools looks for builds: the given ones, its own folder and the one above.
pub fn bases(args: &[String]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = args.iter().map(PathBuf::from).filter(|p| p.is_dir()).collect();
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        v.extend(d.parent().map(Path::to_path_buf));
        v.push(d);
    }
    v.extend(vodka_setup_dir().filter(|d| d.join("vodka.exe").is_file()));
    v
}

/// Where VODKA-Setup.exe installs for this user: the folder it noted in HKCU\Software\VODKA, else its
/// default %LOCALAPPDATA%\VODKA.
fn vodka_setup_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
        let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (key, value) = (w("Software\\VODKA"), w("InstallDir"));
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: valid NUL-terminated names; buf holds len bytes.
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        if r == 0 {
            let s = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
            if !s.is_empty() {
                return Some(PathBuf::from(s));
            }
        }
    }
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("VODKA"))
}

/// Every build in a base folder, its Builds folder, or one level below either; LarpCity first.
pub fn scan(bases: &[PathBuf]) -> Vec<Build> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for base in bases {
        for d in [base.clone(), base.join("Builds")] {
            let children = fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir());
            for dir in std::iter::once(d.clone()).chain(children) {
                let Some(b) = Build::open(&dir) else { continue };
                let key = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
                if seen.insert(key) {
                    out.push(b);
                }
            }
        }
    }
    let order = |k: Kind| [Kind::LarpCity, Kind::Vodka, Kind::Kelvaroq, Kind::LarpMoreBetter, Kind::Custom].iter().position(|x| *x == k);
    out.sort_by(|a, b| (order(a.kind), &a.dir).cmp(&(order(b.kind), &b.dir)));
    out
}

/// The .exe files in a folder and its bin folder, by their path below it; launchers last, installers left out.
fn programs_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = ["", "bin/"]
        .iter()
        .flat_map(|sub| {
            fs::read_dir(dir.join(sub)).into_iter().flatten().flatten().filter_map(move |e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let l = n.to_ascii_lowercase();
                (l.ends_with(".exe") && !["setup", "unins", "crash", "vc_redist", "updater"].iter().any(|x| l.contains(x))).then(|| format!("{sub}{n}"))
            })
        })
        .collect();
    v.sort_by_key(|p| (p.to_ascii_lowercase().contains("launcher"), p.to_ascii_lowercase()));
    v
}

/// Adds the project at `link` as a build in `builds_dir`\<name>: source.json first, so the folder is a
/// build even when the download fails, then its newest release with a Windows zip.
pub fn add(builds_dir: &Path, name: &str, link: &str, w: &Worker) -> R<String> {
    let source = Source::parse(link)?;
    let name = match name.trim() {
        "" => source.repo_name().to_string(),
        n => n.to_string(),
    };
    if name.is_empty() || name.starts_with('.') || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(format!("\"{name}\" cannot be a folder name").into());
    }
    let dir = builds_dir.join(&name);
    if dir.exists() && fs::read_dir(&dir)?.next().is_some() {
        return Err(format!("{} exists already and is not empty", dir.display()).into());
    }
    w.log(format!("Asking {} for its releases ...", source.label()));
    let (_, list) = fetch_releases(source.clone(), w)?;
    let rel = list
        .iter()
        .find(|r| !r.prerelease && custom_asset(r).is_some())
        .or_else(|| list.iter().find(|r| custom_asset(r).is_some()))
        .ok_or(format!("no release of {} has a Windows zip VI Tools can tell apart", source.label()))?;
    fs::create_dir_all(dir.join(STATE))?;
    let file = SourceFile { name: name.clone(), repo: format!("https://{}", source.label()) };
    fs::write(dir.join(STATE).join(SOURCE_FILE), serde_json::to_vec_pretty(&file)?)?;
    let b = Build::open(&dir).ok_or("source.json could not be read back")?;
    install(&b, rel, w).map_err(|e| format!("{name} is in the list, but the install failed: {e}").into())
}

/// The release list, newest first, from each host in turn; and the host it came from.
pub fn fetch_releases(src: Source, w: &Worker) -> Result<(String, Vec<Release>), String> {
    // shortcut: one page (100 on GitHub, 50 on Gitea); an installed version older than that shows as unknown.
    let get = |url: &str| -> R<Vec<Release>> {
        let mut v: Vec<Release> = agent().get(url).set("User-Agent", UA).set("Accept", "application/vnd.github+json").call()?.into_json()?;
        v.retain(|r| !r.draft);
        if v.is_empty() {
            return Err("no releases".into());
        }
        v.sort_by(|a, b| b.published_at.cmp(&a.published_at));
        Ok(v)
    };
    let mut errors = Vec::new();
    for (i, (host, repo)) in src.hosts.iter().enumerate() {
        let url = if host == "github.com" { format!("https://api.github.com/repos/{repo}/releases?per_page=100") } else { format!("https://{host}/api/v1/repos/{repo}/releases?limit=50") };
        match get(&url) {
            Ok(v) => return Ok((host.clone(), v)),
            Err(e) => {
                if let Some((next, _)) = src.hosts.get(i + 1) {
                    w.warn(format!("{host}/{repo}: {e}. Trying {next} instead."));
                }
                errors.push(format!("{host}: {e}"));
            }
        }
    }
    Err(if errors.is_empty() { "no source".into() } else { errors.join("; ") })
}

/// Downloads a release file from the project's own pages, checked against the SHA-256 GitHub lists
/// for it or, on a mirror, against the release's *SHA256SUMS.txt. Without either nothing is installed.
pub fn download(src: Source, r: &Release, a: &Asset, dest: &Path, w: &Worker) -> R<()> {
    if !src.owns(&a.browser_download_url) {
        return Err(format!("{} is not on {}'s release pages: not downloaded", a.browser_download_url, src.label()).into());
    }
    let sha = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).map(str::to_string).or_else(|| {
        let sums = r.assets.iter().find(|s| s.name.ends_with("SHA256SUMS.txt") && src.owns(&s.browser_download_url))?;
        install::sum_for(&agent().get(&sums.browser_download_url).set("User-Agent", UA).call().ok()?.into_string().ok()?, &a.name)
    });
    let sha = sha.ok_or(format!("no SHA-256 published for {}: not installed", a.name))?;
    install::fetch(&a.browser_download_url, dest, Some(&sha), a.size, &a.name, w)
}

/// The one folder every entry of a zip is in ("Kelvaroq-0.3.1-test.46/"), or "" when they are not.
fn common_top(names: &[String]) -> String {
    let top = |n: &String| n.split_once('/').map(|(t, _)| format!("{t}/"));
    match names.first().and_then(top) {
        Some(t) if names.iter().all(|n| n.starts_with(&t)) => t,
        _ => String::new(),
    }
}

/// Installs `rel` into the build: files the player keeps stay, every replaced file goes to
/// .vi-tools\backup, and the files it adds are noted for a rollback.
pub fn install(b: &Build, rel: &Release, w: &Worker) -> R<String> {
    if let Some(p) = b.running() {
        return Err(format!("{p} is running: close it first").into());
    }
    let a = b.asset(rel).ok_or("this release has no Windows package")?;
    let state = b.dir.join(STATE);
    fs::create_dir_all(&state)?;
    let zip_path = state.join(&a.name);
    download(b.source(), rel, a, &zip_path, w)?;

    let from = b.installed().unwrap_or("unknown".into());
    let mut backup = b.backups().join(format!("{from}_to_{}", rel.tag_name));
    for n in 2.. {
        if !backup.exists() {
            break;
        }
        backup = b.backups().join(format!("{from}_to_{}_{n}", rel.tag_name));
    }
    w.log(format!("Unpacking {} into {} ...", a.name, b.dir.display()));
    let s = apply(&b.dir, &zip_path, b.kind, &backup, w)?;
    fs::write(state.join(VERSION_FILE), &rel.tag_name)?;
    // The journal names versions as installed() reads them, which a rollback compares with.
    let to = b.installed().unwrap_or(rel.tag_name.clone());
    install::write_journal(&backup, &from, &to, true, &s.added)?;

    // Keep only the zip just installed.
    for e in fs::read_dir(&state)?.flatten() {
        let p = e.path();
        if p.is_file() && p != zip_path && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) {
            let _ = fs::remove_file(p);
        }
    }
    w.ok(format!("{} {} installed: {} added, {} replaced, {} outdated removed, {} of yours kept.", b.name(), rel.tag_name, s.added.len(), s.replaced, s.removed, s.kept));
    w.log(format!("Backup for a rollback: {}", backup.display()));
    Ok(format!("{} {} installed", b.name(), rel.tag_name))
}

#[derive(Default)]
struct Summary {
    added: Vec<String>,
    replaced: usize,
    removed: usize,
    kept: usize,
}

fn apply(root: &Path, zip_path: &Path, kind: Kind, backup: &Path, w: &Worker) -> R<Summary> {
    let save = |rel: &str| -> R<()> {
        let dst = backup.join(rel);
        fs::create_dir_all(dst.parent().unwrap())?;
        fs::copy(root.join(rel), dst)?;
        Ok(())
    };
    let protected = kind.protected();
    let mut zip = ZipArchive::new(File::open(zip_path)?)?;
    let top = common_top(&zip.file_names().map(|n| n.replace('\\', "/")).collect::<Vec<_>>());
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
            let p = p.to_string_lossy().replace('\\', "/");
            let Some(r) = p.strip_prefix(&top) else { continue };
            if e.is_dir() || r.is_empty() {
                continue;
            }
            let mut v = Vec::new();
            e.read_to_end(&mut v)?;
            (r.to_string(), v)
        };
        seen.insert(rel.clone());
        let dst = root.join(&rel);
        match fs::read(&dst) {
            Ok(local) if local == new => continue,
            Ok(_) if protected(&rel) => s.kept += 1,
            Ok(_) => {
                save(&rel)?;
                crate::fgfix::make_writable(&dst);
                fs::write(&dst, &new)?;
                s.replaced += 1;
            }
            Err(_) => {
                fs::create_dir_all(dst.parent().unwrap())?;
                fs::write(&dst, &new)?;
                s.added.push(rel);
            }
        }
    }
    for dir in kind.owned() {
        for rel in files_below(root, dir) {
            if !seen.contains(&rel) {
                save(&rel)?;
                fs::remove_file(root.join(&rel))?;
                s.removed += 1;
            }
        }
    }
    Ok(s)
}

/// The files below root\dir, by their path below root with forward slashes.
fn files_below(root: &Path, dir: &str) -> Vec<String> {
    if root.join(dir).is_file() {
        return vec![dir.to_string()];
    }
    let mut out = Vec::new();
    let mut stack = vec![root.join(dir)];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(r) = p.strip_prefix(root) {
                out.push(r.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out
}

/// Takes the build's last install back.
pub fn roll_back(b: &Build, w: &Worker) -> R<String> {
    if let Some(p) = b.running() {
        return Err(format!("{p} is running: close it first").into());
    }
    let r = b.last_install().ok_or("there is no install to roll back")?;
    install::restore(&b.dir, &r, b.kind.protected(), w)?;
    if b.kind == Kind::Custom {
        fs::write(b.dir.join(STATE).join(VERSION_FILE), &r.from)?;
    }
    Ok(format!("{} rolled back from {} to {}", b.name(), r.to, r.from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vi-tools-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn starts_what_is_there() {
        let d = tmp("starts");
        for f in ["series-x.cmd", "vodka-launcher.exe", "bin/launch.ps1"] {
            fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            fs::write(d.join(f), "").unwrap();
        }
        let labels = |k| Build::fixed(k, d.clone()).starts().into_iter().map(|(l, _)| l).collect::<Vec<_>>();
        assert_eq!(labels(Kind::LarpCity), ["Play Series X"]);
        assert_eq!(labels(Kind::Vodka), ["Play", "Launcher"]);
        assert_eq!(Build::fixed(Kind::Vodka, d.clone()).starts()[0].1, Start::Exe(d.join("vodka-launcher.exe"), vec!["--play"]));
        assert_eq!(labels(Kind::LarpMoreBetter), ["Play"]);
        assert!(labels(Kind::Kelvaroq).is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    fn put(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    #[test]
    fn detects_builds_and_versions() {
        let d = tmp("detect");
        put(&d.join("Larp"), "bin/larp.exe", "");
        put(&d.join("Larp"), "BUILD.txt", "LarpCity v1.3.1 - Windows NVIDIA (UPDATE)\r\n");
        put(&d.join("lmb"), "bin/larp.exe", "");
        put(&d.join("lmb"), "BUILD.txt", "larp-more-better v0.6.2 for Windows x64\n");
        put(&d.join("Vodka"), "vodka.exe", "");
        put(&d.join("Vodka"), "CHANGELOG.md", "# Changelog\n\n## 0.7.7 - Shareable profiles\n\n## 0.7.6 - x\n");
        put(&d.join("Kelvaroq"), "Kelvaroq.exe", "");
        put(&d.join("Kelvaroq"), "kelvaroq-files.json", "{}");
        put(&d.join("Kelvaroq"), "RELEASE_NOTES.md", "# Kelvaroq 0.3.1-test.46\n");
        put(&d.join("other"), "bin/larp.exe", "");
        let found: Vec<(Kind, Option<String>)> = scan(&[d.clone()]).into_iter().map(|b| (b.kind, b.installed())).collect();
        let v = |s: &str| Some(s.to_string());
        assert_eq!(found, [(Kind::LarpCity, v("v1.3.1")), (Kind::Vodka, v("0.7.7")), (Kind::Kelvaroq, v("0.3.1-test.46")), (Kind::LarpMoreBetter, v("v0.6.2"))]);
        assert!(same_version("v0.7.7", "0.7.7") && !same_version("v0.7.7", "0.7.6"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn downloads_only_from_the_project() {
        let s = Kind::LarpMoreBetter.source();
        assert!(s.owns("https://github.com/larp-more-better/larp-more-better/releases/download/v0.6.3/x.zip"));
        assert!(s.owns("https://git.gtahub.st/larp-more-better/larp-more-better/releases/download/v0.6.3/x.zip"));
        assert!(!s.owns("https://github.com/someone/larp-more-better/releases/download/v0.6.3/x.zip"));
        assert!(!s.owns("https://git.gtahub.st.evil.example/larp-more-better/larp-more-better/releases/download/x.zip"));
        assert!(!Kind::Kelvaroq.source().owns("http://github.com/fablinoo/kelvaroq/releases/download/x.zip"));
        assert_eq!(s.page("git.gtahub.st", "v0.6.3"), "https://git.gtahub.st/larp-more-better/larp-more-better/releases/tag/v0.6.3");
    }

    #[test]
    fn finds_the_zips_top_folder() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(common_top(&n(&["K-1/a.exe", "K-1/docs/b.md"])), "K-1/");
        assert_eq!(common_top(&n(&["vodka.exe", "shader-replace/x"])), "");
        assert_eq!(common_top(&n(&["a/x", "b/y"])), "");
    }

    /// Vodka 0.7.6 to 0.7.7 from a zip already in .vi-tools, then a rollback.
    #[test]
    fn installs_and_rolls_back() {
        let root = tmp("vodka");
        put(&root, "vodka.exe", "exe 6");
        put(&root, "CHANGELOG.md", "## 0.7.6 - x\n");
        put(&root, "launcher-config.json", "mine");
        put(&root, "shader-replace/old.dxil", "old");
        put(&root, "shader-replace/kept.dxil", "same");
        let zip_path = root.join(STATE).join("vodka-win64.zip");
        fs::create_dir_all(zip_path.parent().unwrap()).unwrap();
        let mut z = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        for (rel, t) in [("vodka.exe", "exe 7"), ("CHANGELOG.md", "## 0.7.7 - y\n"), ("launcher-config.json", "theirs"), ("shader-replace/kept.dxil", "same"), ("scripts/new.ps1", "new")] {
            z.start_file(rel, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(t.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let digest = format!("sha256:{}", install::sha256_file(&zip_path).unwrap());
        let asset = Asset { name: "vodka-win64.zip".into(), size: fs::metadata(&zip_path).unwrap().len(), browser_download_url: "https://github.com/skuza-oss/vodka/releases/download/v0.7.7/vodka-win64.zip".into(), digest: Some(digest) };
        let rel = Release { tag_name: "v0.7.7".into(), name: None, prerelease: false, draft: false, published_at: None, body: None, assets: vec![asset] };
        let b = Build::fixed(Kind::Vodka, root.clone());
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let read = |rel: &str| fs::read_to_string(root.join(rel)).ok();

        install(&b, &rel, &w).unwrap();
        assert_eq!(b.installed().as_deref(), Some("0.7.7"));
        assert_eq!(read("launcher-config.json").as_deref(), Some("mine"));
        assert_eq!(read("scripts/new.ps1").as_deref(), Some("new"));
        assert!(read("shader-replace/old.dxil").is_none() && read("shader-replace/kept.dxil").is_some());
        let r = b.last_install().unwrap();
        assert_eq!((r.from.as_str(), r.to.as_str()), ("0.7.6", "0.7.7"));

        roll_back(&b, &w).unwrap();
        assert_eq!(b.installed().as_deref(), Some("0.7.6"));
        assert_eq!(read("vodka.exe").as_deref(), Some("exe 6"));
        assert_eq!(read("shader-replace/old.dxil").as_deref(), Some("old"));
        assert!(read("scripts/new.ps1").is_none());
        assert!(b.last_install().is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn upgrades_larp_more_better_to_its_new_package() {
        let root = tmp("lmb07");
        put(&root, "BUILD.txt", "larp-more-better v0.6.3 for Windows x64\n");
        put(&root, "bin/version.json", r#"{"version": "v0.6.3"}"#);
        put(&root, "bin/launch.ps1", "old");
        put(&root, "series-x.cmd", "old");
        put(&root, "bin/shader-replace/a.dxil", "0.5 pack");
        put(&root, "options.ini", "mine");
        put(&root, "data/7952987A/saves/x", "save");
        let name = "LarpMoreBetter-0.7.0-hotfix1.zip";
        let zip_path = root.join(STATE).join(name);
        fs::create_dir_all(zip_path.parent().unwrap()).unwrap();
        let mut z = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        let top = "LarpMoreBetter-0.7.0-hotfix1/";
        for (rel, t) in [("larp-launcher.exe", "7"), ("bin/BUILD.txt", "LarpMoreBetter 0.7.0-hotfix1 for Windows x64\n"), ("bin/version.json", r#"{"version": "0.7.0-hotfix1"}"#), ("bin/shader-replace/MANIFEST.json", "{}")] {
            z.start_file(format!("{top}{rel}"), zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(t.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let digest = format!("sha256:{}", install::sha256_file(&zip_path).unwrap());
        let url = format!("https://github.com/larp-more-better/larp-more-better/releases/download/v0.7.0-hotfix1/{name}");
        let dropin = Asset { name: "LarpMoreBetter-0.7.0-hotfix1-dropin.zip".into(), size: 1, browser_download_url: url.clone(), digest: None };
        let asset = Asset { name: name.into(), size: fs::metadata(&zip_path).unwrap().len(), browser_download_url: url, digest: Some(digest) };
        let rel = Release { tag_name: "v0.7.0-hotfix1".into(), name: None, prerelease: true, draft: false, published_at: None, body: None, assets: vec![dropin, asset] };
        assert_eq!(Kind::LarpMoreBetter.asset(&rel).map(|a| a.name.as_str()), Some(name));
        let b = Build::fixed(Kind::LarpMoreBetter, root.clone());
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());

        install(&b, &rel, &w).unwrap();
        assert_eq!(b.installed().as_deref(), Some("0.7.0-hotfix1"));
        assert_eq!(Kind::detect(&root), Some(Kind::LarpMoreBetter));
        for gone in ["BUILD.txt", "bin/launch.ps1", "series-x.cmd", "bin/shader-replace/a.dxil"] {
            assert!(!root.join(gone).exists(), "{gone}");
        }
        assert!(root.join("bin/shader-replace/MANIFEST.json").is_file());
        assert_eq!(fs::read_to_string(root.join("options.ini")).unwrap(), "mine");
        assert!(root.join("data/7952987A/saves/x").is_file());
        assert_eq!(b.starts()[0].1, Start::Exe(root.join("larp-launcher.exe"), vec!["--play"]));

        roll_back(&b, &w).unwrap();
        assert_eq!(b.installed().as_deref(), Some("v0.6.3"));
        assert_eq!(fs::read_to_string(root.join("bin/shader-replace/a.dxil")).unwrap(), "0.5 pack");
        assert!(root.join("bin/launch.ps1").is_file() && !root.join("larp-launcher.exe").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_repository_links() {
        let s = Source::parse("https://github.com/skuza-oss/vodka/releases/tag/v0.7.7").unwrap();
        assert_eq!((s.label(), s.repo_name()), ("github.com/skuza-oss/vodka".to_string(), "vodka"));
        assert_eq!(Source::parse(" git.gtahub.st/skuza/vodka.git ").unwrap().label(), "git.gtahub.st/skuza/vodka");
        assert_eq!(Source::parse("https://www.github.com/a/b?tab=x").unwrap().label(), "github.com/a/b");
        for bad in ["http://github.com/a/b", "https://github.com/a", "github.com/../b", "localhost/a/b", "https://github.com/a b/c"] {
            assert!(Source::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn picks_a_custom_builds_zip() {
        let r = |names: &[&str]| Release {
            tag_name: "v1".into(), name: None, prerelease: false, draft: false, published_at: None, body: None,
            assets: names.iter().map(|n| Asset { name: n.to_string(), size: 1, browser_download_url: String::new(), digest: None }).collect(),
        };
        let pick = |names: &[&str]| custom_asset(&r(names)).map(|a| a.name.clone());
        assert_eq!(pick(&["x-linux.zip", "x-source.zip", "x-win64.zip", "Setup.exe"]).as_deref(), Some("x-win64.zip"));
        assert_eq!(pick(&["x-1.0.zip", "x-src.zip"]).as_deref(), Some("x-1.0.zip"));
        assert_eq!(pick(&["a.zip", "b.zip"]), None);
        assert_eq!(pick(&["Setup.exe", "x.tar.gz"]), None);
    }

    #[test]
    fn opens_custom_builds() {
        let d = tmp("custom");
        let dir = d.join("Builds").join("Whiskey");
        put(&dir, ".vi-tools/source.json", r#"{"name":"Whiskey","repo":"https://github.com/nerofrizzy/Whiskey"}"#);
        put(&dir, "whiskey.exe", "");
        put(&dir, "whiskey-launcher.exe", "");
        put(&dir, "bin/setup.exe", "");
        let found = scan(&[d.clone()]);
        assert_eq!(found.len(), 1);
        let b = &found[0];
        assert_eq!((b.kind, b.name(), b.source().label()), (Kind::Custom, "Whiskey", "github.com/nerofrizzy/Whiskey".to_string()));
        assert_eq!(b.nv(), nv::Target::new("Whiskey", &["whiskey.exe", "whiskey-launcher.exe"]));
        assert_eq!(b.installed(), None);
        put(&dir, ".vi-tools/installed.txt", "v0.1.1\n");
        assert_eq!(b.installed().as_deref(), Some("v0.1.1"));
        assert!((Kind::Custom.protected())("settings.ini") && !(Kind::Custom.protected())("bin/x.dll"));
        let _ = fs::remove_dir_all(&d);
    }

    /// Live: a project added by its link, installed, found again by the scan.
    #[test]
    #[ignore]
    fn live_add() {
        let d = tmp("add");
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        add(&d, "", "https://github.com/Koscheiles/larp-mod-loader", &w).unwrap();
        let b = scan(&[d.clone()]).pop().unwrap();
        println!("{} {:?} {:?} {:?}", b.name(), b.installed(), b.nv().exes, b.last_install().map(|r| r.from));
        assert_eq!(b.name(), "larp-mod-loader");
        assert!(b.installed().is_some());
        assert!(add(&d, "", "https://github.com/Koscheiles/larp-mod-loader", &w).is_err(), "folder exists");
        let _ = fs::remove_dir_all(&d);
    }

    /// Live: each project's release list and the asset VI Tools would install from it.
    #[test]
    #[ignore]
    fn live_sources() {
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        for k in [Kind::Vodka, Kind::Kelvaroq, Kind::LarpMoreBetter] {
            let (host, v) = fetch_releases(k.source(), &w).unwrap();
            let a = k.asset(&v[0]).expect("Windows zip");
            println!("{} from {host}: {} {} {:?}", k.name(), v[0].tag_name, a.name, a.digest);
            assert!(k.source().owns(&a.browser_download_url));
        }
    }
}
