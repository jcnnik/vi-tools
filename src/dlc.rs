//! Add-ons (DLC) you bought: larp's offline XStore stub reports every add-on as not owned. Koscheiles'
//! larp-mod-loader fixes that without touching larp.exe: bin\xinput1_4.dll loads every DLL in mods\,
//! and mods\xstore-durables.dll answers the Store IDs listed in durables.txt as owned. Both come from
//! its GitHub release, the zip pinned by its SHA-256 and each DLL by its own. launch.ps1 clears every
//! LARP_* variable, so the IDs go into durables.txt, never LARP_DURABLES.
//!
//! larp-more-better 0.9 dropped its own setting for add-ons. It loads mods\*.dll by itself, so it needs no loader,
//! but its store is in larp_runtime.dll, where the released plugin does not look: VI Tools carries its own build
//! of the plugin for it (plugin/xstore_durables.c).
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::fgfix;
use crate::framegen::game_running;
use crate::install::{fetch, sha256, sha256_file};
use crate::task::{Worker, R};

pub const VERSION: &str = "1.1.0";
const URL: &str = "https://github.com/Koscheiles/larp-mod-loader/releases/download/v1.1.0/larp-mod-loader-v1.1.0-win64.zip";
const ZIP_SHA256: &str = "01bac905d43710e3951d3a4b8fbbad2d88a1ecd536f4fc630d7273841c884d0e";
const ZIP_SIZE: u64 = 536_304;
const LOADER: (&str, &str) = ("xinput1_4.dll", "29c5e6a7a7b4b45f413c0ee8297f0f5921d3e19f71e4557fb72ee51a789c1c87");
const PLUGIN: (&str, &str) = ("mods/xstore-durables.dll", "05490909d93a3f2d356a6c961cd1da3e27dab0e2d6a00e66552bd99bd2895afd");
/// The loader and the plugin of 1.0.1, which VI Tools installed before 0.15.4: Set up replaces them.
const OLD: [&str; 2] = ["300ea82b71a152b5db88cfa7bec1b9f8a8fbe024bb42f17f71c7d88219d7f081", "c79a1b354edc67d1b5cbfda818088ea1b52729c2c16fce1093133d3f3164e8ae"];
const PLUGIN_NAME: &str = "xstore-durables.dll";
/// The plugin for larp-more-better, compiled by build.rs.
const LMB_PLUGIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/xstore-durables.dll"));
/// The game's add-on Store IDs and, in NAMES, what each one is.
pub const IDS: [&str; 2] = ["9PN4LLBR8RCH", "9PLVSSH8849X"];
pub const NAMES: [&str; 2] = ["Ultimate Edition Upgrade", "Vintage Vice City Pack"];

#[derive(Clone, Debug, Default)]
pub struct DlcStatus {
    pub loader: bool,
    pub plugin: bool,
    /// Files of an older larp-mod-loader are there.
    pub old: bool,
    /// Every ID of IDS is in a file the plugin reads.
    pub ids: bool,
    /// The plugin's log of the last game start: add-on queries it answered as owned.
    pub valid: Option<usize>,
}

impl DlcStatus {
    pub fn done(&self) -> bool {
        self.loader && self.plugin && self.ids
    }

    pub fn any(&self) -> bool {
        self.loader || self.plugin || self.old
    }
}

fn loader_path(root: &Path) -> PathBuf {
    root.join("bin").join(LOADER.0)
}

/// The mods folder with the plugin: bin\mods if it is already there (a second copy would hook twice), else Larp\mods.
fn mods_dir(root: &Path) -> PathBuf {
    let b = root.join("bin").join("mods");
    if b.join(PLUGIN_NAME).is_file() { b } else { root.join("mods") }
}

fn is(p: &Path, hash: &str) -> bool {
    sha256_file(p).is_ok_and(|h| h == hash)
}

