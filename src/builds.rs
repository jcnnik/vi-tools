//! The builds VI Tools manages side by side (LarpCity, Vodka, Vodka Continued, Tequila, Kelvaroq, larp-more-better, Coroq, Darner,
//! Suspect): which one a
//! folder holds, the version in it, its releases (GitHub, else the project's mirror) and installing a
//! release in place. LarpCity keeps its own installer (install.rs: packages per graphics card, merged
//! scripts); the others take their one Windows zip (Darner: its one program), keep the player's files and back up what they replace.
//! Builds the player adds from a repository link are "custom": their folder holds .vi-tools\source.json
//! with the name and the link, which is all VI Tools needs to find and update them.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::install::{self, agent, Asset, Release, Rollback, UA};
use crate::nv;
use crate::task::{Throttle, Worker, R};
use crate::update;

/// Where installed zips and backups of a build are kept (LarpCity: install::STATE).
pub const STATE: &str = ".vi-tools";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    LarpCity,
    Vodka,
    /// Vodka kept alive by others: its layout under new program names, and its launcher's profile folder.
    VodkaContinued,
    /// A fork of Vodka with its layout.
    Tequila,
    Kelvaroq,
    LarpMoreBetter,
    /// A fork of Kelvaroq with its layout.
    Coroq,
    /// One program, darner.exe, in a folder of its own. It writes the rest beside itself.
    Darner,
    /// One program too, its launcher. The engine, saves and settings are in its data folder (suspect_home).
    Suspect,
    /// Put in place by hand (README.txt, launch.cmd, bin\cnf.exe), as it is published in a chat channel. Saves and settings are in %LOCALAPPDATA%\cnf.
    Cnf,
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
        plain_url(&url) && self.hosts.iter().any(|(host, repo)| url.starts_with(&format!("https://{host}/{repo}/releases/download/").to_ascii_lowercase()))
    }

    /// The release's SHA256SUMS.txt: on its release page, or on the "downloads" branch, where Coroq keeps it
    /// and only its owner can write.
    fn sums(&self, r: &Release) -> Option<String> {
        let branch = |url: &str| plain_url(url) && self.hosts.iter().any(|(h, p)| url.eq_ignore_ascii_case(&format!("https://{h}/{p}/raw/branch/downloads/{}/SHA256SUMS.txt", r.tag_name)));
        r.assets.iter().map(|a| (&a.name, &a.browser_download_url)).find(|(n, u)| n.ends_with("SHA256SUMS.txt") && (self.owns(u) || branch(u))).map(|(_, u)| u.clone())
    }

    /// The release page of `tag` on the host the list came from.
    pub fn page(&self, host: &str, tag: &str) -> String {
        let repo = self.hosts.iter().find(|(h, _)| h == host).or(self.hosts.first()).map_or("", |(_, r)| r.as_str());
        format!("https://{host}/{repo}/releases/tag/{tag}")
    }
}

/// Whether a link stays below the folder it names: no "..", written out or encoded.
pub fn plain_url(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    !["..", "%2e", "%2f", "%5c", "\\"].iter().any(|x| u.contains(x))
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
            Kind::VodkaContinued => "Vodka Continued",
            Kind::Tequila => "Tequila",
            Kind::Kelvaroq => "Kelvaroq",
            Kind::LarpMoreBetter => "larp-more-better",
            Kind::Coroq => "Coroq",
            Kind::Darner => "Darner",
            Kind::Suspect => "Suspect",
            Kind::Cnf => "CNF",
            Kind::Custom => "Custom",
        }
    }

    /// No more releases: Vodka's repository is blocked on GitHub (DMCA, 2026-12-22) and its mirror is gone.
    pub fn discontinued(self) -> bool {
        self == Kind::Vodka
    }

    /// Whether VI Tools can ask a project for new versions. An update of CNF would also take the Skodar add-on,
    /// whose cnf.exe fits one version only, out again.
    pub fn has_releases(self) -> bool {
        !self.discontinued() && self != Kind::Cnf
    }

    pub fn source(self) -> Source {
        match self {
            Kind::LarpCity => Source::of(&[("github.com", install::REPO), ("git.larpcity.xyz", install::REPO)]),
            Kind::Vodka => Source::of(&[("github.com", "skuza-oss/vodka"), ("git.gtahub.st", "skuza/vodka")]),
            Kind::VodkaContinued => Source::of(&[("git.gtahub.st", "ClemEsBot1/vodka-continued")]),
            Kind::Tequila => Source::of(&[("github.com", "recompdev/tequila")]),
            Kind::Kelvaroq => Source::of(&[("github.com", "fablinoo/kelvaroq")]),
            Kind::LarpMoreBetter => Source::of(&[("github.com", "larp-more-better/larp-more-better"), ("git.gtahub.st", "larp-more-better/larp-more-better")]),
            Kind::Coroq => Source::of(&[("git.gtahub.st", "InternalEXE/coroq")]),
            Kind::Darner => Source::of(&[("git.gtahub.st", "TrustNo1/Darner")]),
            Kind::Suspect => Source::of(&[("github.com", "DKSus17/Suspect")]),
            Kind::Cnf | Kind::Custom => Source::of(&[]),
        }
    }

    /// The programs whose NVIDIA profile matters, and the profile they go into when none holds them.
    /// The profile names are the ones the projects' own tools use.
    pub fn nv(self) -> nv::Target {
        match self {
            Kind::LarpCity => nv::Target::new("Larp (shader heap)", &["larp.exe"]),
            Kind::Vodka => nv::Target::new("VODKA (G-SYNC)", &["vodka.exe"]),
            Kind::VodkaContinued => nv::Target::new("larp", &["vodka-continued.exe"]),
            Kind::Tequila => nv::Target::new("larp", &["tequila.exe"]),
            Kind::Kelvaroq => nv::Target::new("Kelvaroq", &["kelvaroq-engine.exe"]),
            Kind::LarpMoreBetter => nv::Target::new("Larp (shader heap)", &["larp.exe", "larp-znver5.exe"]),
            Kind::Coroq => nv::Target::new("Coroq", &["coroq-engine.exe"]),
            Kind::Darner => nv::Target::new("Darner (shader heap)", &["darner.exe"]),
            Kind::Suspect => nv::Target::new("VIctory Suspect (shader heap)", &SUSPECT_ENGINES),
            Kind::Cnf => nv::Target::new("CNF (shader heap)", &["cnf.exe"]),
            Kind::Custom => nv::Target::new("", &[]),
        }
    }

    /// The launchers of Kelvaroq and Coroq write their profile's shader heap themselves and would undo a change from here.
    pub fn sets_heap(self) -> bool {
        !matches!(self, Kind::Kelvaroq | Kind::Coroq)
    }

    /// The shader heap to recommend, with `card` the one for this graphics card: Suspect's launcher asks for 2048 MiB on every card.
    pub fn heap_mb(self, card: u32) -> u32 {
        if self == Kind::Suspect { 2048 } else { card }
    }

    /// The programs that hold the build's files open while it runs.
    fn programs(self) -> &'static [&'static str] {
        match self {
            Kind::LarpCity => &["bin/larp.exe"],
            Kind::Vodka => &["vodka.exe", "vodka-launcher.exe"],
            // The last two are its native renderer.
            Kind::VodkaContinued => &["vodka-continued.exe", "vodka-continued-launcher.exe", "native/vodka-native.exe", "native/hustler.exe"],
            Kind::Tequila => &["tequila.exe", "tequila-launcher.exe"],
            Kind::Kelvaroq => &["Kelvaroq.exe", "kelvaroq-desktop.exe", "native/kelvaroq-engine.exe"],
            Kind::LarpMoreBetter => &["larp.exe", "bin/larp.exe", "bin/larp-znver5.exe", "larp-launcher.exe"],
            Kind::Coroq => &["Coroq.exe", "coroq-desktop.exe", "native/coroq-engine.exe"],
            // The second one is the game itself, which the first makes and starts.
            Kind::Darner => &["darner.exe", "native/darner.exe"],
            // And its engines: Build::programs.
            Kind::Suspect => &[SUSPECT_EXE],
            Kind::Cnf => &["bin/cnf.exe"],
            Kind::Custom => &[],
        }
    }

    /// Which build `dir` holds. Both larps have bin\larp.exe: BUILD.txt tells them apart. larp-more-better 0.9 has
    /// neither: its launcher makes the game's larp.exe from the player's files.
    pub fn detect(dir: &Path) -> Option<Kind> {
        let build = first_line(&dir.join("BUILD.txt")).unwrap_or_default().to_ascii_lowercase();
        if build.starts_with("larpcity") && dir.join("bin").join("larp.exe").is_file() {
            Some(Kind::LarpCity)
        } else if build.starts_with("larp-more-better") || (dir.join("larp-launcher.exe").is_file() && dir.join(LMB_MANIFEST).is_file()) || first_line(&dir.join("bin").join("BUILD.txt")).is_some_and(|l| l.to_ascii_lowercase().starts_with("larpmorebetter")) {
            Some(Kind::LarpMoreBetter)
        } else if dir.join("vodka-continued.exe").is_file() {
            // Before Vodka: unpacked over it, as its README says, it leaves the old vodka.exe there.
            Some(Kind::VodkaContinued)
        } else if dir.join("vodka.exe").is_file() {
            Some(Kind::Vodka)
        } else if dir.join("tequila.exe").is_file() {
            Some(Kind::Tequila)
        } else if dir.join("Kelvaroq.exe").is_file() && dir.join("kelvaroq-files.json").is_file() {
            Some(Kind::Kelvaroq)
        } else if dir.join("Coroq.exe").is_file() && dir.join("coroq-files.json").is_file() {
            Some(Kind::Coroq)
        } else if dir.join("darner.exe").is_file() && dir.join(STATE).join(VERSION_FILE).is_file() && !dir.join(install::GAME_EXE).is_file() {
            // Only one VI Tools installed: a loose darner.exe (in the game folder, as its guide says, or in Downloads)
            // is no build, as Uninstall would take the whole folder with it. Nor is the game it makes in native\.
            Some(Kind::Darner)
        } else if dir.join(SUSPECT_EXE).is_file() && dir.join(STATE).join(VERSION_FILE).is_file() && !dir.join(install::GAME_EXE).is_file() {
            // As for Darner.
            Some(Kind::Suspect)
        } else if dir.join("bin").join("cnf.exe").is_file() && dir.join("launch.cmd").is_file() {
            Some(Kind::Cnf)
        } else {
            None
        }
    }

    /// The version in `dir`, as the build itself names it: "## 0.7.7 - ..." at the top of Vodka's
    /// CHANGELOG.md, "# Kelvaroq 0.3.1-test.46" in RELEASE_NOTES.md, BUILD.txt for both larps. larp-more-better's
    /// own files come first: from 0.7.0 on its package has no BUILD.txt beside the launcher.
    pub fn installed(self, dir: &Path) -> Option<String> {
        match self {
            Kind::LarpCity => install::installed_tag(dir),
            Kind::LarpMoreBetter => lmb_says(dir, "version", "version")
                .or_else(|| install::parse_tag(&first_line(&dir.join("BUILD.txt"))?)),
            // The launcher names release candidates ("0.9.0-rc.4"); their CHANGELOG.md says "## 0.9.0" already.
            Kind::Vodka => crate::framegen::product_version(&dir.join("vodka-launcher.exe"))
                .or_else(|| fs::read_to_string(dir.join("CHANGELOG.md")).ok()?.lines().find_map(|l| l.strip_prefix("## ")?.split_whitespace().next().map(str::to_string))),
            Kind::VodkaContinued => crate::framegen::product_version(&dir.join("vodka-continued-launcher.exe")),
            Kind::Tequila => crate::framegen::product_version(&dir.join("tequila-launcher.exe")),
            Kind::Kelvaroq | Kind::Coroq => first_line(&dir.join("RELEASE_NOTES.md"))?.split_whitespace().last().map(str::to_string),
            // It updates itself.
            Kind::Suspect => crate::framegen::product_version(&dir.join(SUSPECT_EXE)),
            // "Skodar build for cnf ee424ca0e9". CNF alone names its version only in its logs.
            Kind::Cnf => first_line(&dir.join("README-SKODAR.txt"))?.split_whitespace().last().map(str::to_string),
            Kind::Darner | Kind::Custom => first_line(&dir.join(STATE).join(VERSION_FILE)).filter(|s| !s.is_empty()),
        }
    }

    /// The release's Windows zip (LarpCity's are per graphics card: install::asset).
    pub fn asset(self, r: &Release) -> Option<&Asset> {
        let wants = |name: &str| match self {
            Kind::Vodka => name == "vodka-win64.zip",
            Kind::VodkaContinued => name == "vodka-continued-win64.zip",
            Kind::Tequila => name == "tequila-win64.zip",
            Kind::Kelvaroq | Kind::Coroq => name.ends_with("-windows-x64.zip"),
            Kind::Darner => name == "darner.exe",
            // Before 1.2 there was no engine package its launcher can take.
            Kind::Suspect => name == SUSPECT_EXE && suspect_engine(r).is_some(),
            // 0.6: larp-more-better-v0.6.3-universal.zip; 0.7: LarpMoreBetter-0.7.0-hotfix1.zip (the ones with -dropin, as in LarpMoreBetter-0.8.1-dropin-from-0.8.0.zip, only patch the version before).
            Kind::LarpMoreBetter => name.ends_with("-universal.zip") || (name.starts_with("LarpMoreBetter-") && name.ends_with(".zip") && !name.contains("-dropin")),
            Kind::LarpCity | Kind::Cnf => false,
            Kind::Custom => windows_zip(name),
        };
        r.assets.iter().find(|a| wants(&a.name))
            // A mirror that splits big files (git.gtahub.st): name.zip.001, .002 and so on, which install joins.
            .or_else(|| r.assets.iter().find(|a| a.name.strip_suffix(".001").is_some_and(wants)))
    }

    /// Files and folders of the player: kept when they exist, whatever the zip has.
    fn protected(self) -> fn(&str) -> bool {
        match self {
            Kind::Vodka | Kind::VodkaContinued | Kind::Tequila => |rel| {
                ["cache/", "data/", "logs/", "mods/", "webview/", "Kerosene-backup/", ".vi-tools/"].iter().any(|p| rel.starts_with(p))
                    || ["launcher-config.json", "launcher-window.json", "bindings.ini", "xinput1_4.dll"].contains(&rel)
            },
            Kind::LarpMoreBetter => |rel| {
                ["data/", "cache", "logs/", "mods/", "screenshots/", "settings-backup/", "hdrcalibration/", "controls/", "artwork/", ".vi-tools/", "bin/dlssnr/"].iter().any(|p| rel.starts_with(p))
                    || ["game-dir.txt", "options.ini", "controls.ini", "env.ini", "launcher.ini", "bindings.ini", "user.ps1", "user.env", "lmb.toml", "bin/xinput1_4.dll"].contains(&rel)
            },
            // The package is darner.exe alone; what it makes itself is made again.
            Kind::Darner => |rel| rel != "darner.exe" && !rel.starts_with("native/") && !rel.starts_with("D3D12/"),
            Kind::Suspect => |rel| rel != SUSPECT_EXE,
            Kind::Kelvaroq | Kind::Coroq | Kind::LarpCity | Kind::Cnf => |rel| rel.starts_with(".vi-tools/") || rel.starts_with(".larp-updater/"),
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
            Kind::Vodka | Kind::VodkaContinued | Kind::Tequila => &["shader-replace/"],
            // What older packages had and newer ones dropped: the 0.5 shader pack (0.6.3 warns that its .dxil
            // files override the native shaders) and the 0.6 scripts, which 0.7's larp-launcher.exe replaces.
            Kind::LarpMoreBetter => &[
                "bin/shader-replace/", "bin/launch.ps1", "bin/launcher.ps1", "bin/configure.ps1", "bin/setup.ps1", "bin/updater.ps1", "bin/buildview.ps1", "bin/display.ps1",
                "bin/dlssversions.ps1", "bin/gamesettings.ps1", "bin/hdrshots.ps1", "bin/saves.ps1", "bin/tracks.ps1", "configure.cmd", "high-end-pc.cmd", "launcher.cmd",
                "ps5-pro.cmd", "series-s.cmd", "series-x.cmd", "BUILD.txt",
                // Going back to 0.8, which has bin\version.json. The rest of an older bin stays: 0.9's launcher needs it until its setup is through.
                LMB_MANIFEST,
            ],
            _ => &[],
        }
    }
}

