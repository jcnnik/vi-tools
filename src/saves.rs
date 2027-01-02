//! Save games. Every build keeps them in <data>\7952987A\saves (Xbox-style containers: Player,
//! SARC0000 and on), next to its own settings.ini and menu_style.ini. VI Tools copies one build's
//! saves folder over the others' and leaves the rest of 7952987A alone. What it replaces goes to
//! vi-tools-saves-<ms> beside the saves folder; the last KEEP of those stay, and Restore puts one back.
//! CNF packs the same saved games in another way, in %LOCALAPPDATA%\cnf\GameSave: to and from it they are repacked
//! (layout after git.gtahub.st/estherxd/cnf-save-converter).
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::builds::{Build, Kind};
use crate::task::{Worker, R};

/// Not "saves-backup-": larp and Vodka name their own backups so.
const BACKUP: &str = "vi-tools-saves-";
const KEEP: usize = 5;

#[derive(Clone, Debug)]
pub struct Saves {
    pub build: Build,
    /// <data>\7952987A\saves, CNF's GameSave.
    pub dir: PathBuf,
    /// The time of the newest saved game (without one, of the newest file), None without saves.
    pub newest: Option<SystemTime>,
    pub files: usize,
    /// How far the story is in the newest saved game, and the name the game gave it (its last mission).
    pub story: u8,
    pub mission: String,
    /// Player, SARC0000 and so on.
    pub containers: usize,
    /// The backups VI Tools made, newest first.
    pub backups: Vec<PathBuf>,
    /// The time of the newest saved game, None when there is only what a game writes at its start.
    pub played: Option<SystemTime>,
    /// The time of the newest game the player saved, not the game itself.
    by_hand: Option<SystemTime>,
    /// How often the game has saved, over all saved games.
    count: u64,
    /// The times of all saved games.
    times: Vec<SystemTime>,
    synced: Option<Mark>,
    /// How often the game has saved since the last copy.
    pub since: u64,
    /// Only tried out since the last copy.
    pub test: bool,
    /// The time of the last progress, which a short test is not.
    pub real: Option<SystemTime>,
}

/// The build's data folder: a data folder inside it if there is one (portable), else where the game
/// puts it by default. Kelvaroq, Coroq and Darner always use %LOCALAPPDATA%\<name>\data.
pub fn data_dir(b: &Build) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    match b.kind {
        Kind::Darner => local.map(|l| darner_home(&l.join("darner"), std::env::var_os("DARNER_HOME")).join("data")),
        Kind::Suspect => crate::builds::suspect_home().map(|h| crate::builds::suspect_data(&h)),
        Kind::Cnf => local.map(|l| l.join("cnf")),
        Kind::Kelvaroq | Kind::Coroq => local.map(|l| l.join(b.kind.name()).join("data")),
        Kind::Vodka | Kind::VodkaContinued | Kind::Tequila => {
            let appdata = std::env::var_os("APPDATA").map(PathBuf::from)?;
            Some(launcher_data(&b.dir, &appdata.join(if b.kind == Kind::Tequila { "app.tequila.launcher" } else { "app.skuza.vodka" }), &local?.join("larp").join("data")))
        }
        _ if b.dir.join("data").is_dir() => Some(b.dir.join("data")),
        Kind::Custom => None,
        // larp and its forks.
        _ => local.map(|l| l.join("larp").join("data")),
    }
}

/// Where the launcher of Vodka, Vodka Continued or Tequila has the game keep its data: the folder in its launcher-config.json,
/// which lies beside a portable launcher, else in its `profile` folder (VODKA-Setup.exe's install). Without a
/// config the data folder beside the program, the profile's, or `larp`, where vodka.exe started alone puts it.
fn launcher_data(dir: &Path, profile: &Path, larp: &Path) -> PathBuf {
    const CONFIG: &str = "launcher-config.json";
    let portable = ["tequila-portable.txt", "vodka-portable.txt", CONFIG].iter().any(|f| dir.join(f).is_file());
    let base = if portable { dir } else { profile };
    let set = fs::read(base.join(CONFIG)).ok().and_then(|j| Some(PathBuf::from(serde_json::from_slice::<serde_json::Value>(&j).ok()?["paths"]["dataDir"].as_str()?)));
    if let Some(d) = set.filter(|d| d.is_absolute()) {
        return d;
    }
    let own = base.join("data");
    [dir.join("data"), own.clone(), larp.to_path_buf()].into_iter().find(|d| d.is_dir()).unwrap_or(own)
}

/// Darner's folder: the one set in Windows, else the one picked in its F1 menu (folders.txt in the default folder), else the default.
fn darner_home(default: &Path, set: Option<std::ffi::OsString>) -> PathBuf {
    let picked = || fs::read_to_string(default.join("folders.txt")).ok()?.lines().rev().find_map(|l| Some(PathBuf::from(l.trim().strip_prefix("DARNER_HOME=")?.trim())));
    set.map(PathBuf::from).or_else(picked).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| default.to_path_buf())
}