/// The Store IDs of a durables.txt, uppercase, as the plugin reads them.
fn ids_of(text: &str) -> Vec<String> {
    text.lines()
        .flat_map(|l| l.split(['#', ';']).next().unwrap_or("").split([',', ' ', '\t']))
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_uppercase)
        .collect()
}

pub fn status(root: &Path) -> DlcStatus {
    let d = mods_dir(root);
    let (loader, plugin) = (loader_path(root), d.join(PLUGIN_NAME));
    DlcStatus { loader: is(&loader, LOADER.1), plugin: is(&plugin, PLUGIN.1), old: is(&loader, OLD[0]) || is(&plugin, OLD[1]), ids: has_ids(&d), valid: valid(&d) }
}

/// Whether bin\xinput1_4.dll is larp-mod-loader's, of any version VI Tools installed.
pub fn has_loader(root: &Path) -> bool {
    let p = loader_path(root);
    is(&p, LOADER.1) || is(&p, OLD[0])
}

/// Every ID of IDS is in the files the plugin reads: next to itself and one folder up.
fn has_ids(d: &Path) -> bool {
    let name = if mods_conf(d).is_some() { "mods.conf" } else { "durables.txt" };
    let have: Vec<String> = [d.join(name), d.parent().unwrap_or(d).join(name)].iter().filter_map(|p| fgfix::read_text(p)).flat_map(|t| ids_of(&t)).collect();
    have.iter().any(|i| i == "*") || IDS.iter().all(|i| have.iter().any(|h| h == i))
}

fn valid(d: &Path) -> Option<usize> {
    fs::read(d.join("xstore-durables.log")).ok().map(|b| String::from_utf8_lossy(&b).lines().filter(|l| l.contains("-> VALID")).count())
}

/// The mods.conf that makes the plugin in `d` ignore durables.txt, if there is one.
fn mods_conf(d: &Path) -> Option<PathBuf> {
    [d.join("mods.conf"), d.parent().unwrap_or(d).join("mods.conf")].into_iter().find(|p| p.is_file())
}

/// An error when the player's mods.conf lacks the IDs: VI Tools does not write into it.
fn check_conf(d: &Path) -> R<()> {
    match mods_conf(d).filter(|_| !has_ids(d)) {
        Some(p) => Err(format!("{} replaces durables.txt: add {} to its [durables] section yourself", p.display(), IDS.join(" and ")).into()),
        None => Ok(()),
    }
}

/// The add-ons of larp-more-better, which is its own loader: `loader` says the same as `plugin`.
pub fn lmb_status(root: &Path) -> DlcStatus {
    let d = root.join("mods");
    let plugin = !LMB_PLUGIN.is_empty() && fs::read(d.join(PLUGIN_NAME)).is_ok_and(|b| b == LMB_PLUGIN);
    DlcStatus { loader: plugin, plugin, old: false, ids: has_ids(&d), valid: valid(&d) }
}

/// durables.txt with every ID of IDS, the player's own lines kept; None when nothing is missing.
fn with_ids(old: &str) -> Option<String> {
    let have = ids_of(old);
    let add: Vec<String> = IDS.iter().zip(NAMES).filter(|(i, _)| !have.iter().any(|h| h == *i)).map(|(i, n)| format!("{i}  # {n}")).collect();
    if add.is_empty() {
        return None;
    }
    let mut s = if old.is_empty() { "# Add-on Store IDs larp reports as owned (xstore-durables.dll). Set by VI Tools.\r\n".to_string() } else { old.to_string() };
    if !s.ends_with('\n') {
        s.push_str("\r\n");
    }
    for i in add {
        s.push_str(&i);
        s.push_str("\r\n");
    }
    Some(s)
}