const SUSPECT_EXE: &str = "VIctory-Suspect-Launcher.exe";

/// Suspect Classic's programs: from 3.0.0 on, then those of the versions before, which stay installed beside it.
const SUSPECT_ENGINES: [&str; 4] = ["suspect-classic.exe", "suspect-classic-znver5.exe", "victory-suspect.exe", "victory-suspect-znver5.exe"];
/// Suspect's data folder in %LOCALAPPDATA% from 3.0.0 on, and before.
const SUSPECT_FOLDERS: [&str; 2] = ["Suspect", "VIctorySuspect"];

/// Where Suspect keeps its engines, saves and settings, found as its launcher finds it (home/place.rs there).
pub fn suspect_home() -> Option<PathBuf> {
    let asked = ["SUSPECT_HOME", "VICTORY_SUSPECT_HOME"].iter().filter_map(std::env::var_os).map(PathBuf::from).find(|p| p.is_absolute());
    asked.or_else(|| std::env::var_os("LOCALAPPDATA").map(|l| suspect_home_in(Path::new(&l))))
}

fn suspect_home_in(local: &Path) -> PathBuf {
    let [new, old] = SUSPECT_FOLDERS.map(|f| local.join(f));
    // The folder the player chose in the launcher instead.
    if let Some(chosen) = fs::read_to_string(new.join("home.txt")).ok().map(|t| PathBuf::from(t.trim_start_matches('\u{feff}').trim())).filter(|p| p.is_absolute()) {
        return chosen;
    }
    // The launcher renames the old one at its first start. Until then, or while it cannot, the old one counts.
    let has = |d: &Path| ["versions", "data", "native"].iter().any(|p| d.join(p).is_dir());
    let taken = new.join("launcher").join("home.lock").is_file() && has(&new);
    if !taken && old.is_dir() && (has(&old) || !new.is_dir()) { old } else { new }
}

/// Whether Suspect Native is the engine chosen in the launcher in `home`, and installed.
fn suspect_native(home: &Path) -> bool {
    let config = fs::read(home.join("launcher").join("config.json")).ok().and_then(|t| serde_json::from_slice::<serde_json::Value>(&t).ok()).unwrap_or_default();
    config["engine"] == "native" && home.join("native").join("suspect-native.exe").is_file()
}

/// The data folder of the engine chosen in Suspect's launcher: Native keeps its own saves.
pub fn suspect_data(home: &Path) -> PathBuf {
    if suspect_native(home) { home.join("native").join("home").join("data") } else { home.join("data") }
}

/// Gives the data folder the name back under which launchers before 3.0.0 look for it: they would find no saves.
fn suspect_folder_for(version: &str, local: &Path, w: &Worker) {
    let [new, old] = SUSPECT_FOLDERS.map(|f| local.join(f));
    if !update::is_newer("3.0.0", version) || !new.is_dir() || old.exists() || suspect_home_in(local) != new {
        return;
    }
    match fs::rename(&new, &old) {
        Ok(()) => w.ok(format!("Suspect: its data folder is {} again, where version {version} looks for it.", old.display())),
        Err(e) => w.warn(format!("Suspect {version} looks for its saves in {}: close its launcher and rename {} to that ({e}).", old.display(), new.display())),
    }
}

/// The engine package of a Suspect release, beside its launcher.
fn suspect_engine(r: &Release) -> Option<&Asset> {
    r.assets.iter().find(|a| ["Suspect-Classic-", "VIctory-Suspect-Engine-"].iter().any(|p| a.name.starts_with(p)) && a.name.ends_with(".zip") && !a.name.ends_with("-source.zip"))
}