/// What VI Tools noted beside a saves folder when it last copied saves into or out of it: the time of the
/// newest saved game then, how often the game had saved, and the story step. All 0 after a Restore: from
/// then on the build counts as one with progress of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    at: SystemTime,
    count: u64,
    story: u8,
}

const SYNCED: &str = "vi-tools-synced.txt";
/// The game saves by itself about once a minute. Up to this many of those, with no save by hand and no new
/// mission, are a build tried out for a few minutes and not progress.
const SHORT: u64 = 10;

impl Mark {
    fn of(s: &Saves) -> Option<Self> {
        Some(Self { at: s.played?, count: s.count, story: s.story })
    }

    fn parse(t: &str) -> Option<Self> {
        let mut n = t.split_whitespace();
        Some(Self { at: UNIX_EPOCH + Duration::from_nanos(n.next()?.parse().ok()?), count: n.next()?.parse().ok()?, story: n.next()?.parse().ok()? })
    }

    fn write(m: Option<Self>, saves: &Path) -> std::io::Result<()> {
        let m = m.unwrap_or(Self { at: UNIX_EPOCH, count: 0, story: 0 });
        let ns = m.at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        fs::write(saves.with_file_name(SYNCED), format!("{ns} {} {}\r\n", m.count, m.story))
    }
}

fn saves_dir(b: &Build) -> Option<PathBuf> {
    let data = data_dir(b)?;
    Some(if b.kind == Kind::Cnf { data.join("GameSave") } else { data.join("7952987A").join("saves") })
}

pub fn read(builds: &[Build]) -> Vec<Saves> {
    let mut v: Vec<Saves> = builds.iter().filter_map(|b| Some(scan(b, saves_dir(b)?))).collect();
    // Without a note (VI Tools before 0.15.4 made none): the newest saves of one build that another one has too.
    let shared = v.iter().filter(|a| a.played.is_some_and(|t| v.iter().any(|b| b.dir != a.dir && b.times.contains(&t)))).max_by_key(|a| a.played).and_then(Mark::of);
    for s in &mut v {
        settle(s, shared);
    }
    v
}

/// Tells progress from a short test, by what happened since the saves were last copied.
fn settle(s: &mut Saves, shared: Option<Mark>) {
    let mark = fs::read_to_string(s.dir.with_file_name(SYNCED)).map_or(shared, |t| Mark::parse(&t));
    // Older or fewer saves than noted: a new game, or saves put there by hand.
    s.synced = mark.filter(|m| s.played >= Some(m.at) && s.count >= m.count);
    let (at, count) = s.synced.map_or((UNIX_EPOCH, 0), |m| (m.at, m.count));
    s.since = s.count - count;
    let mission = s.synced.is_some_and(|m| m.count > 0 && s.story > m.story);
    s.test = s.played > Some(at) && (1..=SHORT).contains(&s.since) && s.by_hand <= Some(at) && !mission;
    s.real = if s.test { Some(at).filter(|t| *t > UNIX_EPOCH) } else { s.played };
}

fn scan(b: &Build, dir: PathBuf) -> Saves {
    // A game writes its Player container at every start: only the saved games (SARC...) tell where the player got further.
    let (mut played, mut other, mut files, mut containers) = (None, None, 0, 0);
    let (mut newest, mut by_hand, mut times) = (None, None, Vec::new());
    let (mut story, mut mission) = (0, String::new());
    // The game numbers the versions of each saved game: SARC0015~...\v2449.
    let mut versions: HashMap<PathBuf, u64> = HashMap::new();
    let mut stack = vec![dir.clone()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            let game = path.strip_prefix(&dir).is_ok_and(|p| p.iter().any(|c| is_story(&c.to_string_lossy())));
            if m.is_dir() {
                // CNF's are 16 digits long, below "scid-...".
                containers += (name.contains('~') || d.file_name().is_some_and(|p| p.to_string_lossy().starts_with("scid-"))) as usize;
                if let Some(n) = name.strip_prefix('v').and_then(|n| n.parse::<u64>().ok()).filter(|_| game) {
                    let v = versions.entry(d.clone()).or_default();
                    *v = n.max(*v);
                }
                stack.push(path);
                continue;
            }
            files += 1;
            let at = m.modified().ok();
            let time = if game { &mut played } else { &mut other };
            *time = (*time).max(at);
            times.extend(at.filter(|_| game));
            if game && name == header(&d) {
                let Some(l) = fs::read(&path).ok().and_then(|l| label(&l)) else { continue };
                if !l.auto {
                    by_hand = by_hand.max(at);
                }
                if at > newest {
                    (newest, story, mission) = (at, l.story, l.mission);
                }
            }
        }
    }
    let count = versions.values().sum();
    Saves { build: b.clone(), backups: backups(&dir), dir, newest: played.or(other), files, story, mission, containers, played, by_hand, count, times, synced: None, since: 0, test: false, real: None }
}