pub fn setup(root: &Path, w: &Worker) -> R<String> {
    if game_running(root) {
        return Err("larp.exe is running: close the game first".into());
    }
    let d = mods_dir(root);
    let st = status(root);
    if !has_loader(root) && loader_path(root).is_file() {
        return Err("bin\\xinput1_4.dll belongs to another mod (Kerosene's loader?): nothing changed".into());
    }
    check_conf(&d)?;
    if st.loader && st.plugin {
        w.log(format!("[1/2] larp-mod-loader {VERSION} is already there."));
    } else {
        let tmp = std::env::temp_dir().join("vi-tools-dlc");
        fs::create_dir_all(&tmp)?;
        let p = tmp.join(format!("larp-mod-loader-{VERSION}.zip"));
        w.log(format!("[1/2] Downloading larp-mod-loader {VERSION} from GitHub (about 520 KB) ..."));
        fetch(URL, &p, Some(ZIP_SHA256), ZIP_SIZE, &format!("larp-mod-loader {VERSION}"), w)?;
        let mut zip = zip::ZipArchive::new(File::open(&p)?)?;
        // Every file is read and checked before the first one is written. The zip names folders with '\'.
        let mut got = Vec::new();
        for (name, hash) in [LOADER, PLUGIN] {
            let entry = zip.file_names().find(|n| n.replace('\\', "/") == name).map(str::to_string).ok_or(format!("{name} is not in the archive"))?;
            let mut v = Vec::new();
            zip.by_name(&entry)?.read_to_end(&mut v)?;
            if sha256(&v) != hash {
                return Err(format!("{name} has the wrong checksum: nothing copied").into());
            }
            got.push(v);
        }
        drop(zip);
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&d)?;
        for (dst, v) in [loader_path(root), d.join(PLUGIN_NAME)].iter().zip(got) {
            fgfix::make_writable(dst);
            fs::write(dst, v)?;
            w.log(format!("      {}", dst.display()));
        }
    }
    write_ids(&d, w)?;
    Ok("Add-ons set up. Start the game: the map shows the Ultimate Edition stores.".into())
}

fn write_ids(d: &Path, w: &Worker) -> R<()> {
    if mods_conf(d).is_some() {
        w.log("[2/2] mods.conf already lists the add-ons.");
        return Ok(());
    }
    let txt = d.join("durables.txt");
    match fgfix::read_text(&txt).or_else(|| (!txt.exists()).then(String::new)) {
        None => return Err(format!("{} could not be read (not UTF-8?): add {} yourself, one per line", txt.display(), IDS.join(" and ")).into()),
        Some(old) => match with_ids(&old) {
            Some(new) => {
                fgfix::make_writable(&txt);
                fs::write(&txt, new)?;
                w.log(format!("[2/2] durables.txt: {}", IDS.join(", ")));
            }
            None => w.log("[2/2] durables.txt already lists the add-ons."),
        },
    }
    Ok(())
}

/// Windows refuses to replace or delete the plugin while the game has it loaded.
fn in_use(e: std::io::Error) -> Box<dyn std::error::Error + Send + Sync> {
    if matches!(e.raw_os_error(), Some(5 | 32)) { "the game is running with the plugin: close it first".into() } else { e.into() }
}

pub fn lmb_setup(root: &Path, w: &Worker) -> R<String> {
    if LMB_PLUGIN.is_empty() {
        return Err("only on Windows".into());
    }
    let d = root.join("mods");
    check_conf(&d)?;
    let dll = d.join(PLUGIN_NAME);
    fs::create_dir_all(&d)?;
    fgfix::make_writable(&dll);
    fs::write(&dll, LMB_PLUGIN).map_err(in_use)?;
    w.log(format!("[1/2] {}", dll.display()));
    write_ids(&d, w)?;
    Ok("Add-ons set up, from the next game start.".into())
}

/// Takes the plugin away; durables.txt stays (it does nothing without it).
pub fn lmb_remove(root: &Path) -> R<String> {
    let p = root.join("mods").join(PLUGIN_NAME);
    if !p.is_file() {
        return Ok("Nothing to remove.".into());
    }
    fgfix::make_writable(&p);
    fs::remove_file(&p).map_err(in_use)?;
    Ok(format!("Removed {}.", p.display()))
}