/// Suspect's engines in its data folder, by their full paths: Classic's versions and Native.
fn suspect_engines(home: &Path) -> Vec<String> {
    let dirs = fs::read_dir(home.join("versions")).into_iter().flatten().flatten().map(|e| e.path());
    let native = home.join("native");
    dirs.flat_map(|d| SUSPECT_ENGINES.map(|e| d.join(e)))
        .chain([native.join("suspect-native.exe"), native.join("native").join("suspect-native.exe")])
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

/// What larp-more-better's package says about itself from 0.9 on, beside the launcher.
const LMB_MANIFEST: &str = "release-manifest.json";

/// A value from larp-more-better's own files: `new` in 0.9's manifest, else `old` in bin\version.json, which an
/// update from 0.8 leaves there.
fn lmb_says(dir: &Path, new: &str, old: &str) -> Option<String> {
    let get = |p: PathBuf, key: &str| serde_json::from_slice::<serde_json::Value>(&fs::read(p).ok()?).ok()?.get(key)?.as_str().map(str::to_string);
    get(dir.join(LMB_MANIFEST), new).or_else(|| get(dir.join("bin").join("version.json"), old))
}

fn first_line(p: &Path) -> Option<String> {
    Some(fs::read_to_string(p).ok()?.trim_start_matches('\u{feff}').lines().next()?.trim().to_string())
}

/// The version a tag names: "0.7.7" of "v0.7.7", "1.1.2" of Vodka Continued's "vodka-continued-1.1.2".
pub fn bare(tag: &str) -> &str {
    let t = tag.trim();
    t.strip_prefix("vodka-continued-").unwrap_or(t).trim_start_matches('v')
}

/// "v0.7.7" and "0.7.7" name the same version.
pub fn same_version(a: &str, b: &str) -> bool {
    bare(a) == bare(b)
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
            // Added by the link of a project VI Tools knows: that build, with all it knows about it.
            // Not LarpCity, whose own installer keeps its state elsewhere.
            if let Some(k) = Kind::detect(dir).filter(|k| *k != Kind::LarpCity && k.source().hosts.iter().any(|(h, r)| format!("{h}/{r}").eq_ignore_ascii_case(&source.label()))) {
                return Some(Self::fixed(k, dir.to_path_buf()));
            }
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
            // The state shown is the first program's: Native's when it is chosen, and the old name's while only an
            // engine before 3.0.0 is there.
            None if self.kind == Kind::Suspect => {
                let mut t = self.kind.nv();
                let there = suspect_home().map(|h| suspect_engines(&h)).unwrap_or_default();
                if suspect_home().is_some_and(|h| suspect_native(&h)) {
                    t.exes.insert(0, "suspect-native.exe".into());
                } else if !there.is_empty() && !there.iter().any(|p| p.contains("suspect-classic")) {
                    t.exes.rotate_left(2);
                }
                t
            }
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
        self.programs().into_iter().find(|p| matches!(fs::OpenOptions::new().write(true).open(self.dir.join(p)), Err(e) if e.raw_os_error() == Some(32)))
    }

    /// Its program among `procs` (running_programs), without touching the files: for checks every few seconds.
    pub fn running_in(&self, procs: &[PathBuf]) -> Option<String> {
        self.programs().into_iter().find(|p| {
            let want = self.dir.join(p).to_string_lossy().replace('/', "\\").to_lowercase();
            procs.iter().any(|q| q.to_string_lossy().to_lowercase() == want)
        })
    }

    fn programs(&self) -> Vec<String> {
        match &self.custom {
            Some(c) => c.exes.clone(),
            None => {
                let mut v: Vec<String> = self.kind.programs().iter().map(|p| p.to_string()).collect();
                if self.kind == Kind::Suspect {
                    v.extend(suspect_home().map(|h| suspect_engines(&h)).unwrap_or_default());
                }
                v
            }
        }
    }

    /// The ways to start the build, as its README describes them: its launcher, and the game straight
    /// away with the launcher's settings. Only those whose program is there.
    pub fn starts(&self) -> Vec<(&'static str, Start)> {
        let strings = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let exe = |p: &str, args: &[&str]| Start::Exe(self.dir.join(p), strings(args));
        let v = match self.kind {
            // No launcher: series-x.cmd and series-s.cmd start the game.
            Kind::LarpCity => vec![("Play Series X", exe("series-x.cmd", &[])), ("Play Series S", exe("series-s.cmd", &[]))],
            // --play: the launcher's Quick Play, with its settings and no window.
            Kind::Vodka => vec![("Play", exe("vodka-launcher.exe", &["--play"])), ("Launcher", exe("vodka-launcher.exe", &[]))],
            Kind::VodkaContinued => vec![("Play", exe("vodka-continued-launcher.exe", &["--play"])), ("Launcher", exe("vodka-continued-launcher.exe", &[]))],
            // Its launcher has no --play.
            Kind::Tequila => vec![("Launcher", exe("tequila-launcher.exe", &[]))],
            // shortcut: plays the first game of Kelvaroq's library; pass its path once the library holds more than one.
            Kind::Kelvaroq => vec![("Play", Start::Hidden(self.dir.join("kelvaroq-cli.exe"), strings(&["launch", "1"]))), ("Launcher", exe("Kelvaroq.exe", &[]))],
            // Play once its launcher ran: before, the library is empty and nothing would happen.
            Kind::Coroq => {
                let ran = std::env::var_os("APPDATA").is_some_and(|a| Path::new(&a).join("Coroq").is_dir());
                let play = ran.then(|| ("Play", Start::Hidden(self.dir.join("coroq-cli.exe"), strings(&["launch", "1"]))));
                play.into_iter().chain([("Launcher", exe("Coroq.exe", &[]))]).collect()
            }
            // Without the game's path it looks for the game beside itself.
            Kind::Darner => {
                let game = Some(install::game_dir(&self.dir)).filter(|g| g.1).map(|g| PathBuf::from(g.0)).or_else(crate::setup::remembered);
                let game = game.map(|g| g.join(install::GAME_EXE).display().to_string());
                let args = game.as_deref().map_or(vec![], |g| vec!["run", g, "--execute"]);
                let home = crate::saves::data_dir(self).and_then(|d| d.parent().map(Path::to_path_buf));
                // Its console is only needed as long as it has something to ask there.
                let asks = home.is_none_or(|h| darner_asks(&self.dir, &h));
                let play = if asks { exe("darner.exe", &args) } else { Start::Hidden(self.dir.join("darner.exe"), strings(&args)) };
                // Its own launcher comes up first, unless the player turned that off in it.
                vec![("Play", play)]
            }
            // --play opens the window when shaders have to be prepared first.
            Kind::Suspect => vec![("Play", exe(SUSPECT_EXE, &["--play"])), ("Launcher", exe(SUSPECT_EXE, &[]))],
            // Asks for the game when none is chosen, and its window says why a start failed.
            Kind::Cnf => vec![("Play", exe("launch.cmd", &[]))],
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

/// Whether Darner still asks in its console for the files of DLSS or FSR: it has neither, and nobody said no.
fn darner_asks(dir: &Path, home: &Path) -> bool {
    let (nvidia, amd) = (home.join("nvidia-sdk"), home.join("amd-fidelityfx"));
    let there = [dir.join("dlss").join("nvngx_dlss.dll"), dir.join("nvngx_dlss.dll"), nvidia.join("Streamline/bin/x64/nvngx_dlss.dll"), amd.join("amd_fidelityfx_upscaler_dx12.dll")];
    !there.iter().chain(&[nvidia.join("declined"), amd.join("declined")]).any(|f| f.is_file())
}

/// Where Darner's words of its last hidden start are.
fn said_by(dir: &Path) -> PathBuf {
    dir.join(STATE).join("last-start.log")
}

/// Waits for a hidden start of Darner and says why it failed, if it did.
pub fn why_ended(mut started: std::process::Child, dir: &Path) -> Option<String> {
    if started.wait().ok()?.success() {
        return None;
    }
    let said = fs::read(said_by(dir)).unwrap_or_default();
    let said = String::from_utf8_lossy(&said);
    let lines: Vec<&str> = said.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("Press Enter") && !l.contains(" WARN") && !l.contains(" INFO")).collect();
    Some(lines[lines.len().saturating_sub(3)..].join(" "))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    /// A program (or .cmd) with its arguments; console programs get a window of their own.
    Exe(PathBuf, Vec<String>),
    /// A console program without its window.
    Hidden(PathBuf, Vec<String>),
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
    pub fn run(&self, dir: &Path) -> std::io::Result<std::process::Child> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = match self {
            Start::Exe(p, args) => {
                let mut c = std::process::Command::new(p);
                match args.as_slice() {
                    // Without arguments, as by a double click, Darner keeps its window open to show why a start failed.
                    [run, game, _] if run == "run" && p.ends_with("darner.exe") => c.env("DARNER_GAME_DIR", Path::new(game).parent().unwrap_or(dir)),
                    _ => c.args(args),
                };
                c
            }
            Start::Hidden(p, args) => {
                let mut c = std::process::Command::new(p);
                c.args(args).creation_flags(CREATE_NO_WINDOW);
                if p.ends_with("darner.exe") {
                    // It would wait for a key nobody can press. What it says goes to a file, as it may outlive VI Tools.
                    let said = File::create(said_by(dir))?;
                    c.stdin(std::process::Stdio::null()).stderr(said.try_clone()?).stdout(said);
                }
                c
            }
            Start::Script(p) => {
                let mut c = std::process::Command::new("cmd.exe");
                c.raw_arg(format!("/c powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\" & pause", p.display()));
                c
            }
        };
        c.current_dir(dir).spawn()
    }

    #[cfg(not(windows))]
    pub fn run(&self, _: &Path) -> std::io::Result<std::process::Child> {
        Err(std::io::Error::other("Windows only"))
    }
}

/// The full paths of the programs that run now (those whose path Windows gives).
#[cfg(windows)]
pub fn running_programs() -> Vec<PathBuf> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    let mut out = Vec::new();
    // SAFETY: the snapshot and process handles are closed; the buffers are as long as stated.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut e) != 0;
        while more {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
            if !h.is_null() {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0 {
                    out.push(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
                }
                CloseHandle(h);
            }
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    out
}

#[cfg(not(windows))]
pub fn running_programs() -> Vec<PathBuf> {
    Vec::new()
}

/// What a build's folder takes on disk, and what of it can go.
#[derive(Clone, Debug, Default)]
pub struct Disk {
    pub total: u64,
    /// The shader caches in use (cache*), without the stale ones.
    pub cache: u64,
    /// Install backups, newest first: the newest stays for Roll back.
    pub backups: Vec<(PathBuf, u64)>,
    /// Downloaded release zips, fetched again when needed.
    pub zips: Vec<(PathBuf, u64)>,
    /// Shader caches the installed version no longer reads.
    pub stale: Vec<(PathBuf, u64)>,
    /// Earlier installs in "Old installs", and the one Switch back puts back.
    pub olds: Vec<(PathBuf, u64)>,
    pub previous: Option<PathBuf>,
}

impl Disk {
    /// What Clean up removes: every backup but the newest, the zips and the stale caches, and the old installs Switch back does not use.
    pub fn removable(&self) -> Vec<(PathBuf, u64)> {
        let olds = self.olds.iter().filter(|(p, _)| Some(p) != self.previous.as_ref());
        self.backups.iter().skip(1).chain(&self.zips).chain(&self.stale).chain(olds).cloned().collect()
    }
}

fn size_of(p: &Path) -> u64 {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::read_dir(p).into_iter().flatten().flatten().map(|e| size_of(&e.path())).sum(),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

pub fn disk(b: &Build) -> Disk {
    let mut d = Disk { total: size_of(&b.dir), ..Default::default() };
    let name = format!("{} ", b.dir.file_name().unwrap_or_default().to_string_lossy());
    let olds = b.dir.parent().map(|p| p.join(OLD_INSTALLS)).unwrap_or_default();
    d.olds = fs::read_dir(olds).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&name)).map(|e| (e.path(), size_of(&e.path()))).collect();
    d.previous = previous(b).map(|(p, _)| p);
    for state in [STATE, install::STATE].map(|s| b.dir.join(s)) {
        d.backups.extend(install::backups_by_age(&state.join("backup")).into_iter().map(|p| (size_of(&p), p)).map(|(s, p)| (p, s)));
        for e in fs::read_dir(&state).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if e.path().is_file() && [".zip", ".7z", ".001", ".002", ".003"].iter().any(|x| n.ends_with(x)) {
                d.zips.push((e.path(), size_of(&e.path())));
            }
        }
    }
    // larp-more-better names its cache by shader epoch: cache-w5-experimental (0.5), cache-v06 (0.6),
    // then by the epoch its own files name. Its README says to delete the older ones.
    let epoch = lmb_says(&b.dir, "shader_cache_epoch", "cache_epoch");
    for e in fs::read_dir(&b.dir).into_iter().flatten().flatten().filter(|e| e.path().is_dir()) {
        let n = e.file_name().to_string_lossy().to_ascii_lowercase();
        if !n.starts_with("cache") {
            continue;
        }
        let stale = b.kind == Kind::LarpMoreBetter && (n.starts_with("cache-w5") || (n == "cache-v06" && epoch.as_deref().is_some_and(|x| !x.starts_with("v06"))));
        let s = size_of(&e.path());
        if stale {
            d.stale.push((e.path(), s));
        } else {
            d.cache += s;
        }
    }
    d
}

/// Removes what Disk::removable lists.
pub fn clean(b: &Build, d: &Disk) -> R<String> {
    if let Some(p) = b.running() {
        return Err(format!("{p} is running: close it first").into());
    }
    let (mut n, mut freed) = (0, 0);
    for (p, s) in d.removable() {
        // Only what lies in the build's folder or its old installs.
        if !p.starts_with(&b.dir) && !b.dir.parent().is_some_and(|d| p.starts_with(d.join(OLD_INSTALLS))) {
            continue;
        }
        let r = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
        if r.is_ok() {
            n += 1;
            freed += s;
        }
    }
    Ok(format!("{}: {n} removed, {} freed", b.name(), size_text(freed)))
}

pub fn size_text(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{} MB", b >> 20),
        b => format!("{} KB", b >> 10),
    }
}

/// What Uninstall takes away: the build's folder first, then what else belongs to it alone.
pub struct Leftovers {
    /// Into the Recycle Bin.
    pub files: Vec<PathBuf>,
    /// Registry keys below HKEY_CURRENT_USER that VODKA-Setup.exe wrote.
    pub keys: Vec<String>,
}

/// Whether `p` is `dir` or lies in it, as Windows compares paths.
pub fn within(p: &Path, dir: &Path) -> bool {
    let l = |p: &Path| PathBuf::from(p.to_string_lossy().replace('/', "\\").to_lowercase());
    l(p).starts_with(l(dir))
}

/// Builds with a data folder of their own name: they never use larp's.
fn apart(k: Kind) -> bool {
    matches!(k, Kind::Kelvaroq | Kind::Coroq | Kind::Darner | Kind::Suspect | Kind::Cnf)
}

/// The folders a build keeps outside its own, as (environment variable, name), without those one of `others` uses too.
fn user_data(kind: Kind, others: &[Kind]) -> Vec<(&'static str, &'static str)> {
    let vodka = |k: &Kind| matches!(k, Kind::Vodka | Kind::VodkaContinued);
    let mut v: Vec<(&str, &str)> = match kind {
        _ if others.contains(&kind) || (vodka(&kind) && others.iter().any(vodka)) => vec![],
        Kind::Kelvaroq => vec![("LOCALAPPDATA", "Kelvaroq"), ("APPDATA", "Kelvaroq")],
        Kind::Vodka | Kind::VodkaContinued => vec![("LOCALAPPDATA", "app.skuza.vodka"), ("APPDATA", "app.skuza.vodka")],
        Kind::Tequila => vec![("LOCALAPPDATA", "app.tequila.launcher"), ("APPDATA", "app.tequila.launcher")],
        Kind::LarpMoreBetter => vec![("LOCALAPPDATA", "larp-epoch3-frontier"), ("LOCALAPPDATA", "larp-more-better")],
        Kind::Coroq => vec![("LOCALAPPDATA", "Coroq"), ("APPDATA", "Coroq")],
        Kind::Darner => vec![("LOCALAPPDATA", "darner")],
        Kind::Suspect => vec![("LOCALAPPDATA", SUSPECT_FOLDERS[0]), ("LOCALAPPDATA", SUSPECT_FOLDERS[1]), ("LOCALAPPDATA", "com.suspect.victory.launcher")],
        Kind::Cnf => vec![("LOCALAPPDATA", "cnf")],
        _ => vec![],
    };
    // larp and all its forks share this one; a build added by link may be a fork too.
    if !apart(kind) && kind != Kind::Custom && others.iter().all(|k| apart(*k)) {
        v.push(("LOCALAPPDATA", "larp"));
    }
    v
}

/// What uninstalling `b` removes, with `all` the builds VI Tools found: nothing another one still needs.
pub fn leftovers(b: &Build, all: &[Build]) -> R<Leftovers> {
    // Absolute: SHFileOperationW deletes a relative path for good.
    let dir = std::path::absolute(&b.dir)?;
    let others: Vec<&Build> = all.iter().filter(|o| o.dir != b.dir).collect();
    let mut files = vec![dir.clone()];
    if let (Some(parent), Some(name)) = (dir.parent(), dir.file_name().map(|n| n.to_string_lossy().into_owned())) {
        // "Larp 2 v1" is an old install of a build in "Larp 2", not of the one in "Larp".
        let longer: Vec<String> = others.iter().filter_map(|o| o.dir.file_name()).map(|n| format!("{} ", n.to_string_lossy())).filter(|n| n.len() > name.len() + 1).collect();
        for e in fs::read_dir(parent.join(OLD_INSTALLS)).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(&format!("{name} ")) && !longer.iter().any(|l| n.starts_with(l)) {
                files.push(e.path());
            }
        }
        // A fresh install that was cut off.
        files.push(parent.join(format!("{name}.new")));
    }
    let kinds: Vec<Kind> = others.iter().map(|o| o.kind).collect();
    // A darner.exe beside the game, put there by hand, uses the same saves.
    let by_hand = b.kind == Kind::Darner && [Some(PathBuf::from(install::game_dir(&dir).0)), crate::setup::remembered()].into_iter().flatten().any(|g| g.join("darner.exe").is_file());
    files.extend(user_data(b.kind, &kinds).into_iter().filter(|_| !by_hand).filter_map(|(var, name)| Some(PathBuf::from(std::env::var_os(var)?).join(name))));
    files.extend(install::links_into(&dir));
    files.retain(|p| p.exists());
    for o in others {
        let o = std::path::absolute(&o.dir)?;
        if let Some(f) = files.iter().find(|f| within(&o, f)) {
            return Err(format!("another build is in {}: {}. Move it out first", f.display(), o.display()).into());
        }
    }
    Ok(Leftovers { files, keys: setup_keys(&dir) })
}