struct Label {
    story: u8,
    /// Saved by the game itself.
    auto: bool,
    mission: String,
}

/// The story step and the name in the label of a saved game (file "1" of its container).
// shortcut: the step's place is not documented; it rose with every mission in the saves of one playthrough (2 to 139). Only for warnings.
fn label(label: &[u8]) -> Option<Label> {
    if label.get(..4)? != [6, 0, 0, 0] {
        return None;
    }
    let text: Vec<u16> = label.get(0x24..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    let name = String::from_utf16_lossy(&text);
    // "(Autosave) Party Hard", in the game's language.
    let auto = name.strip_prefix('(').and_then(|n| n.split_once(") ")).map(|(_, n)| n.to_string());
    Some(Label { story: label[0x1b], auto: auto.is_some(), mission: auto.unwrap_or(name) })
}

/// Those of `to` that are further in the story than `from`: copying over them loses missions.
pub fn further<'a>(from: &Saves, to: &'a [Saves]) -> Vec<&'a Saves> {
    to.iter().filter(|t| t.story > from.story && from.story > 0).collect()
}

/// Those of `to` with progress that `from` does not have: copying over them loses it. A build only
/// tried out since the last copy has none.
pub fn own<'a>(from: &Saves, to: &'a [Saves]) -> Vec<&'a Saves> {
    // Still at a copy that `from` had too, or had a later one of.
    let had = |t: &Saves| t.synced.zip(from.synced).is_some_and(|(t2, f)| t.real == Some(t2.at) && f.at >= t2.at);
    to.iter().filter(|t| t.real.is_some() && t.real != from.real && !had(t)).collect()
}

/// The place in `v` of the saves to carry over: the latest progress, and of those alike the ones without a test on top.
pub fn latest(v: &[Saves]) -> Option<usize> {
    (0..v.len()).filter(|&i| v[i].newest.is_some()).max_by_key(|&i| (v[i].real, !v[i].test, v[i].newest))
}

/// The backups beside a saves folder, newest first.
pub fn backups(saves: &Path) -> Vec<PathBuf> {
    let Some(parent) = saves.parent() else { return Vec::new() };
    let mut v: Vec<(u64, PathBuf)> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().strip_prefix(BACKUP)?.parse().ok()?, e.path())))
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|(_, p)| p).collect()
}

/// When VI Tools made a backup, from its name.
pub fn backup_time(p: &Path) -> Option<SystemTime> {
    let ms: u64 = p.file_name()?.to_string_lossy().strip_prefix(BACKUP)?.parse().ok()?;
    Some(UNIX_EPOCH + Duration::from_millis(ms))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf()) == fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf())
}

fn closed(s: &Saves) -> R<()> {
    match s.build.running() {
        Some(p) => Err(format!("close {} first ({p} is running)", s.build.name()).into()),
        None => Ok(()),
    }
}

/// Copies `from`'s saves over each of `to`. Builds whose game runs are skipped.
pub fn sync(from: &Saves, to: &[Saves], w: &Worker) -> R<String> {
    if from.files == 0 {
        return Err(format!("{} has no saves", from.build.name()).into());
    }
    closed(from)?;
    let (mut done, mut skipped) = (Vec::new(), Vec::new());
    for t in to.iter().filter(|t| !same_dir(&t.dir, &from.dir)) {
        if let Err(e) = closed(t) {
            w.log(format!("{}: skipped, {e}", t.build.name()));
            skipped.push(t.build.name());
            continue;
        }
        let backup = stash(&t.dir)?;
        let copied = if (from.build.kind == Kind::Cnf) == (t.build.kind == Kind::Cnf) { copy_dir(&from.dir, &t.dir) } else { repack(from, t, backup.as_deref(), w) };
        if let Err(e) = copied {
            let _ = fs::remove_dir_all(&t.dir);
            if let Some(b) = &backup {
                let _ = fs::rename(b, &t.dir);
            }
            return Err(format!("{}: {e}; its saves are as before", t.build.name()).into());
        }
        if let Some(b) = backup {
            w.log(format!("{}: the saves it had are in {}", t.build.name(), b.display()));
        }
        prune(&t.dir);
        // Read again: the source may have been played since the window last looked.
        Mark::write(Mark::of(&scan(&t.build, t.dir.clone())), &t.dir)?;
        done.push(t.build.name());
    }
    if !done.is_empty() {
        Mark::write(Mark::of(&scan(&from.build, from.dir.clone())), &from.dir)?;
    }
    let s = format!("{}'s saves copied to {}", from.build.name(), if done.is_empty() { "no build".into() } else { done.join(", ") });
    if !skipped.is_empty() {
        // An error, so that nobody takes these builds for up to date.
        return Err(format!("{s}, but not to {}: still running. Close it, its launcher too, and copy again", skipped.join(", ")).into());
    }
    Ok(s)
}