/// Takes the loader and the plugin away; durables.txt stays (it does nothing without them). A file
/// that is not the one from the release is left alone.
pub fn remove(root: &Path) -> R<String> {
    if game_running(root) {
        return Err("larp.exe is running: close the game first".into());
    }
    let mut gone = Vec::new();
    for (p, hash, old) in [(loader_path(root), LOADER.1, OLD[0]), (mods_dir(root).join(PLUGIN_NAME), PLUGIN.1, OLD[1])] {
        if is(&p, hash) || is(&p, old) {
            fgfix::make_writable(&p);
            fs::remove_file(&p)?;
            gone.push(p.display().to_string());
        }
    }
    Ok(if gone.is_empty() { "Nothing to remove.".into() } else { format!("Removed {}.", gone.join(" and ")) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_missing_ids_and_keeps_own_lines() {
        assert_eq!(ids_of("\u{20}9pn4llbr8rch, X ; c\r\n# 9PLVSSH8849X\r\n"), ["9PN4LLBR8RCH", "X"]);
        let new = with_ids("# mine\r\nABC").unwrap();
        assert!(new.starts_with("# mine\r\nABC\r\n") && new.ends_with("9PN4LLBR8RCH  # Ultimate Edition Upgrade\r\n9PLVSSH8849X  # Vintage Vice City Pack\r\n"), "{new}");
        assert_eq!(with_ids(&new), None);
        assert_eq!(ids_of(&with_ids("").unwrap()), IDS);
    }

    /// Live: 1.0.1 from GitHub, updated by Set up, then removed.
    #[test]
    #[ignore]
    fn live_update_from_1_0_1() {
        let d = std::env::temp_dir().join(format!("vi-tools-dlc-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("bin")).unwrap();
        fs::create_dir_all(d.join("mods")).unwrap();
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let p = d.join("old.zip");
        let url = "https://github.com/Koscheiles/larp-mod-loader/releases/download/v1.0.1/larp-mod-loader-v1.0.1-win64.zip";
        fetch(url, &p, Some("aec663d45a53ce583d583dddc4a6919a9f6589f414f20b42a3f75f531f2a96bd"), 113_338, "1.0.1", &w).unwrap();
        let mut zip = zip::ZipArchive::new(File::open(&p).unwrap()).unwrap();
        for (name, dst) in [(LOADER.0, loader_path(&d)), (PLUGIN.0, d.join(PLUGIN.0))] {
            let entry = zip.file_names().find(|n| n.replace('\\', "/") == name).unwrap().to_string();
            std::io::copy(&mut zip.by_name(&entry).unwrap(), &mut File::create(dst).unwrap()).unwrap();
        }
        let s = status(&d);
        assert!(s.old && s.any() && !s.done() && has_loader(&d));
        setup(&d, &w).unwrap();
        let s = status(&d);
        assert!(s.done() && !s.old && has_loader(&d));
        remove(&d).unwrap();
        assert!(!status(&d).any() && !has_loader(&d));
        fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn larp_more_better_gets_plugin_and_ids() {
        let d = std::env::temp_dir().join(format!("vi-tools-dlc-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        assert!(!lmb_status(&d).any());
        lmb_setup(&d, &w).unwrap();
        assert!(lmb_status(&d).done());
        // Another build of the plugin is replaced.
        fs::write(d.join("mods").join(PLUGIN_NAME), "old").unwrap();
        assert!(!lmb_status(&d).plugin);
        lmb_setup(&d, &w).unwrap();
        assert!(lmb_status(&d).done());
        // With a mods.conf the plugin does not read durables.txt.
        fs::write(d.join("mods.conf"), "[durables]\n").unwrap();
        assert!(!lmb_status(&d).ids && lmb_setup(&d, &w).is_err());
        fs::write(d.join("mods.conf"), "[durables]\n9PN4LLBR8RCH, 9PLVSSH8849X\n").unwrap();
        assert!(lmb_status(&d).done());
        lmb_remove(&d).unwrap();
        assert!(!lmb_status(&d).any());
        fs::remove_dir_all(&d).unwrap();
    }
}