/// Moves the build and its leftovers into the Recycle Bin. Nothing is touched while something in them
/// runs or when the game itself is in one of the folders.
pub fn uninstall(b: &Build, l: &Leftovers) -> R<String> {
    if let Some(p) = b.running() {
        return Err(format!("{p} is running: close it first").into());
    }
    if let Some(p) = running_programs().iter().find(|p| l.files.iter().any(|f| within(p, f))) {
        return Err(format!("{} is running: close it first", p.display()).into());
    }
    for f in &l.files {
        if let Some(g) = files_below(f, "").iter().find(|r| r.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(install::GAME_EXE))) {
            return Err(format!("the game itself is in {}: move it out first", f.join(g).display()).into());
        }
    }
    let (dir, rest) = l.files.split_first().ok_or("nothing to remove")?;
    recycle(dir)?;
    let mut failed: Vec<String> = rest.iter().filter(|p| p.exists()).filter_map(|p| recycle(p).err()).map(|e| e.to_string()).collect();
    failed.extend(l.keys.iter().filter(|k| !delete_key(k)).map(|k| format!("could not delete HKCU\\{k}")));
    if let Some(p) = dir.parent() {
        // Only when empty: remove_dir takes nothing else.
        let _ = fs::remove_dir(p.join(OLD_INSTALLS));
    }
    if !failed.is_empty() {
        return Err(format!("{} is in the Recycle Bin, but not everything it left: {}", b.name(), failed.join("; ")).into());
    }
    Ok(format!("{} uninstalled, its files are in the Recycle Bin", b.name()))
}

const UNINSTALL_KEYS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";

/// The keys VODKA-Setup.exe left for the install in `dir`: its own, and the entry in Windows' list of apps.
#[cfg(windows)]
fn setup_keys(dir: &Path) -> Vec<String> {
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_READ};
    let uninstaller = dir.join("Uninstall.exe");
    if !uninstaller.is_file() {
        return Vec::new();
    }
    let mut keys = Vec::new();
    let path: Vec<u16> = UNINSTALL_KEYS.encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated name, buffers as long as stated, the key is closed.
    unsafe {
        let mut h = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut h) == 0 {
            for i in 0.. {
                let mut buf = [0u16; 256];
                let mut len = buf.len() as u32;
                if RegEnumKeyExW(h, i, buf.as_mut_ptr(), &mut len, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                    break;
                }
                keys.push(format!("{UNINSTALL_KEYS}\\{}", String::from_utf16_lossy(&buf[..len as usize])));
            }
            RegCloseKey(h);
        }
    }
    let want = uninstaller.to_string_lossy().to_lowercase();
    keys.retain(|k| reg_string(k, "UninstallString").is_some_and(|s| s.to_lowercase().contains(&want)));
    if reg_string(VODKA_KEY, "InstallDir").is_some_and(|d| within(Path::new(&d), dir)) {
        keys.push(VODKA_KEY.into());
    }
    keys
}

#[cfg(not(windows))]
fn setup_keys(_: &Path) -> Vec<String> {
    Vec::new()
}

#[cfg(windows)]
fn delete_key(key: &str) -> bool {
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    let k: Vec<u16> = key.encode_utf16().chain([0]).collect();
    // SAFETY: valid NUL-terminated name. An empty one would clear all of HKCU.
    !key.is_empty() && unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) } == 0
}

#[cfg(not(windows))]
fn delete_key(_: &str) -> bool {
    false
}

#[cfg(windows)]
fn recycle(p: &Path) -> R<()> {
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW};
    // pFrom: a list of NUL-terminated paths, ended by a second NUL.
    let from: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().chain([0, 0]).collect();
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    // WANTNUKEWARNING: Windows asks before it deletes for good what the Recycle Bin cannot hold.
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as u16;
    // SAFETY: op is filled as SHFileOperationW wants it; from outlives the call.
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 || op.fAnyOperationsAborted != 0 || p.exists() {
        return Err(format!("could not move {} to the Recycle Bin (code {r})", p.display()).into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn recycle(_: &Path) -> R<()> {
    Err("Windows only".into())
}

/// "GTA VI (<build>).lnk" on the desktop, starting the build as its first Play does.
pub fn shortcut(b: &Build) -> R<String> {
    let (_, s) = b.starts().into_iter().next().ok_or("nothing to start in this build")?;
    let line = |a: &[String]| a.iter().map(|x| if x.contains(' ') { format!("\"{x}\"") } else { x.clone() }).collect::<Vec<_>>().join(" ");
    let (target, args, minimized) = match &s {
        Start::Exe(p, a) => (p.clone(), line(a), false),
        // The console only waits for the game: minimized.
        Start::Hidden(p, a) => (p.clone(), line(a), true),
        Start::Script(p) => (PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into())), format!("/c powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\" & pause", p.display()), false),
    };
    // The icon of the build's launcher, else of what it starts.
    let icon = b.starts().iter().find(|(l, _)| *l == "Launcher").map_or(s.program().to_path_buf(), |(_, l)| l.program().to_path_buf());
    let file = install::known_folder(true)?.join(format!("GTA VI ({}).lnk", b.name()));
    install::make_link(&file, &target, &args, &b.dir, &icon, &format!("Start GTA VI with {}", b.name()), minimized)?;
    Ok(format!("made {}", file.display()))
}

/// The folders where VI Tools looks for builds: the given ones, its own folder and the one above.
pub fn bases(args: &[String]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = args.iter().map(PathBuf::from).filter(|p| p.is_dir()).collect();
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        v.extend(d.parent().map(Path::to_path_buf));
        v.push(d);
    }
    let setup = vodka_setup_dir();
    v.extend(setup.iter().filter(|d| Kind::detect(d).is_some()).cloned());
    // VI Tools 0.14.0 put new builds beside Vodka's setup install, where nothing looked for them.
    v.extend(setup.as_deref().and_then(Path::parent).map(stray).unwrap_or_default());
    v
}

/// The folders right below `dir` that VI Tools installed a build into.
fn stray(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join(STATE).is_dir() && Build::open(p).is_some()).collect()
}

/// What VODKA-Setup.exe notes below HKCU: InstallDir.
const VODKA_KEY: &str = "Software\\VODKA";

/// Where VODKA-Setup.exe installs for this user: the folder it noted in HKCU\Software\VODKA, else its
/// default %LOCALAPPDATA%\VODKA.
fn vodka_setup_dir() -> Option<PathBuf> {
    reg_string(VODKA_KEY, "InstallDir").map(PathBuf::from).or_else(|| std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("VODKA")))
}

/// A text value below HKEY_CURRENT_USER, if it is there and not empty.
#[cfg(windows)]
fn reg_string(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, value) = (w(key), w(value));
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: valid NUL-terminated names; buf holds len bytes.
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
    (r == 0).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)])).filter(|s| !s.is_empty())
}

#[cfg(not(windows))]
fn reg_string(_: &str, _: &str) -> Option<String> {
    None
}

/// Every build in a base folder, its Builds folder, or one level below either; LarpCity first, the others by name.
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
    out.sort_by_cached_key(|b| (b.kind != Kind::LarpCity, b.name().to_lowercase(), b.dir.clone()));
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

/// GitHub answers 403 or 429 once its 60 requests an hour without a login are used up, and says when they are back.
fn why(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(403 | 429, r) => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let back = r.header("x-ratelimit-reset").and_then(|t| t.parse::<u64>().ok()).map_or(String::new(), |t| format!(", free again in {} min", t.saturating_sub(now) / 60 + 1));
            format!("its limit of requests per hour is reached{back}")
        }
        e => e.to_string(),
    }
}

/// The tag of the newest normal release by GitHub's web page, which has no such limit: it leads to the release.
fn newest_tag(repo: &str) -> Option<String> {
    let r = agent().head(&format!("https://github.com/{repo}/releases/latest")).set("User-Agent", UA).call().ok()?;
    tag_in(r.get_url())
}

fn tag_in(url: &str) -> Option<String> {
    url.split_once("/releases/tag/").map(|(_, t)| t.to_string()).filter(|t| !t.is_empty())
}

/// Where the release lists are kept.
fn lists() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("vi-tools").join("releases")
}

/// Has the next check ask for every list again, however fresh: the player clicked for it.
pub fn ask_again() {
    age_lists(&lists());
}

fn age_lists(dir: &Path) {
    let then = std::time::SystemTime::now() - FRESH;
    for f in fs::read_dir(dir).into_iter().flatten().flatten() {
        if f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t > then) {
            let _ = File::options().write(true).open(f.path()).and_then(|f| f.set_modified(then));
        }
    }
}

/// A release list kept on disk is used without asking for this long.
const FRESH: Duration = Duration::from_secs(5 * 60);
/// And for this long when the host does not answer.
const KEPT: Duration = Duration::from_secs(24 * 3600);