/// Puts a backup back. The saves it replaces become a backup too, so this can be undone.
pub fn restore(s: &Saves, backup: &Path) -> R<String> {
    closed(s)?;
    let now = stash(&s.dir)?;
    if let Err(e) = fs::rename(backup, &s.dir) {
        if let Some(n) = now {
            let _ = fs::rename(n, &s.dir);
        }
        return Err(e.into());
    }
    Mark::write(None, &s.dir)?;
    prune(&s.dir);
    Ok(format!("{}'s saves restored from {}", s.build.name(), backup.display()))
}

/// Renames the saves folder to a new backup, if it is there.
fn stash(saves: &Path) -> R<Option<PathBuf>> {
    if !saves.exists() {
        return Ok(None);
    }
    let mut ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let mut b = saves.with_file_name(format!("{BACKUP}{ms}"));
    while b.exists() {
        ms += 1;
        b = saves.with_file_name(format!("{BACKUP}{ms}"));
    }
    fs::rename(saves, &b)?;
    Ok(Some(b))
}

fn prune(saves: &Path) {
    for old in backups(saves).into_iter().skip(KEEP) {
        let _ = fs::remove_dir_all(old);
    }
}

const HEADER: &str = "Save Game Header";
const DATA: &str = "Save Game Data";

/// The name CNF gives a container's folder, and the others put behind its name: FNV-1a, 64 bits.
fn hash(name: &str) -> String {
    format!("{:016x}", name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3)))
}

/// Whether a container's folder holds a saved game: "SARC0015~f3ad35e1a05a7da0", in CNF only the hash.
fn is_story(folder: &str) -> bool {
    folder.starts_with("SARC") || (folder.len() == 16 && (0..100).any(|n| hash(&format!("SARC{n:04}")) == folder))
}

/// What a version of a container holds: its name, the one shown, and the names of its files 0, 1 and on.
struct Manifest {
    name: String,
    shown: String,
    blobs: Vec<String>,
}

impl Manifest {
    fn read(version: &Path) -> Option<Self> {
        fn number(m: &mut &[u8]) -> Option<usize> {
            let (n, rest) = m.split_first_chunk::<4>()?;
            *m = rest;
            Some(u32::from_le_bytes(*n) as usize)
        }
        fn text(m: &mut &[u8]) -> Option<String> {
            let n = number(m)?;
            let (t, rest) = m.split_at_checked(n)?;
            *m = rest;
            String::from_utf8(t.to_vec()).ok()
        }
        let file = fs::read(version.join("manifest")).ok()?;
        let m = &mut file.as_slice();
        let (name, shown) = (text(m)?, text(m)?);
        // CNF has the number of files before their names, the others in the file "blobs", which older versions of them did not write.
        let counted = |m: &mut &[u8]| {
            let blobs = (0..number(m)?).map(|_| text(m)).collect::<Option<Vec<_>>>()?;
            m.is_empty().then_some(blobs)
        };
        let named = |m: &mut &[u8]| {
            let mut blobs = Vec::new();
            while !m.is_empty() {
                blobs.push(text(m)?);
            }
            Some(blobs)
        };
        let blobs = counted(&mut { *m }).or_else(|| named(m))?;
        let count = fs::read(version.join("blobs")).ok().map(|b| number(&mut b.as_slice()));
        count.is_none_or(|n| n == Some(blobs.len())).then_some(Self { name, shown, blobs })
    }

    fn write(&self, version: &Path, cnf: bool) -> std::io::Result<()> {
        let count = (self.blobs.len() as u32).to_le_bytes();
        let text = |t: &String| [&(t.len() as u32).to_le_bytes(), t.as_bytes()].concat();
        let mut m = [text(&self.name), text(&self.shown)].concat();
        if cnf {
            m.extend(count);
        } else {
            fs::write(version.join("blobs"), count)?;
        }
        m.extend(self.blobs.iter().flat_map(text));
        fs::write(version.join("manifest"), m)
    }
}

/// The file of a version with the label of its saved game.
fn header(version: &Path) -> String {
    Manifest::read(version).and_then(|m| m.blobs.iter().position(|b| b == HEADER)).unwrap_or(1).to_string()
}

/// The folder with the containers below a saves folder, <user>\<service>: the one used last, if there are more.
fn home(saves: &Path) -> Option<PathBuf> {
    let dirs = |d: &Path| fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect::<Vec<_>>();
    let used = |d: &PathBuf| dirs(d).iter().chain([d]).filter_map(|p| p.metadata().ok()?.modified().ok()).max();
    let all: Vec<PathBuf> = dirs(saves).iter().flat_map(|u| dirs(u)).collect();
    all.into_iter().max_by_key(used)?.strip_prefix(saves).ok().map(Path::to_path_buf)
}

