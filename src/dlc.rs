//! Add-ons (DLC) you bought: larp's offline XStore stub reports every add-on as not owned. Koscheiles'
//! larp-mod-loader fixes that without touching larp.exe: bin\xinput1_4.dll loads every DLL in mods\,
//! and mods\xstore-durables.dll answers the Store IDs listed in durables.txt as owned. Both come from
//! its GitHub release, the zip pinned by its SHA-256 and each DLL by its own. launch.ps1 clears every
//! LARP_* variable, so the IDs go into durables.txt, never LARP_DURABLES.
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::fgfix;
use crate::framegen::game_running;
use crate::install::{fetch, sha256, sha256_file};
use crate::task::{Worker, R};

pub const VERSION: &str = "1.0.1";
const URL: &str = "https://github.com/Koscheiles/larp-mod-loader/releases/download/v1.0.1/larp-mod-loader-v1.0.1-win64.zip";
const ZIP_SHA256: &str = "aec663d45a53ce583d583dddc4a6919a9f6589f414f20b42a3f75f531f2a96bd";
const ZIP_SIZE: u64 = 113_338;
const LOADER: (&str, &str) = ("xinput1_4.dll", "300ea82b71a152b5db88cfa7bec1b9f8a8fbe024bb42f17f71c7d88219d7f081");
const PLUGIN: (&str, &str) = ("mods/xstore-durables.dll", "c79a1b354edc67d1b5cbfda818088ea1b52729c2c16fce1093133d3f3164e8ae");
const PLUGIN_NAME: &str = "xstore-durables.dll";
/// The game's add-on Store IDs and, in NAMES, what each one is.
pub const IDS: [&str; 2] = ["9PN4LLBR8RCH", "9PLVSSH8849X"];
pub const NAMES: [&str; 2] = ["Ultimate Edition Upgrade", "Vintage Vice City Pack"];

#[derive(Clone, Debug, Default)]
pub struct DlcStatus {
    pub loader: bool,
    pub plugin: bool,
    /// Every ID of IDS is in a durables.txt the plugin reads.
    pub ids: bool,
    /// The plugin's log of the last game start: add-on queries it answered as owned.
    pub valid: Option<usize>,
}

impl DlcStatus {
    pub fn done(&self) -> bool {
        self.loader && self.plugin && self.ids
    }

    pub fn any(&self) -> bool {
        self.loader || self.plugin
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
    let plugin = d.join(PLUGIN_NAME);
    // The plugin reads durables.txt next to itself and one folder up.
    let have: Vec<String> = [d.join("durables.txt"), d.parent().unwrap_or(&d).join("durables.txt")]
        .iter()
        .filter_map(|p| fgfix::read_text(p))
        .flat_map(|t| ids_of(&t))
        .collect();
    let ids = have.iter().any(|i| i == "*") || IDS.iter().all(|i| have.iter().any(|h| h == i));
    let valid = fs::read(d.join("xstore-durables.log")).ok().map(|b| String::from_utf8_lossy(&b).lines().filter(|l| l.contains("-> VALID")).count());
    DlcStatus { loader: is(&loader_path(root), LOADER.1), plugin: is(&plugin, PLUGIN.1), ids, valid }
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
    if !st.loader && loader_path(root).is_file() {
        return Err("bin\\xinput1_4.dll belongs to another mod (Kerosene's loader?): nothing changed".into());
    }
    if st.loader && st.plugin {
        w.log(format!("[1/2] larp-mod-loader {VERSION} is already there."));
    } else {
        let tmp = std::env::temp_dir().join("vi-tools-dlc");
        fs::create_dir_all(&tmp)?;
        let p = tmp.join(format!("larp-mod-loader-{VERSION}.zip"));
        w.log(format!("[1/2] Downloading larp-mod-loader {VERSION} from GitHub (about 110 KB) ..."));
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
    Ok("Add-ons set up. Start the game: the map shows the Ultimate Edition stores.".into())
}

/// Takes the loader and the plugin away; durables.txt stays (it does nothing without them). A file
/// that is not the one from the release is left alone.
pub fn remove(root: &Path) -> R<String> {
    if game_running(root) {
        return Err("larp.exe is running: close the game first".into());
    }
    let mut gone = Vec::new();
    for (p, hash) in [(loader_path(root), LOADER.1), (mods_dir(root).join(PLUGIN_NAME), PLUGIN.1)] {
        if is(&p, hash) {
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
}