/// The release list in `file` while it is fresh, else what `ask` gets, which is kept there. An older list, with
/// why it is one, when `ask` fails: better than a mirror that may lag behind, or nothing.
fn kept_list(file: &Path, ask: impl FnOnce() -> R<String>) -> R<(Vec<Release>, Option<String>)> {
    let parse = |t: &str| -> R<Vec<Release>> {
        let mut v: Vec<Release> = serde_json::from_str(t)?;
        // A release is out some seconds before its files are: until then it is no update.
        v.retain(|r| !r.draft && !r.assets.is_empty());
        if v.is_empty() {
            return Err("no releases".into());
        }
        v.sort_by(|a, b| b.published_at.cmp(&a.published_at));
        Ok(v)
    };
    let age = fs::metadata(file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    let kept = |max: Duration| age.filter(|a| *a < max).and_then(|_| parse(&fs::read_to_string(file).ok()?).ok());
    if let Some(v) = kept(FRESH) {
        return Ok((v, None));
    }
    match ask().and_then(|t| Ok((parse(&t)?, t))) {
        Ok((v, t)) => {
            // Whole or not at all: two threads may ask for the same list. Without it the next start asks again.
            let part = file.with_extension(format!("{:?}.part", std::thread::current().id()));
            let _ = fs::create_dir_all(file.parent().unwrap()).and_then(|_| fs::write(&part, t)).and_then(|_| fs::rename(&part, file));
            Ok((v, None))
        }
        Err(e) => kept(KEPT).map(|v| (v, Some(e.to_string()))).ok_or(e),
    }
}

/// The release list, newest first, from each host in turn; and the host it came from.
pub fn fetch_releases(src: Source, w: &Worker) -> Result<(String, Vec<Release>), String> {
    // shortcut: one page (100 on GitHub, 50 on Gitea); an installed version older than that shows as unknown.
    // A list from before, of a host that does not answer now.
    let mut before: Option<(String, Vec<Release>)> = None;
    let mut errors = Vec::new();
    for (i, (host, repo)) in src.hosts.iter().enumerate() {
        let url = if host == "github.com" { format!("https://api.github.com/repos/{repo}/releases?per_page=100") } else { format!("https://{host}/api/v1/repos/{repo}/releases?limit=50") };
        let file = lists().join(format!("{}.json", format!("{host}_{repo}").replace(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-', "_")));
        match kept_list(&file, || {
            let mut t = String::new();
            agent().get(&url).set("User-Agent", UA).set("Accept", "application/vnd.github+json").call().map_err(why)?.into_reader().read_to_string(&mut t)?;
            Ok(t)
        }) {
            Ok((mut v, old)) => {
                if src == Kind::VodkaContinued.source() {
                    // Its list also has tests of its native renderer and Vodka 0.9 with less memory use, which are other packages.
                    v.retain(|r| Kind::VodkaContinued.asset(r).is_some());
                }
                if let Some(e) = old {
                    let newest = if host == "github.com" { newest_tag(repo) } else { None };
                    if !newest.as_ref().is_some_and(|t| v.iter().any(|r| r.tag_name == *t)) {
                        w.warn(match newest {
                            Some(t) => format!("{repo}: {t} is out, but GitHub does not give its files yet: {e}."),
                            None => format!("{host}/{repo}: {e}. Using the release list from before."),
                        });
                        before = before.or(Some((host.clone(), v)));
                        continue;
                    }
                }
                // A mirror can lag behind the list from before.
                let newer = |b: &(String, Vec<Release>)| v.first().zip(b.1.first()).is_some_and(|(v, b)| update::is_newer(&v.tag_name, &b.tag_name));
                if let Some(b) = before.take().filter(|b| !newer(b)) {
                    return Ok(b);
                }
                return Ok((host.clone(), v));
            }
            Err(e) => {
                if let Some((next, _)) = src.hosts.get(i + 1) {
                    w.warn(format!("{host}/{repo}: {}. Trying {next} instead.", e));
                }
                errors.push(format!("{host}: {}", e));
            }
        }
    }
    if let Some(b) = before {
        return Ok(b);
    }
    Err(if errors.is_empty() { "no source".into() } else { errors.join("; ") })
}

/// Downloads a release file from the project's own pages, checked against the SHA-256 GitHub lists
/// for it or, on a mirror, against the release's *SHA256SUMS.txt, or for Darner against the BLAKE3 hash
/// Radicle lists, else the SHA-256 in the release's text. Without any of them nothing is installed.
pub fn download(src: Source, r: &Release, a: &Asset, dest: &Path, w: &Worker) -> R<()> {
    if !src.owns(&a.browser_download_url) {
        return Err(format!("{} is not on {}'s release pages: not downloaded", a.browser_download_url, src.label()).into());
    }
    // Many of Darner's releases are never listed on Radicle, or only days later.
    let listed = if src == Kind::Darner.source() { cids_in(&radicle(Kind::Darner)?, a) } else { Vec::new() };
    if !listed.is_empty() {
        install::fetch(&a.browser_download_url, dest, None, a.size, &a.name, w)?;
        let mut h = blake3::Hasher::new();
        std::io::copy(&mut File::open(dest)?, &mut h)?;
        if !listed.contains(&cid(h.finalize().as_bytes())) {
            let _ = fs::remove_file(dest);
            return Err(format!("{}: its BLAKE3 hash is not the one Radicle lists: not installed", a.name).into());
        }
        w.ok(format!("{}: BLAKE3 verified against Radicle.", a.name));
        return Ok(());
    }
    let sha = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).map(str::to_string).or_else(|| {
        install::sum_for(&agent().get(&src.sums(r)?).set("User-Agent", UA).call().ok()?.into_string().ok()?, &a.name)
    });
    let sha = sha.or_else(|| sum_in_body(r, &a.name).filter(|_| src == Kind::Darner.source()));
    let sha = sha.ok_or(format!("no SHA-256 published for {}: not installed", a.name))?;
    install::fetch(&a.browser_download_url, dest, Some(&sha), a.size, &a.name, w)
}

/// The repository of Darner or Coroq on Radicle.
pub fn radicle_id(kind: Kind) -> R<&'static str> {
    match kind {
        Kind::Darner => Ok("z3ULDktgDAGeQZNxJa1e6gfoNzFzt"),
        Kind::Coroq => Ok("z4UZCHMaBaq3yLXwHoG1q5DXVQL5U"),
        _ => Err(format!("{} is not on Radicle", kind.name()).into()),
    }
}

/// Its releases there, which the maintainers sign.
fn radicle(kind: Kind) -> R<serde_json::Value> {
    Ok(agent().get(&format!("https://oak.radicle.garden/api/v1/repos/rad:{}/releases", radicle_id(kind)?)).set("User-Agent", UA).call()?.into_json()?)
}

/// Whether a signed release was made from `commit`, and names no other tag than `tag`.
pub fn signed_commit(kind: Kind, tag: &str, commit: &str) -> R<bool> {
    Ok(radicle(kind)?.as_array().into_iter().flatten().any(|r| r["oid"] == commit && r["tagName"].as_str().is_none_or(|t| t == tag)))
}

/// The SHA-256 in the text of a release, on a line that names the file: "sha256 of darner.exe: <hash>".
fn sum_in_body(r: &Release, name: &str) -> Option<String> {
    let hash = |w: &&str| w.len() == 64 && w.bytes().all(|c| c.is_ascii_hexdigit());
    r.body.as_deref()?.lines().filter(|l| l.contains(name)).find_map(|l| l.split(|c: char| !c.is_ascii_alphanumeric()).find(hash)).map(str::to_lowercase)
}

/// The content ids Radicle lists for the file `a`: same name, same size, not withdrawn.
// shortcut: matched by name and size, as Radicle's newer Darner releases name no tag; two releases of one size would both pass.
fn cids_in(list: &serde_json::Value, a: &Asset) -> Vec<String> {
    let files = list.as_array().into_iter().flatten().flat_map(|r| r["artifacts"].as_array().into_iter().flatten());
    files
        .filter(|f| f["name"] == a.name.as_str() && f["metadata"]["sizeBytes"] == a.size && f["redactions"].as_array().is_none_or(|x| x.is_empty()))
        .filter_map(|f| Some(f["cid"].as_str()?.to_string()))
        .collect()
}

/// A BLAKE3 hash as a content id (CIDv1, raw): "b" and the bytes in lower-case base32.
fn cid(hash: &[u8; 32]) -> String {
    let (mut out, mut bits, mut n) = (String::from("b"), 0u32, 0);
    for b in [0x01, 0x55, 0x1e, 0x20].iter().chain(hash) {
        bits = bits << 8 | *b as u32;
        n += 8;
        while n >= 5 {
            n -= 5;
            out.push(b"abcdefghijklmnopqrstuvwxyz234567"[(bits >> n & 31) as usize] as char);
        }
    }
    if n > 0 {
        out.push(b"abcdefghijklmnopqrstuvwxyz234567"[(bits << (5 - n) & 31) as usize] as char);
    }
    out
}

/// Puts a program that comes without a zip into one, so it installs and rolls back like the others.
fn wrap(exe: &Path, zip_path: &Path) -> R<()> {
    let mut z = ZipWriter::new(File::create(zip_path)?);
    z.start_file(exe.file_name().unwrap_or_default().to_string_lossy(), SimpleFileOptions::default().compression_method(CompressionMethod::Stored))?;
    std::io::copy(&mut File::open(exe)?, &mut z)?;
    z.finish()?;
    Ok(fs::remove_file(exe)?)
}

/// The release's Windows zip, downloaded into the build's .vi-tools folder.
pub fn fetch_zip(b: &Build, rel: &Release, w: &Worker) -> R<PathBuf> {
    let a = b.asset(rel).ok_or("this release has no Windows package")?;
    let state = b.dir.join(STATE);
    fs::create_dir_all(&state)?;
    let name = a.name.strip_suffix(".001").unwrap_or(&a.name);
    let zip_path = state.join(name);
    if name == a.name {
        download(b.source(), rel, a, &zip_path, w)?;
        if name.ends_with(".exe") {
            let zip = zip_path.with_extension("zip");
            wrap(&zip_path, &zip)?;
            return Ok(zip);
        }
    } else {
        download_parts(b.source(), rel, name, &zip_path, w)?;
    }
    Ok(zip_path)
}

/// A zip the mirror split into name.001, .002 and so on: each part checked as download checks it, then
/// joined, and the whole checked against the SHA-256 the release lists for the zip.
fn download_parts(src: Source, r: &Release, name: &str, dest: &Path, w: &Worker) -> R<()> {
    let sums = src.sums(r).ok_or("the release has no SHA256SUMS.txt: not installed")?;
    let sums = agent().get(&sums).set("User-Agent", UA).call()?.into_string()?;
    let want = install::sum_for(&sums, name).ok_or(format!("no SHA-256 published for {name}: not installed"))?.to_lowercase();
    if dest.is_file() && install::sha256_file(dest)? == want {
        w.log(format!("{name}: already downloaded."));
        return Ok(());
    }
    let mut parts: Vec<&Asset> = r.assets.iter().filter(|a| a.name.strip_prefix(name).and_then(|s| s.strip_prefix('.')).is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))).collect();
    parts.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = File::create(dest)?;
    for p in parts {
        let part = dest.with_file_name(&p.name);
        download(src.clone(), r, p, &part, w)?;
        std::io::copy(&mut File::open(&part)?, &mut out)?;
        fs::remove_file(&part)?;
    }
    drop(out);
    if install::sha256_file(dest)? != want {
        let _ = fs::remove_file(dest);
        return Err(format!("{name}: the joined parts do not match its SHA-256: not installed").into());
    }
    Ok(())
}

/// The one folder every entry of a zip is in ("Kelvaroq-0.3.1-test.46/"), or "" when they are not.
pub fn common_top(names: &[String]) -> String {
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
    // First: a download that fails or is cancelled leaves the launcher as it is.
    let engine = if b.kind == Kind::Suspect { Some(fetch_engine(b, rel, w)?) } else { None };
    let zip_path = fetch_zip(b, rel, w)?;
    let done = install_zip(b, &zip_path, &rel.tag_name, w)?;
    let Some(zip) = engine else { return Ok(done) };
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        suspect_folder_for(&rel.tag_name, Path::new(&local), w);
    }
    w.log("Its launcher unpacks the engine ...");
    match add_engine(b, &zip) {
        Ok(()) => {
            let _ = fs::remove_file(&zip);
            w.ok("Suspect: engine installed.");
            Ok(done)
        }
        // The zip stays: the launcher takes it from there.
        Err(e) => {
            w.warn(format!("Suspect's engine: {e}"));
            Ok(format!("{done}, but not its engine: in its launcher, open Library > Versions and click \"Download engine\""))
        }
    }
}

/// The engine package of a Suspect release, put beside its launcher, which looks for it there.
fn fetch_engine(b: &Build, rel: &Release, w: &Worker) -> R<PathBuf> {
    let a = suspect_engine(rel).ok_or("this release has no engine package")?;
    fs::create_dir_all(&b.dir)?;
    let zip = b.dir.join(&a.name);
    download(b.source(), rel, a, &zip, w)?;
    Ok(zip)
}

/// Suspect's launcher unpacks the engine it came out with from `zip` beside it, checks it and selects it.
fn add_engine(b: &Build, zip: &Path) -> R<()> {
    let out = zip.with_extension("json");
    let status = std::process::Command::new(b.dir.join(SUSPECT_EXE)).arg("--get-engine").arg("--out").arg(&out).current_dir(&b.dir).status();
    let said = fs::read(&out).ok().and_then(|t| serde_json::from_slice::<serde_json::Value>(&t).ok()).unwrap_or_default();
    let _ = fs::remove_file(&out);
    if status?.success() { Ok(()) } else { Err(said["error"].as_str().unwrap_or("its launcher did not install it").into()) }
}

/// Unpacks a checked zip of version `tag` into the build's folder.
pub fn install_zip(b: &Build, zip_path: &Path, tag: &str, w: &Worker) -> R<String> {
    let state = b.dir.join(STATE);
    fs::create_dir_all(&state)?;

    let from = b.installed().unwrap_or("unknown".into());
    let mut backup = b.backups().join(format!("{from}_to_{}", tag));
    for n in 2.. {
        if !backup.exists() {
            break;
        }
        backup = b.backups().join(format!("{from}_to_{}_{n}", tag));
    }
    w.log(format!("Unpacking {} into {} ...", zip_path.file_name().unwrap_or_default().to_string_lossy(), b.dir.display()));
    let version = state.join(VERSION_FILE);
    let before = fs::read(&version).ok();
    let mut s = Summary::default();
    let done = apply(&b.dir, zip_path, b.kind, &backup, &mut s, w).and_then(|_| {
        fs::write(&version, tag)?;
        // The journal names versions as installed() reads them, which a rollback compares with.
        let to = b.installed().unwrap_or(tag.to_string());
        install::write_journal(&backup, &from, &to, true, &s.added)
    });
    if let Err(e) = done {
        let e = install::undo(&b.dir, &backup, &s.added, &*e);
        let _ = match before {
            Some(v) => fs::write(&version, v),
            None => fs::remove_file(&version),
        };
        return Err(e);
    }
    install::prune_backups(&b.backups());

    // Keep only the zip just installed.
    for e in fs::read_dir(&state)?.flatten() {
        let p = e.path();
        if p.is_file() && p != zip_path && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) {
            let _ = fs::remove_file(p);
        }
    }
    w.ok(format!("{} {} installed: {} added, {} replaced, {} outdated removed, {} of yours kept.", b.name(), tag, s.added.len(), s.replaced, s.removed, s.kept));
    w.log(format!("Backup for a rollback: {}", backup.display()));
    Ok(format!("{} {} installed", b.name(), tag))
}

#[derive(Default)]
struct Summary {
    added: Vec<String>,
    replaced: usize,
    removed: usize,
    kept: usize,
}

fn apply(root: &Path, zip_path: &Path, kind: Kind, backup: &Path, s: &mut Summary, w: &Worker) -> R<()> {
    let save = |rel: &str| install::keep(root, backup, rel);
    let protected = kind.protected();
    let mut zip = ZipArchive::new(File::open(zip_path)?)?;
    let top = common_top(&zip.file_names().map(|n| n.replace('\\', "/")).collect::<Vec<_>>());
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
                fs::write(&dst, &new).map_err(|e| format!("{rel}: {e}"))?;
                s.replaced += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(dst.parent().unwrap())?;
                // Noted first: an undo has to remove half a file too.
                s.added.push(rel);
                fs::write(&dst, &new)?;
            }
            // There, but not readable: never taken for a file the install adds.
            Err(e) => return Err(format!("{rel}: {e}").into()),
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
    Ok(())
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
    if matches!(b.kind, Kind::Custom | Kind::Darner) {
        fs::write(b.dir.join(STATE).join(VERSION_FILE), &r.from)?;
    }
    if let (Kind::Suspect, Some(local)) = (b.kind, std::env::var_os("LOCALAPPDATA")) {
        suspect_folder_for(&r.from, Path::new(&local), w);
    }
    Ok(format!("{} rolled back from {} to {}", b.name(), r.to, r.from))
}

/// Where a fresh install puts the folder it replaced, beside the builds.
pub const OLD_INSTALLS: &str = "Old installs";
/// In a build's .vi-tools: the folder of the install it replaced, then that install's version.
const PREVIOUS: &str = "previous.txt";

/// The install a fresh install replaced, if its folder is still there: its folder and version.
pub fn previous(b: &Build) -> Option<(PathBuf, String)> {
    let t = fs::read_to_string(b.dir.join(STATE).join(PREVIOUS)).ok()?;
    let mut l = t.lines();
    let dir = PathBuf::from(l.next()?.trim());
    let version = l.next().unwrap_or("").trim().to_string();
    dir.is_dir().then_some((dir, version))
}