/// Puts the saves of `from` in the place of `to`'s, one of which is CNF, in the layout `to` reads. The player's profile goes
/// along: without one the game takes its player for a new one and begins with its first start. `had` is where the saves of
/// `to` are now: those of other users come back from there.
fn repack(from: &Saves, to: &Saves, had: Option<&Path>, w: &Worker) -> R<()> {
    let cnf = to.build.kind == Kind::Cnf;
    let place = match had.and_then(home) {
        Some(p) => to.dir.join(p),
        // The user's number in it is CNF's to make.
        None if cnf => return Err("start CNF once first, so that it makes its saves folder".into()),
        None => to.dir.join("0009000000000001").join("00000000-0000-0000-0000-00007952987a"),
    };
    if let Some(h) = had {
        copy_dir(h, &to.dir)?;
    }
    if place.exists() {
        fs::remove_dir_all(&place)?;
    }
    let source = from.dir.join(home(&from.dir).ok_or("its saves folder is empty")?);
    let mut games = 0;
    for c in fs::read_dir(&source)?.flatten() {
        let mut versions = 0;
        for v in fs::read_dir(c.path())?.flatten() {
            // Not a "v12.tmp" of a game that was cut off.
            if v.file_name().to_string_lossy().strip_prefix('v').is_none_or(|n| n.parse::<u64>().is_err()) {
                continue;
            }
            let Some(mut m) = Manifest::read(&v.path()).filter(|m| !m.name.is_empty() && m.name.bytes().all(|b| b.is_ascii_alphanumeric())) else {
                w.warn(format!("{}: left out, its manifest cannot be read", v.path().display()));
                continue;
            };
            let mut order: Vec<usize> = (0..m.blobs.len()).collect();
            // CNF has the header first, the others go by name.
            order.sort_by_key(|&i| (cnf && m.blobs[i] != HEADER, cnf && m.blobs[i] != DATA, &m.blobs[i]));
            let folder = if cnf { hash(&m.name) } else { format!("{}~{}", m.name, hash(&m.name)) };
            let dir = place.join(folder).join(v.file_name());
            fs::create_dir_all(&dir)?;
            for (n, i) in order.iter().enumerate() {
                fs::copy(v.path().join(i.to_string()), dir.join(n.to_string()))?;
            }
            m.blobs = order.iter().map(|&i| m.blobs[i].clone()).collect();
            m.write(&dir, cnf)?;
            // The times tell how new a saved game is.
            let at = v.path().join("manifest").metadata()?.modified()?;
            for f in ["manifest", "blobs"].map(|f| dir.join(f)).iter().filter(|f| f.is_file()) {
                fs::File::options().write(true).open(f)?.set_modified(at)?;
            }
            versions += 1;
        }
        if versions == 0 {
            return Err(format!("{} has no version that can be read", c.path().display()).into());
        }
        games += is_story(&c.file_name().to_string_lossy()) as usize;
    }
    if games == 0 {
        return Err(format!("{} has no saved game", from.build.name()).into());
    }
    Ok(())
}