/// The release in a new folder, as larp-more-better asks for 0.7: the zip unpacked into <dir>.new, the
/// player's files copied over (what protected() keeps), the shader caches moved over. Then the old
/// folder goes to "Old installs" and the new one takes its name, so its path stays the same.
pub fn install_fresh(b: &Build, rel: &Release, w: &Worker) -> R<String> {
    if let Some(p) = b.running() {
        return Err(format!("{p} is running: close it first").into());
    }
    let zip_path = fetch_zip(b, rel, w)?;
    let from = b.installed().unwrap_or("unknown".into());
    let new = b.dir.with_file_name(format!("{}.new", b.dir.file_name().unwrap_or_default().to_string_lossy()));
    // Removes the new folder, but never with the player's shader caches in it.
    let discard = || move_caches(&new, &b.dir).and_then(|_| Ok(fs::remove_dir_all(&new)?));
    if new.exists() {
        discard()?;
    }
    fs::create_dir_all(&new)?;
    w.log(format!("Unpacking {} into {} ...", zip_path.file_name().unwrap_or_default().to_string_lossy(), new.display()));
    let unpacked = apply(&new, &zip_path, b.kind, &new.join(STATE).join("unused"), &mut Summary::default(), w).and_then(|_| {
        // The player's files: settings, saves, mods. Caches are moved below, not copied.
        let protected = b.kind.protected();
        let mut n = 0;
        for rel in files_below(&b.dir, "") {
            if protected(&rel) && !rel.starts_with("cache") && !rel.starts_with(".vi-tools/") {
                let dst = new.join(&rel);
                fs::create_dir_all(dst.parent().unwrap())?;
                fs::copy(b.dir.join(&rel), dst)?;
                n += 1;
            }
        }
        Ok(n)
    });
    let kept = match unpacked {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_dir_all(&new);
            return Err(e);
        }
    };
    let caches = match move_caches(&b.dir, &new) {
        Ok(n) => n,
        Err(e) => {
            let _ = discard();
            return Err(e);
        }
    };
    let old = unique(&b.dir.parent().unwrap_or(&b.dir).join(OLD_INSTALLS).join(format!("{} {from}", b.dir.file_name().unwrap_or_default().to_string_lossy())));
    if let Err(e) = swap(&b.dir, &new, &old) {
        let _ = discard();
        return Err(format!("could not swap the folders ({e}); {} is as before", b.dir.display()).into());
    }
    fs::create_dir_all(b.dir.join(STATE))?;
    fs::write(b.dir.join(STATE).join(VERSION_FILE), &rel.tag_name)?;
    fs::write(b.dir.join(STATE).join(PREVIOUS), format!("{}\n{from}\n", old.display()))?;
    w.ok(format!("{} {} installed in a fresh folder: {kept} of your files copied, {caches} folder(s) with shader caches or texture packs moved. {from} is in {}.", b.name(), rel.tag_name, old.display()));
    Ok(format!("{} {} installed fresh", b.name(), rel.tag_name))
}

/// Puts the install a fresh install replaced back, and keeps the current one in "Old installs".
pub fn switch_back(b: &Build) -> R<String> {
    if let Some(p) = b.running() {
        return Err(format!("{p} is running: close it first").into());
    }
    let (prev, version) = previous(b).ok_or("there is no earlier install to switch back to")?;
    let now = b.installed().unwrap_or("unknown".into());
    move_caches(&b.dir, &prev)?;
    let old = unique(&prev.with_file_name(format!("{} {now}", b.dir.file_name().unwrap_or_default().to_string_lossy())));
    if let Err(e) = swap(&b.dir, &prev, &old) {
        let _ = move_caches(&prev, &b.dir);
        return Err(format!("could not swap the folders: {e}").into());
    }
    fs::create_dir_all(b.dir.join(STATE))?;
    fs::write(b.dir.join(STATE).join(PREVIOUS), format!("{}\n{now}\n", old.display()))?;
    Ok(format!("{} is back at {version}; {now} is in {}", b.name(), old.display()))
}

/// Renames `cur` to `old` and `next` to `cur`; puts `cur` back if the second step fails.
fn swap(cur: &Path, next: &Path, old: &Path) -> std::io::Result<()> {
    fs::create_dir_all(old.parent().unwrap_or(old))?;
    fs::rename(cur, old)?;
    if let Err(e) = fs::rename(next, cur) {
        let _ = fs::rename(old, cur);
        return Err(e);
    }
    Ok(())
}

/// Moves the cache* folders of `from` and larp-more-better's packs (60 GB of textures its setup made) into `to`
/// (a rename: same drive, instant). Returns how many.
fn move_caches(from: &Path, to: &Path) -> R<usize> {
    let mut n = 0;
    for e in fs::read_dir(from)?.flatten() {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        if e.path().is_dir() && (name.starts_with("cache") || name == "packs") && !to.join(e.file_name()).exists() {
            fs::rename(e.path(), to.join(e.file_name()))?;
            n += 1;
        }
    }
    Ok(n)
}