/// fs::copy keeps each file's time, so a copy shows the same "last saved" as its source.
fn copy_dir(src: &Path, dst: &Path) -> R<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)?.flatten() {
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &to)?;
        } else {
            fs::copy(e.path(), to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_moved_darner_folder() {
        let d = std::env::temp_dir().join(format!("vi-tools-darner-home-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        assert_eq!(darner_home(&d, None), d);
        fs::write(d.join("folders.txt"), "# The folders\r\nDARNER_HOME=\r\nDARNER_CACHE_DIR=X:\\c\r\n").unwrap();
        assert_eq!(darner_home(&d, None), d);
        fs::write(d.join("folders.txt"), "DARNER_HOME=D:\\My Darner\r\n").unwrap();
        assert_eq!(darner_home(&d, None), PathBuf::from("D:\\My Darner"));
        assert_eq!(darner_home(&d, Some("E:\\d".into())), PathBuf::from("E:\\d"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn finds_the_data_of_vodkas_launcher() {
        let d = std::env::temp_dir().join(format!("vi-tools-launcher-data-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (dir, profile, larp) = (d.join("VODKA"), d.join("app.skuza.vodka"), d.join("larp").join("data"));
        fs::create_dir_all(&dir).unwrap();
        let at = || launcher_data(&dir, &profile, &larp);
        assert_eq!(at(), profile.join("data"));
        fs::create_dir_all(&larp).unwrap();
        assert_eq!(at(), larp);
        fs::create_dir_all(profile.join("data")).unwrap();
        assert_eq!(at(), profile.join("data"));
        // The setup install's launcher was given another folder.
        let config = |p: &Path, data: &Path| fs::write(p.join("launcher-config.json"), serde_json::json!({ "paths": { "dataDir": data } }).to_string()).unwrap();
        config(&profile, &d.join("My saves"));
        assert_eq!(at(), d.join("My saves"));
        config(&profile, Path::new("data"));
        assert_eq!(at(), profile.join("data"));
        // Portable: only the config beside the launcher counts.
        fs::write(dir.join("vodka-portable.txt"), "").unwrap();
        config(&profile, &d.join("My saves"));
        fs::remove_dir_all(&larp).unwrap();
        assert_eq!(at(), dir.join("data"));
        config(&dir, &d.join("Mine"));
        assert_eq!(at(), d.join("Mine"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn copies_backs_up_and_restores() {
        let d = std::env::temp_dir().join(format!("vi-tools-saves-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let player = "0009000000000001/00000000-0000-0000-0000-00007952987a/Player~333dc56ddffd8ea0/v141/data";
        let root = |b: &str| d.join(b).join("data").join("7952987A");
        for (b, t) in [("A", "new"), ("B", "old")] {
            let p = root(b).join("saves").join(player);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, t).unwrap();
            fs::write(root(b).join("settings.ini"), b).unwrap();
        }
        let builds = [Build::fixed(Kind::LarpCity, d.join("A")), Build::fixed(Kind::LarpMoreBetter, d.join("B"))];
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let s = read(&builds);
        assert_eq!((s[0].files, s[0].containers), (1, 1));
        sync(&s[0], &s, &w).unwrap();
        let read_b = |p: &str| fs::read_to_string(root("B").join(p)).unwrap();
        assert_eq!(read_b(&format!("saves/{player}")), "new");
        assert_eq!(read_b("settings.ini"), "B");
        let s = read(&builds);
        assert_eq!(s[1].newest, s[0].newest);
        assert_eq!(fs::read_to_string(s[1].backups[0].join(player)).unwrap(), "old");

        restore(&s[1], &s[1].backups[0]).unwrap();
        let s = read(&builds);
        assert_eq!(read_b(&format!("saves/{player}")), "old");
        assert_eq!(fs::read_to_string(s[1].backups[0].join(player)).unwrap(), "new");

        // B was only started since: A, with the later saved game, stays the newest.
        let sarc = player.replace("Player", "SARC0000");
        let at = |t| UNIX_EPOCH + Duration::from_secs(t);
        for (b, t) in [("A", 2000), ("B", 1000)] {
            let p = root(b).join("saves").join(&sarc);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "game").unwrap();
            fs::File::options().write(true).open(&p).unwrap().set_modified(at(t)).unwrap();
        }
        fs::write(root("B").join("saves").join(player), "started").unwrap();
        let s = read(&builds);
        assert_eq!((s[0].newest, s[1].newest), (Some(at(2000)), Some(at(1000))));

        // B was saved last, but A is a mission further.
        let text = |step: u8, name: &str| {
            let mut v = vec![0; 296];
            (v[0], v[0x1b]) = (6, step);
            name.encode_utf16().enumerate().for_each(|(i, c)| v[0x24 + 2 * i..][..2].copy_from_slice(&c.to_le_bytes()));
            v
        };
        for (b, t, l) in [("A", 3000, text(139, "Photo/Shoot")), ("B", 4000, text(137, "(Autosave) Party Hard"))] {
            let p = root(b).join("saves").join(&sarc).with_file_name("1");
            fs::write(&p, l).unwrap();
            fs::File::options().write(true).open(&p).unwrap().set_modified(at(t)).unwrap();
        }
        let s = read(&builds);
        assert!(s[1].newest > s[0].newest);
        assert_eq!([(s[0].story, s[0].mission.as_str()), (s[1].story, s[1].mission.as_str())], [(139, "Photo/Shoot"), (137, "Party Hard")]);
        assert_eq!(further(&s[1], &s).iter().map(|x| x.build.kind).collect::<Vec<_>>(), [Kind::LarpCity]);
        assert!(further(&s[0], &s).is_empty() && label(b"short").is_none());

        for _ in 0..7 {
            sync(&s[0], &s, &w).unwrap();
        }
        assert_eq!(read(&builds)[1].backups.len(), KEEP);
        assert!(read(&builds)[0].backups.is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    /// To CNF and back: the same saved games with the same times, and the profile.
    #[test]
    fn repacks_for_cnf() {
        assert_eq!(hash("SARC0015"), "f3ad35e1a05a7da0");
        let d = std::env::temp_dir().join(format!("vi-tools-repack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let put = |p: PathBuf, b: &[u8]| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        let (larp, cnf) = (d.join("larp"), d.join("GameSave"));
        let user = larp.join("0009000000000001/00000000-0000-0000-0000-00007952987a");
        let scid = cnf.join("0009000000000002/scid-00000000-0000-0000-0000-00007952987a");
        let mut label = vec![0; 296];
        (label[0], label[0x1b], label[0x24]) = (6, 139, b'X');
        let v = user.join("SARC0015~f3ad35e1a05a7da0/v2701");
        put(v.join("0"), b"ASAV");
        put(v.join("1"), &label);
        Manifest { name: "SARC0015".into(), shown: "SARC0015".into(), blobs: vec![DATA.into(), HEADER.into()] }.write(&v, false).unwrap();
        for f in ["0", "1", "manifest", "blobs"] {
            fs::File::options().write(true).open(v.join(f)).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(5000)).unwrap();
        }
        // An older version, without the file "blobs".
        let older = user.join("SARC0000~f3a9b4e1a0576c96/v2");
        copy_dir(&v, &older).unwrap();
        fs::remove_file(older.join("blobs")).unwrap();
        fs::write(older.join("manifest"), String::from_utf8(fs::read(v.join("manifest")).unwrap()).unwrap().replace("SARC0015", "SARC0000")).unwrap();
        fs::File::options().write(true).open(older.join("manifest")).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(4000)).unwrap();
        let profile = |v: &Path, whose: &[u8], cnf| {
            put(v.join("0"), whose);
            put(v.join("1"), whose);
            Manifest { name: "Player".into(), shown: "Player".into(), blobs: vec![DATA.into(), HEADER.into()] }.write(v, cnf).unwrap();
        };
        profile(&user.join("Player~333dc56ddffd8ea0/v203"), b"larp", false);
        put(user.join("SARC0014~f3ad36e1a05a7f53/v3.tmp/0"), b"cut off");
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let at = |k, dir: &Path| scan(&Build::fixed(k, d.join("none")), dir.to_path_buf());

        // CNF was never started: nothing is made up, and nothing is left behind.
        assert!(sync(&at(Kind::LarpCity, &larp), &[at(Kind::Cnf, &cnf)], &w).is_err() && !cnf.exists());
        profile(&scid.join("333dc56ddffd8ea0/v1"), b"cnf", true);
        put(cnf.join("0009000000000003/scid-0/333dc56ddffd8ea0/v1/0"), b"another user");
        fs::File::options().write(true).open(cnf.join("0009000000000003/scid-0/333dc56ddffd8ea0/v1/0")).unwrap().set_modified(UNIX_EPOCH).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        fs::create_dir_all(scid.join("used-last")).unwrap();
        put(scid.join("f3a9b4e1a0576c96/v1/0"), b"old game");
        // A container without one whole version stops the copy, and CNF has its saves as before.
        assert!(sync(&at(Kind::LarpCity, &larp), &[at(Kind::Cnf, &cnf)], &w).is_err() && scid.join("f3a9b4e1a0576c96").is_dir());
        fs::remove_dir_all(user.join("SARC0014~f3ad36e1a05a7f53")).unwrap();
        sync(&at(Kind::LarpCity, &larp), &[at(Kind::Cnf, &cnf)], &w).unwrap();
        let c = scid.join("f3ad35e1a05a7da0/v2701");
        assert_eq!((fs::read(c.join("0")).unwrap(), fs::read(c.join("1")).unwrap()), (label, b"ASAV".to_vec()));
        assert_eq!(fs::read(c.join("manifest")).unwrap(), b"\x08\0\0\0SARC0015\x08\0\0\0SARC0015\x02\0\0\0\x10\0\0\0Save Game Header\x0e\0\0\0Save Game Data");
        assert!(!c.join("blobs").exists() && !scid.join("f3a9b4e1a0576c96/v1").exists() && scid.join("f3a9b4e1a0576c96/v2/manifest").is_file());
        assert!(!scid.join("333dc56ddffd8ea0/v1").exists() && fs::read(scid.join("333dc56ddffd8ea0/v203/0")).unwrap() == b"larp");
        assert_eq!(fs::read(cnf.join("0009000000000003/scid-0/333dc56ddffd8ea0/v1/0")).unwrap(), b"another user");
        let (a, b) = (at(Kind::LarpCity, &larp), at(Kind::Cnf, &cnf));
        assert_eq!((a.played, a.count, a.story, &a.mission, a.containers), (b.played, b.count, b.story, &b.mission, b.containers - 1), "one is the other user's");
        assert_eq!((b.story, b.played), (139, Some(UNIX_EPOCH + Duration::from_secs(5000))));

        let before = ["0", "1", "manifest", "blobs"].map(|f| fs::read(v.join(f)).unwrap());
        sync(&b, &[a], &w).unwrap();
        assert_eq!(["0", "1", "manifest", "blobs"].map(|f| fs::read(v.join(f)).unwrap()), before);
        assert_eq!(fs::read(user.join("Player~333dc56ddffd8ea0/v203/0")).unwrap(), b"larp");
        let _ = fs::remove_dir_all(&d);
    }

    /// Reads the saves of the builds in the folder VI_TOOLS_BASE, and changes nothing.
    #[test]
    #[ignore]
    fn live_read() {
        let s = read(&crate::builds::scan(&[std::env::var("VI_TOOLS_BASE").unwrap().into()]));
        for x in &s {
            println!("{}: {} test={} since={} own={:?}", x.build.name(), x.mission, x.test, x.since, own(x, &s).iter().map(|o| o.build.name()).collect::<Vec<_>>());
        }
        println!("latest: {:?}", latest(&s).map(|i| s[i].build.name()));
    }

    /// Copies the latest progress of the builds in the folder VI_TOOLS_BASE to CNF, as the Saves page does, and to no other build.
    #[test]
    #[ignore]
    fn live_to_cnf() {
        let s = read(&crate::builds::scan(&[std::env::var("VI_TOOLS_BASE").unwrap().into()]));
        let from = &s[latest(&s).unwrap()];
        let cnf: Vec<Saves> = s.iter().filter(|x| x.build.kind == Kind::Cnf).cloned().collect();
        assert!(own(from, &cnf).is_empty() && from.build.kind != Kind::Cnf, "CNF has progress of its own");
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        println!("{}", sync(from, &cnf, &w).unwrap());
    }

    /// Four builds and what a player does with them. Each step says who holds the latest progress
    /// and whose progress a copy would lose.
    #[test]
    fn tells_tests_from_progress() {
        let d = std::env::temp_dir().join(format!("vi-tools-progress-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let root = |b: usize| d.join(b.to_string()).join("data").join("7952987A");
        let at = |t| UNIX_EPOCH + Duration::from_secs(t);
        // Game `b` saves as version `v` of a slot at time `t`; slot 15 is the game's own.
        let save = |b: usize, slot: u8, v: u64, t: u64, step: u8| {
            let p = root(b).join("saves").join(format!("SARC00{slot}~f3")).join(format!("v{v}")).join("1");
            let mut l = vec![0; 296];
            (l[0], l[0x1b]) = (6, step);
            (if slot == 15 { "(Autosave) X" } else { "X" }).encode_utf16().enumerate().for_each(|(i, c)| l[0x24 + 2 * i..][..2].copy_from_slice(&c.to_le_bytes()));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, l).unwrap();
            fs::File::options().write(true).open(&p).unwrap().set_modified(at(t)).unwrap();
        };
        let kinds = [Kind::LarpCity, Kind::LarpMoreBetter, Kind::LarpCity, Kind::LarpMoreBetter];
        for b in 0..4 {
            fs::create_dir_all(root(b)).unwrap();
        }
        let builds: Vec<Build> = kinds.into_iter().enumerate().map(|(i, k)| Build::fixed(k, d.join(i.to_string()))).collect();
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let all = || read(&builds);
        let tests = || all().iter().map(|s| s.test).collect::<Vec<_>>();
        let lost = |from: usize| {
            let s = all();
            own(&s[from], &s).iter().map(|t| s.iter().position(|x| x.dir == t.dir).unwrap()).collect::<Vec<_>>()
        };

        // Copied by an older VI Tools, so without a note. Then two builds tried out for a few minutes.
        for b in 0..3 {
            save(b, 13, 1023, 1000, 139);
            save(b, 15, 2449, 990, 139);
        }
        save(0, 15, 2452, 5000, 139);
        save(1, 15, 2450, 5200, 139);
        assert_eq!((tests(), latest(&all())), (vec![true, true, false, false], Some(2)));
        assert!(lost(0).is_empty() && lost(2).is_empty());
        // A new game started only to try a build is no progress either, and nobody's saves are in it.
        save(3, 15, 3, 6000, 2);
        assert_eq!((tests()[3], latest(&all()), lost(2), lost(3)), (true, Some(2), vec![], vec![0, 1, 2]));

        // One copy for all, then real play in 2 and a short test, later, in 0: 2 has the progress.
        sync(&all()[2], &all(), &w).unwrap();
        assert_eq!((tests(), lost(0)), (vec![false; 4], vec![]));
        save(2, 15, 2480, 7000, 139);
        save(0, 15, 2453, 8000, 139);
        assert_eq!((tests(), latest(&all()), lost(2), lost(0)), (vec![true, false, false, false], Some(2), vec![], vec![2]));
        // Real play in 1 too: each has progress the other lacks.
        save(1, 15, 2490, 9000, 139);
        assert_eq!((latest(&all()), lost(1), lost(2)), (Some(1), vec![2], vec![1]));

        // Short, but saved by hand or with a new mission: progress.
        sync(&all()[1], &all(), &w).unwrap();
        assert!(lost(1).is_empty());
        save(0, 13, 1024, 10_000, 139);
        save(3, 15, 2491, 10_100, 140);
        assert_eq!((tests(), lost(1)), (vec![false; 4], vec![0, 3]));

        // A copy taken back: both sides are progress again, even with the older one restored.
        sync(&all()[3], &all(), &w).unwrap();
        let s = all();
        restore(&s[0], &s[0].backups[0]).unwrap();
        assert_eq!((lost(3), lost(0), latest(&all())), (vec![0], vec![1, 2, 3], Some(3)));

        // Only started, never saved: not the latest, however new.
        fs::remove_dir_all(root(1).join("saves")).unwrap();
        let p = root(1).join("saves").join("Player~33").join("v9").join("1");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "started now").unwrap();
        assert_eq!((latest(&all()), all()[1].real), (Some(3), None));
        let _ = fs::remove_dir_all(&d);
    }
}