/// `p`, or `p (2)`, `p (3)` and so on: the first that does not exist.
fn unique(p: &Path) -> PathBuf {
    (1..).map(|n| if n == 1 { p.to_path_buf() } else { p.with_file_name(format!("{} ({n})", p.file_name().unwrap_or_default().to_string_lossy())) }).find(|p| !p.exists()).unwrap()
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
        assert_eq!(Build::fixed(Kind::Vodka, d.clone()).starts()[0].1, Start::Exe(d.join("vodka-launcher.exe"), vec!["--play".into()]));
        assert!(labels(Kind::VodkaContinued).is_empty());
        fs::write(d.join("vodka-continued-launcher.exe"), "").unwrap();
        assert_eq!(labels(Kind::VodkaContinued), ["Play", "Launcher"]);
        assert_eq!(labels(Kind::LarpMoreBetter), ["Play"]);
        assert!(labels(Kind::Kelvaroq).is_empty());
        assert!(labels(Kind::Suspect).is_empty());
        fs::write(d.join(SUSPECT_EXE), "").unwrap();
        assert_eq!(labels(Kind::Suspect), ["Play", "Launcher"]);
        // Darner gets the game's path, as a shortcut to it would give it.
        fs::write(d.join("darner.exe"), "").unwrap();
        let game = d.join("The Game").join(install::GAME_EXE);
        fs::create_dir_all(game.parent().unwrap()).unwrap();
        fs::write(&game, "").unwrap();
        install::set_game_dir(&d, &game.parent().unwrap().display().to_string()).unwrap();
        let args: Vec<String> = vec!["run".into(), game.display().to_string(), "--execute".into()];
        // (Hidden or not is up to the files of DLSS on this PC.)
        assert!([Start::Exe(d.join("darner.exe"), args.clone()), Start::Hidden(d.join("darner.exe"), args)].contains(&Build::fixed(Kind::Darner, d.clone()).starts()[0].1));
        assert!(darner_asks(&d, &d.join("home")));
        put(&d, "home/nvidia-sdk/Streamline/bin/x64/nvngx_dlss.dll", "");
        assert!(!darner_asks(&d, &d.join("home")));
        put(&d, "other/amd-fidelityfx/declined", "");
        assert!(!darner_asks(&d, &d.join("other")));
        assert_eq!(labels(Kind::Darner), ["Play"]);
        let _ = fs::remove_dir_all(&d);
    }

    fn put(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    /// GitHub's limit is reached by a few starts in a row when each asks for every list.
    #[test]
    fn keeps_release_lists() {
        let d = tmp("lists");
        let file = d.join("releases").join("a.json");
        let list = |tag: &str| Ok(format!(r#"[{{"tag_name":"{tag}","name":null,"prerelease":false,"draft":false,"published_at":null,"body":null,"assets":[{{"name":"a.zip","size":1,"browser_download_url":""}}]}}]"#));
        let tag = |r: R<(Vec<Release>, Option<String>)>| r.map(|(v, old)| (v[0].tag_name.clone(), old)).map_err(|e| e.to_string());
        let ok = |t: &str| Ok((t.to_string(), None));
        let aged = |s: u64| File::options().write(true).open(&file).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(s)).unwrap();
        assert_eq!(tag(kept_list(&file, || Err("403".into()))), Err("403".into()), "nothing kept yet");
        assert_eq!(tag(kept_list(&file, || list("v1"))), ok("v1"));
        assert_eq!(tag(kept_list(&file, || panic!("asked although the list is fresh"))), ok("v1"));
        aged(6 * 60);
        assert_eq!(tag(kept_list(&file, || Err("403".into()))), Ok(("v1".into(), Some("403".into()))));
        assert_eq!(tag(kept_list(&file, || list("v2"))), ok("v2"));
        age_lists(file.parent().unwrap());
        assert_eq!(tag(kept_list(&file, || list("v2.1"))), ok("v2.1"), "a click asks although the list is fresh");
        age_lists(file.parent().unwrap());
        assert_eq!(tag(kept_list(&file, || Err("403".into()))), Ok(("v2.1".into(), Some("403".into()))), "and still has it when that fails");
        assert_eq!(tag_in("https://github.com/a/b/releases/tag/v0.7.2").as_deref(), Some("v0.7.2"));
        assert_eq!(tag_in("https://github.com/a/b/releases"), None);
        aged(25 * 3600);
        assert_eq!(tag(kept_list(&file, || Err("403".into()))), Err("403".into()), "too old");
        let early = r#"[{"tag_name":"v4","name":null,"prerelease":false,"draft":false,"published_at":"2","body":null,"assets":[]},"#;
        assert_eq!(tag(kept_list(&file, || Ok(list("v3")?.replacen('[', early, 1)))), ok("v3"), "v4 is out, but its files are not there yet");
        fs::write(&file, "cut off").unwrap();
        assert_eq!(tag(kept_list(&file, || list("v3"))), ok("v3"));
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    /// 3.0.0 renamed the engine package, the programs and the data folder.
    #[test]
    fn follows_suspects_new_names() {
        let a = |n: &str| Asset { name: n.into(), size: 1, browser_download_url: String::new(), digest: None };
        let rel = |names: &[&str]| Release { tag_name: "v3.0.0".into(), name: None, prerelease: false, draft: false, published_at: None, body: None, assets: names.iter().map(|n| a(n)).collect() };
        let new = rel(&["Suspect-Native-3.0.0-source.zip", "Suspect-Native-3.0.0.exe", "Suspect-Classic-3.0.0-source.zip", "Suspect-Classic-3.0.0.zip", "Suspect-v3.0.0-source.zip", SUSPECT_EXE]);
        assert_eq!(suspect_engine(&new).unwrap().name, "Suspect-Classic-3.0.0.zip");
        assert_eq!(Kind::Suspect.asset(&new).unwrap().name, SUSPECT_EXE);
        assert_eq!(suspect_engine(&rel(&["VIctory-Suspect-Engine-2.4.0.zip"])).unwrap().name, "VIctory-Suspect-Engine-2.4.0.zip");

        let d = tmp("suspect-home");
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let (new, old) = (d.join("Suspect"), d.join("VIctorySuspect"));
        assert_eq!(suspect_home_in(&d), new, "a new player");
        put(&old, "data/save", "mine");
        assert_eq!(suspect_home_in(&d), old, "not renamed yet");
        fs::create_dir_all(new.join("launcher")).unwrap();
        assert_eq!(suspect_home_in(&d), old, "a Suspect folder without data does not hide the saves");
        fs::remove_dir_all(&new).unwrap();
        fs::rename(&old, &new).unwrap();
        put(&new, "launcher/home.lock", "");
        assert_eq!(suspect_home_in(&d), new);
        suspect_folder_for("v3.0.0", &d, &w);
        assert!(new.is_dir(), "3.x keeps the new name");
        suspect_folder_for("2.4.0", &d, &w);
        assert_eq!(fs::read_to_string(old.join("data/save")).unwrap(), "mine");
        assert!(!new.exists() && suspect_home_in(&d) == old);
        assert_eq!(suspect_data(&old), old.join("data"));
        put(&old, "launcher/config.json", r#"{"engine":"native"}"#);
        assert_eq!(suspect_data(&old), old.join("data"), "chosen, but not installed");
        put(&old, "native/suspect-native.exe", "");
        assert_eq!(suspect_data(&old), old.join("native/home/data"));
        put(&new, "home.txt", &d.join("Elsewhere").display().to_string());
        assert_eq!(suspect_home_in(&d), d.join("Elsewhere"));
        let _ = fs::remove_dir_all(&d);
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
        // Unpacked over Vodka.
        put(&d.join("VC"), "vodka.exe", "");
        put(&d.join("VC"), "vodka-continued.exe", "");
        put(&d.join("Kelvaroq"), "Kelvaroq.exe", "");
        put(&d.join("Kelvaroq"), "kelvaroq-files.json", "{}");
        put(&d.join("Kelvaroq"), "RELEASE_NOTES.md", "# Kelvaroq 0.3.1-test.46\n");
        put(&d.join("Coroq"), "Coroq.exe", "");
        put(&d.join("Coroq"), "coroq-files.json", "{}");
        put(&d.join("Coroq"), "RELEASE_NOTES.md", "# Coroq 1.5.1\n");
        put(&d.join("Darner"), "darner.exe", "");
        put(&d.join("Darner"), ".vi-tools/installed.txt", "v2026.12.24.04");
        put(&d.join("Suspect"), SUSPECT_EXE, "");
        put(&d.join("Suspect"), ".vi-tools/installed.txt", "v2.4.0");
        put(&d.join("CNF"), "launch.cmd", "");
        put(&d.join("CNF"), "bin/cnf.exe", "");
        put(&d.join("CNF"), "README-SKODAR.txt", "Skodar build for cnf ee424ca0e9\r\n\r\nINSTALL");
        put(&d.join("Downloads"), SUSPECT_EXE, "");
        // The game it makes, a loose one in a folder of other things, and one beside the game: no builds.
        put(&d.join("Builds").join("native"), "darner.exe", "");
        put(&d.join("Downloads"), "darner.exe", "");
        put(&d.join("Game"), "darner.exe", "");
        put(&d.join("Game"), ".vi-tools/installed.txt", "v2026.12.24.04");
        put(&d.join("Game"), install::GAME_EXE, "");
        put(&d.join("other"), "bin/larp.exe", "");
        let found: Vec<(Kind, Option<String>)> = scan(&[d.clone()]).into_iter().map(|b| (b.kind, b.installed())).collect();
        let v = |s: &str| Some(s.to_string());
        assert_eq!(found, [(Kind::LarpCity, v("v1.3.1")), (Kind::Cnf, v("ee424ca0e9")), (Kind::Coroq, v("1.5.1")), (Kind::Darner, v("v2026.12.24.04")), (Kind::Kelvaroq, v("0.3.1-test.46")), (Kind::LarpMoreBetter, v("v0.6.2")), (Kind::Suspect, None), (Kind::Vodka, v("0.7.7")), (Kind::VodkaContinued, None)]);
        assert!(same_version("v0.7.7", "0.7.7") && !same_version("v0.7.7", "0.7.6"));
        assert!(same_version("vodka-continued-1.1.2", "1.1.2") && !same_version("vodka-continued-1.1.2-beta.3", "1.1.2"));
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

    /// Darner's file as Radicle names it, and Coroq's SHA256SUMS.txt, which is no release file.
    #[test]
    fn finds_the_hashes_of_darner_and_coroq() {
        assert_eq!(cid(blake3::hash(b"").as_bytes()), "bafkr4ifpcne3t5pzugtkaqcn5i3nzskjtpfslsnnyejlpte2spfoihzsmi");
        let list = serde_json::json!([{ "artifacts": [
            { "cid": "good", "name": "darner.exe", "metadata": { "sizeBytes": 5 }, "redactions": [] },
            { "cid": "withdrawn", "name": "darner.exe", "metadata": { "sizeBytes": 5 }, "redactions": [{}] },
            { "cid": "older", "name": "darner.exe", "metadata": { "sizeBytes": 4 }, "redactions": [] },
        ]}]);
        let a = |name: &str, url: &str| Asset { name: name.into(), size: 5, browser_download_url: url.into(), digest: None };
        assert_eq!(cids_in(&list, &a("darner.exe", "")), ["good"]);
        let sha = "8D4682890b4eab29722c6bb5cee10222394f2304fcde1ff04b975e34741ddc95";
        let rel = |size, body: &str| Release { tag_name: "v1".into(), name: None, prerelease: false, draft: false, published_at: None, body: Some(body.into()), assets: vec![Asset { size, ..a("darner.exe", "") }] };
        assert!(cids_in(&list, &rel(9, "").assets[0]).is_empty());
        assert_eq!(sum_in_body(&rel(5, &format!("New\n\nsha256 of darner.exe: {sha}")), "darner.exe"), Some(sha.to_lowercase()));
        assert_eq!(sum_in_body(&rel(5, &format!("sha256 of other.exe: {sha}\ndarner.exe: 1234")), "darner.exe"), None);

        let sums = |url: &str| Kind::Coroq.source().sums(&Release { tag_name: "v1".into(), name: None, prerelease: false, draft: false, published_at: None, body: None, assets: vec![a("SHA256SUMS.txt", url)] });
        assert!(sums("https://git.gtahub.st/InternalEXE/coroq/raw/branch/downloads/v1/SHA256SUMS.txt").is_some());
        assert!(sums("https://git.gtahub.st/someone/coroq/raw/branch/downloads/v1/SHA256SUMS.txt").is_none());
        assert!(sums("https://git.gtahub.st/InternalEXE/coroq/raw/branch/someone/v1/SHA256SUMS.txt").is_none());
        for x in ["..", "%2e%2e", "%2E."] {
            assert!(sums(&format!("https://git.gtahub.st/InternalEXE/coroq/releases/download/{x}/{x}/{x}/someone/x/SHA256SUMS.txt")).is_none());
        }
    }

    /// Darner's update from its wrapped program, then a rollback: what it made itself and the player's files stay.
    #[test]
    fn updates_darner_and_rolls_back() {
        let root = tmp("darner");
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let b = Build::fixed(Kind::Darner, root.clone());
        for (tag, text) in [("v1", "one"), ("v2", "two")] {
            put(&root, "pack/darner.exe", text);
            wrap(&root.join("pack/darner.exe"), &root.join("pack/darner.zip")).unwrap();
            install_zip(&b, &root.join("pack/darner.zip"), tag, &w).unwrap();
            put(&root, "native/render.pack", "made here");
            put(&root, "game-dir.txt", "mine");
        }
        assert_eq!((b.installed().as_deref(), Kind::detect(&root)), (Some("v2"), Some(Kind::Darner)));
        roll_back(&b, &w).unwrap();
        let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!((read("darner.exe").as_str(), b.installed().as_deref()), ("one", Some("v1")));
        assert_eq!((read("native/render.pack").as_str(), read("game-dir.txt").as_str()), ("made here", "mine"));
        let _ = fs::remove_dir_all(&root);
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

    /// An update that hits a file another program holds: every file, the version and the backups are as before.
    #[test]
    #[cfg(windows)]
    fn undoes_an_install_that_fails() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tmp("undo");
        let b = Build::fixed(Kind::Vodka, root.clone());
        for (rel, t) in [("CHANGELOG.md", "## 0.7.6 - x\n"), ("vodka.exe", "exe 6"), ("last.dll", "dll 6"), (".vi-tools/installed.txt", "v0.7.6")] {
            put(&root, rel, t);
        }
        let zip_path = root.join(STATE).join("vodka-win64.zip");
        let mut z = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        for (rel, t) in [("CHANGELOG.md", "## 0.7.7 - y\n"), ("vodka.exe", "exe 7"), ("new/deep/a.dll", "new"), ("last.dll", "dll 7")] {
            z.start_file(rel, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(t.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let files = || files_below(&root, "").into_iter().map(|f| (fs::read(root.join(&f)).unwrap_or_default(), f)).collect::<std::collections::BTreeSet<_>>();
        let before = files();
        // Others may read it (1), or not even that (0).
        for share in [1, 0] {
            let held = fs::OpenOptions::new().read(true).share_mode(share).open(root.join("last.dll")).unwrap();
            let e = install_zip(&b, &zip_path, "v0.7.7", &w).unwrap_err().to_string();
            drop(held);
            assert!(e.starts_with("last.dll: "), "{e}");
            assert!(e.ends_with("as before."), "{e}");
            assert_eq!(files(), before);
            assert!(!root.join("new").exists() && b.last_install().is_none());
        }
        install_zip(&b, &zip_path, "v0.7.7", &w).unwrap();
        assert_eq!((b.installed().as_deref(), fs::read_to_string(root.join("last.dll")).unwrap().as_str()), (Some("0.7.7"), "dll 7"));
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
        let dropin_from = Asset { name: "LarpMoreBetter-0.7.0-hotfix1-dropin-from-0.7.0.zip".into(), ..dropin.clone() };
        let asset = Asset { name: name.into(), size: fs::metadata(&zip_path).unwrap().len(), browser_download_url: url, digest: Some(digest) };
        let rel = Release { tag_name: "v0.7.0-hotfix1".into(), name: None, prerelease: true, draft: false, published_at: None, body: None, assets: vec![dropin, dropin_from, asset] };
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
        assert_eq!(b.starts()[0].1, Start::Exe(root.join("larp-launcher.exe"), vec!["--play".into()]));

        roll_back(&b, &w).unwrap();
        assert_eq!(b.installed().as_deref(), Some("v0.6.3"));
        assert_eq!(fs::read_to_string(root.join("bin/shader-replace/a.dxil")).unwrap(), "0.5 pack");
        assert!(root.join("bin/launch.ps1").is_file() && !root.join("larp-launcher.exe").exists());
        let _ = fs::remove_dir_all(&root);
    }

    /// 0.9 says its version in another file and leaves 0.8's bin in place until its launcher's setup is through.
    #[test]
    fn updates_larp_more_better_to_0_9() {
        let root = tmp("lmb09");
        put(&root, "bin/BUILD.txt", "LarpMoreBetter 0.8.1 for Windows x64\n");
        put(&root, "bin/version.json", r#"{"version": "0.8.1", "cache_epoch": "v080-a"}"#);
        put(&root, "bin/larp.exe", "8");
        put(&root, "larp-launcher.exe", "8");
        let zip = |name: &str, files: &[(&str, &str)]| {
            let p = root.join(STATE).join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let mut z = zip::ZipWriter::new(File::create(&p).unwrap());
            for (rel, t) in files {
                z.start_file(format!("LarpMoreBetter/{rel}"), zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(t.as_bytes()).unwrap();
            }
            z.finish().unwrap();
            p
        };
        let new = [("larp-launcher.exe", "9"), ("release-manifest.json", r#"{"version": "0.9.0", "shader_cache_epoch": "v090-1"}"#), ("tools/larp_runtime.dll", "9")];
        let b = Build::fixed(Kind::LarpMoreBetter, root.clone());
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        install_zip(&b, &zip("9.zip", &new), "v0.9.0", &w).unwrap();
        assert_eq!(b.installed().as_deref(), Some("0.9.0"));
        assert!(root.join("bin/larp.exe").is_file());
        roll_back(&b, &w).unwrap();
        assert_eq!((b.installed().as_deref(), fs::read_to_string(root.join("larp-launcher.exe")).unwrap().as_str()), (Some("0.8.1"), "8"));

        // Back to 0.8 by installing it: 0.9's manifest goes.
        install_zip(&b, &zip("9.zip", &new), "v0.9.0", &w).unwrap();
        install_zip(&b, &zip("8.zip", &[("larp-launcher.exe", "8"), ("bin/version.json", r#"{"version": "0.8.1", "cache_epoch": "v080-a"}"#)]), "v0.8.1", &w).unwrap();
        assert_eq!(b.installed().as_deref(), Some("0.8.1"));

        // Alone in a folder it is a build too, and its texture packs move along to a fresh one.
        let (alone, next) = (root.join("alone"), root.join("next"));
        new.iter().for_each(|(rel, t)| put(&alone, rel, t));
        put(&alone, "packs/a.txp", "pack");
        fs::create_dir_all(&next).unwrap();
        assert_eq!((Kind::detect(&alone), Kind::LarpMoreBetter.installed(&alone).as_deref()), (Some(Kind::LarpMoreBetter), Some("0.9.0")));
        assert_eq!(move_caches(&alone, &next).unwrap(), 1);
        assert!(next.join("packs/a.txp").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installs_fresh_and_switches_back() {
        let builds = tmp("fresh");
        let root = builds.join("larp-more-better");
        put(&root, "BUILD.txt", "larp-more-better v0.6.3 for Windows x64\n");
        put(&root, "bin/version.json", r#"{"version": "v0.6.3"}"#);
        put(&root, "bin/launch.ps1", "old");
        put(&root, "options.ini", "mine");
        put(&root, "data/7952987A/saves/x", "save");
        put(&root, "cache-v06/shaders.data", "cache");
        let name = "LarpMoreBetter-0.7.0-hotfix1.zip";
        let zip_path = root.join(STATE).join(name);
        fs::create_dir_all(zip_path.parent().unwrap()).unwrap();
        let mut z = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        for (rel, t) in [("larp-launcher.exe", "7"), ("bin/BUILD.txt", "LarpMoreBetter 0.7.0-hotfix1 for Windows x64\n"), ("bin/version.json", r#"{"version": "0.7.0-hotfix1", "cache_epoch": "v070-a"}"#)] {
            z.start_file(format!("LarpMoreBetter-0.7.0-hotfix1/{rel}"), zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(t.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let digest = format!("sha256:{}", install::sha256_file(&zip_path).unwrap());
        let url = format!("https://github.com/larp-more-better/larp-more-better/releases/download/v0.7.0-hotfix1/{name}");
        let asset = Asset { name: name.into(), size: fs::metadata(&zip_path).unwrap().len(), browser_download_url: url, digest: Some(digest) };
        let rel = Release { tag_name: "v0.7.0-hotfix1".into(), name: None, prerelease: true, draft: false, published_at: None, body: None, assets: vec![asset] };
        let b = Build::fixed(Kind::LarpMoreBetter, root.clone());
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let read = |rel: &str| fs::read_to_string(root.join(rel)).ok();

        install_fresh(&b, &rel, &w).unwrap();
        let old = builds.join(OLD_INSTALLS).join("larp-more-better v0.6.3");
        assert_eq!(b.installed().as_deref(), Some("0.7.0-hotfix1"));
        assert_eq!((read("options.ini").as_deref(), read("data/7952987A/saves/x").as_deref()), (Some("mine"), Some("save")));
        assert!(read("bin/launch.ps1").is_none() && read("BUILD.txt").is_none());
        assert_eq!(read("cache-v06/shaders.data").as_deref(), Some("cache"));
        assert!(old.join("bin/launch.ps1").is_file() && old.join("data/7952987A/saves/x").is_file() && !old.join("cache-v06").exists());
        assert_eq!(previous(&b), Some((old.clone(), "v0.6.3".to_string())));
        assert!(!builds.join("larp-more-better.new").exists());
        // The old install is what Switch back uses: Clean up leaves it.
        let d = disk(&b);
        assert_eq!(d.olds.len(), 1);
        assert!(d.removable().iter().all(|(p, _)| *p != old));

        switch_back(&b).unwrap();
        assert_eq!(b.installed().as_deref(), Some("v0.6.3"));
        assert!(read("bin/launch.ps1").is_some() && read("cache-v06/shaders.data").is_some());
        let newer = builds.join(OLD_INSTALLS).join("larp-more-better 0.7.0-hotfix1");
        assert_eq!(previous(&b).map(|p| p.0), Some(newer.clone()));
        assert!(newer.join("larp-launcher.exe").is_file());
        let _ = fs::remove_dir_all(&builds);
    }

    #[test]
    fn picks_split_zips_and_cleans_up() {
        let part = |n: &str| Asset { name: n.into(), size: 1, browser_download_url: String::new(), digest: None };
        let rel = Release { tag_name: "v0.6.3".into(), name: None, prerelease: false, draft: false, published_at: None, body: None, assets: vec![part("larp-more-better-v0.6.3-SHA256SUMS.txt"), part("larp-more-better-v0.6.3-universal.zip.002"), part("larp-more-better-v0.6.3-universal.zip.001")] };
        assert_eq!(Kind::LarpMoreBetter.asset(&rel).map(|a| a.name.as_str()), Some("larp-more-better-v0.6.3-universal.zip.001"));

        let root = tmp("disk");
        put(&root, "bin/version.json", r#"{"version": "0.7.0", "cache_epoch": "v070-a"}"#);
        put(&root, "cache-v06/shaders.data", "old cache");
        put(&root, "cache-w5-experimental/x", "older");
        put(&root, "cache-v070-a/shaders.data", "in use");
        put(&root, ".vi-tools/LarpMoreBetter-0.7.0.zip", "zip");
        for (n, name) in ["a_to_b", "b_to_c", "c_to_d", "d_to_e"].iter().enumerate() {
            put(&root, &format!(".vi-tools/backup/{name}/f"), "x");
            std::thread::sleep(std::time::Duration::from_millis(20 * (n as u64 + 1)));
        }
        install::prune_backups(&root.join(".vi-tools/backup"));
        let b = Build::fixed(Kind::LarpMoreBetter, root.clone());
        let d = disk(&b);
        assert_eq!(d.backups.len(), install::KEEP_BACKUPS);
        assert_eq!(d.backups[0].0.file_name().unwrap(), "d_to_e");
        assert_eq!(d.stale.len(), 2);
        assert_eq!(d.cache, 6);
        assert_eq!(d.zips.len(), 1);
        clean(&b, &d).unwrap();
        assert!(!root.join("cache-v06").exists() && !root.join(".vi-tools/LarpMoreBetter-0.7.0.zip").exists());
        assert!(root.join("cache-v070-a/shaders.data").is_file() && root.join(".vi-tools/backup/d_to_e").is_dir());
        assert_eq!(disk(&b).backups.len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lists_only_what_no_other_build_uses() {
        let d = tmp("leftovers");
        for f in ["Larp/bin/larp.exe", "Larp 2/bin/larp.exe", "Larp.new/x", "Old installs/Larp v1/x", "Old installs/Larp 2 v1/x"] {
            put(&d, f, "");
        }
        let (a, b) = (Build::fixed(Kind::LarpCity, d.join("Larp")), Build::fixed(Kind::LarpCity, d.join("Larp 2")));
        let l = leftovers(&a, &[a.clone(), b.clone()]).unwrap();
        assert_eq!(l.files, [d.join("Larp"), d.join("Old installs").join("Larp v1"), d.join("Larp.new")]);
        assert!(l.keys.is_empty());
        // A build inside the folder, or the game: nothing is touched.
        let inner = Build::fixed(Kind::Vodka, d.join("Larp").join("Vodka"));
        assert!(leftovers(&a, &[a.clone(), inner]).is_err());
        put(&d, "Larp/game/game_scarlett_master.exe", "");
        assert!(uninstall(&a, &l).is_err_and(|e| e.to_string().contains("the game itself")));
        assert!(d.join("Larp/bin/larp.exe").is_file() && d.join("Larp.new/x").is_file());

        assert!(user_data(Kind::Kelvaroq, &[Kind::Kelvaroq]).is_empty());
        assert_eq!(user_data(Kind::Kelvaroq, &[Kind::Vodka]).len(), 2);
        assert_eq!(user_data(Kind::Vodka, &[Kind::LarpCity]), [("LOCALAPPDATA", "app.skuza.vodka"), ("APPDATA", "app.skuza.vodka")]);
        assert!(user_data(Kind::Vodka, &[Kind::VodkaContinued]).is_empty() && user_data(Kind::VodkaContinued, &[Kind::Vodka]).is_empty());
        assert_eq!(user_data(Kind::LarpCity, &[Kind::Kelvaroq]), [("LOCALAPPDATA", "larp")]);
        assert!(user_data(Kind::LarpCity, &[Kind::Custom]).is_empty());
        assert_eq!(user_data(Kind::Darner, &[]), [("LOCALAPPDATA", "darner")]);
        assert_eq!(user_data(Kind::Suspect, &[Kind::LarpCity]).len(), 3);
        put(&d, "versions/v2.4.0/victory-suspect.exe", "");
        put(&d, "versions/v2.3.0.unpacking/x", "");
        assert_eq!(suspect_engines(&d), [d.join("versions").join("v2.4.0").join("victory-suspect.exe").to_string_lossy()]);
        assert_eq!(user_data(Kind::LarpCity, &[Kind::Coroq, Kind::Darner]), [("LOCALAPPDATA", "larp")]);
        assert!(within(Path::new("E:/b/LARP/x"), Path::new("E:\\B\\Larp")) && !within(Path::new("E:\\b\\Larp2"), Path::new("E:\\b\\Larp")));
        let _ = fs::remove_dir_all(&d);
    }

    /// Live: puts a small folder and a shortcut into the Recycle Bin.
    #[test]
    #[ignore]
    fn live_uninstall() {
        let d = tmp("uninstall");
        put(&d, "Mine/.vi-tools/source.json", r#"{"name":"vi-tools-live-test","repo":"https://github.com/a/b"}"#);
        put(&d, "Mine/start.exe", "");
        put(&d, "Old installs/Mine v1/x", "");
        put(&d, "Other/keep", "");
        let b = Build::open(&d.join("Mine")).unwrap();
        shortcut(&b).unwrap();
        let link = install::known_folder(true).unwrap().join("GTA VI (vi-tools-live-test).lnk");
        assert!(link.is_file());
        let l = leftovers(&b, &[b.clone()]).unwrap();
        assert_eq!(l.files, [d.join("Mine"), d.join("Old installs").join("Mine v1"), link.clone()]);
        println!("{}", uninstall(&b, &l).unwrap());
        assert!(!link.exists() && !d.join("Mine").exists() && !d.join("Old installs").exists() && d.join("Other/keep").is_file());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn finds_builds_beside_vodkas_setup_install() {
        let d = tmp("stray");
        put(&d, "Tequila/tequila.exe", "");
        put(&d, "Tequila/.vi-tools/installed.txt", "v0.6.0");
        put(&d, "Other/tequila.exe", "");
        put(&d, "Else/.vi-tools/installed.txt", "v1");
        assert_eq!(stray(&d), vec![d.join("Tequila")]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn sees_running_programs() {
        let me = std::env::current_exe().unwrap();
        assert!(running_programs().iter().any(|p| p.to_string_lossy().eq_ignore_ascii_case(&me.to_string_lossy())));
    }

    /// Live: v0.7.0-hotfix1 from git.gtahub.st, which splits it into three parts (about 150 MB).
    #[test]
    #[ignore]
    fn live_split_download() {
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let src = Source::of(&[("git.gtahub.st", "larp-more-better/larp-more-better")]);
        let (_, list) = fetch_releases(src.clone(), &w).unwrap();
        let rel = list.iter().find(|r| r.tag_name == "v0.7.0-hotfix1").unwrap();
        assert!(Kind::LarpMoreBetter.asset(rel).unwrap().name.ends_with(".zip.001"));
        let d = tmp("split");
        let dest = d.join("LarpMoreBetter-0.7.0-hotfix1.zip");
        download_parts(src, rel, "LarpMoreBetter-0.7.0-hotfix1.zip", &dest, &w).unwrap();
        assert_eq!(install::sha256_file(&dest).unwrap(), "9f7e4acd98824b3509f5a2f9ef48fe5703b1fe744cef5d02dfc8dd1ee4d85133");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&d);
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
        // The link of a known project gives that build; another project's folder with the same program stays custom.
        let t = d.join("Builds").join("t");
        put(&t, "tequila.exe", "");
        put(&t, ".vi-tools/source.json", r#"{"name":"t","repo":"https://github.com/RecompDev/tequila"}"#);
        assert_eq!(Build::open(&t).unwrap().kind, Kind::Tequila);
        put(&t, ".vi-tools/source.json", r#"{"name":"t","repo":"https://github.com/someone/tequila"}"#);
        assert_eq!(Build::open(&t).unwrap().kind, Kind::Custom);
        assert!((Kind::Custom.protected())("settings.ini") && !(Kind::Custom.protected())("bin/x.dll"));
        let _ = fs::remove_dir_all(&d);
    }

    /// Live: the newest release into the build in the folder VI_TOOLS_DIR, as its Update button does.
    #[test]
    #[ignore]
    fn live_update() {
        let b = Build::open(Path::new(&std::env::var("VI_TOOLS_DIR").unwrap())).unwrap();
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        ask_again();
        let (_, list) = fetch_releases(b.source(), &w).unwrap();
        let rel = list.iter().find(|r| !r.prerelease && b.asset(r).is_some()).unwrap();
        assert!(!same_version(&b.installed().unwrap(), &rel.tag_name), "{} is there already", rel.tag_name);
        println!("{} from {:?}", install(&b, rel, &w).unwrap(), b.last_install().map(|r| r.from));
        assert!(same_version(&b.installed().unwrap(), &rel.tag_name));
    }

    /// Live: Suspect from 2.4.0 to 3.0.0 and back, in a LOCALAPPDATA of its own (named suspect-live, or it stops).
    #[test]
    #[ignore]
    fn live_suspect() {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        assert!(local.ends_with("suspect-live"), "not in the player's own folder");
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let b = Build::fixed(Kind::Suspect, local.join("Builds").join("Suspect"));
        let (_, list) = fetch_releases(b.source(), &w).unwrap();
        let get = |tag: &str| println!("{}", install(&b, list.iter().find(|r| r.tag_name == tag).unwrap(), &w).unwrap());
        get("v2.4.0");
        put(&local, "VIctorySuspect/data/save", "mine");
        assert_eq!(b.nv().exe(), "victory-suspect.exe");
        get("v3.0.0");
        println!("{:?} {:?} {:?}", b.installed(), suspect_home(), suspect_engines(&suspect_home().unwrap()));
        assert_eq!(b.nv().exe(), "suspect-classic.exe");
        // What the launcher does at its first start.
        fs::rename(local.join("VIctorySuspect"), local.join("Suspect")).unwrap();
        put(&local, "Suspect/launcher/home.lock", "");
        assert_eq!(suspect_home(), Some(local.join("Suspect")));
        println!("{}", roll_back(&b, &w).unwrap());
        assert_eq!(fs::read_to_string(suspect_home().unwrap().join("data/save")).unwrap(), "mine");
        assert_eq!(suspect_home(), Some(local.join("VIctorySuspect")));
        println!("{:?}", b.installed());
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
        for k in [Kind::VodkaContinued, Kind::Tequila, Kind::Kelvaroq, Kind::LarpMoreBetter, Kind::Coroq, Kind::Darner, Kind::Suspect] {
            let (host, v) = fetch_releases(k.source(), &w).unwrap();
            let a = k.asset(&v[0]).expect("Windows zip");
            println!("{} from {host}: {} {} {:?}", k.name(), v[0].tag_name, a.name, a.digest);
            assert!(k.source().owns(&a.browser_download_url));
        }
    }
}
