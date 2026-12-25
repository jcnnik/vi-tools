//! Save games. Every build keeps them in <data>\7952987A\saves (Xbox-style containers: Player,
//! SARC0000 and on), next to its own settings.ini and menu_style.ini. VI Tools copies one build's
//! saves folder over the others' and leaves the rest of 7952987A alone. What it replaces goes to
//! vi-tools-saves-<ms> beside the saves folder; the last KEEP of those stay, and Restore puts one back.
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
    /// <data>\7952987A\saves
    pub dir: PathBuf,
    /// The time of the newest saved game (without one, of the newest file), None without saves.
    pub newest: Option<SystemTime>,
    pub files: usize,
    /// Player, SARC0000 and so on.
    pub containers: usize,
    /// The backups VI Tools made, newest first.
    pub backups: Vec<PathBuf>,
}

/// The build's data folder: a data folder inside it if there is one (portable), else where the game
/// puts it by default. Kelvaroq, Coroq and Darner always use %LOCALAPPDATA%\<name>\data.
pub fn data_dir(b: &Build) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    match b.kind {
        Kind::Darner => local.map(|l| darner_home(&l.join("darner"), std::env::var_os("DARNER_HOME")).join("data")),
        Kind::Kelvaroq | Kind::Coroq => local.map(|l| l.join(b.kind.name()).join("data")),
        Kind::Vodka | Kind::Tequila => {
            let appdata = std::env::var_os("APPDATA").map(PathBuf::from)?;
            Some(launcher_data(&b.dir, &appdata.join(if b.kind == Kind::Vodka { "app.skuza.vodka" } else { "app.tequila.launcher" }), &local?.join("larp").join("data")))
        }
        _ if b.dir.join("data").is_dir() => Some(b.dir.join("data")),
        Kind::Custom => None,
        // larp and its forks.
        _ => local.map(|l| l.join("larp").join("data")),
    }
}

/// Where the launcher of Vodka or Tequila has the game keep its data: the folder in its launcher-config.json,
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

pub fn read(builds: &[Build]) -> Vec<Saves> {
    builds
        .iter()
        .filter_map(|b| {
            let dir = data_dir(b)?.join("7952987A").join("saves");
            // A game writes its Player container at every start: only the saved games (SARC...) tell where the player got further.
            let (mut newest, mut other, mut files, mut containers) = (None, None, 0, 0);
            let mut stack = vec![dir.clone()];
            while let Some(d) = stack.pop() {
                for e in fs::read_dir(&d).into_iter().flatten().flatten() {
                    let Ok(m) = e.metadata() else { continue };
                    if m.is_dir() {
                        containers += e.file_name().to_string_lossy().contains('~') as usize;
                        stack.push(e.path());
                    } else {
                        files += 1;
                        let game = e.path().strip_prefix(&dir).is_ok_and(|p| p.iter().any(|c| c.to_string_lossy().starts_with("SARC")));
                        let time = if game { &mut newest } else { &mut other };
                        *time = (*time).max(m.modified().ok());
                    }
                }
            }
            Some(Saves { build: b.clone(), backups: backups(&dir), dir, newest: newest.or(other), files, containers })
        })
        .collect()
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
        if let Err(e) = copy_dir(&from.dir, &t.dir) {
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
        done.push(t.build.name());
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

        for _ in 0..7 {
            sync(&s[0], &s, &w).unwrap();
        }
        assert_eq!(read(&builds)[1].backups.len(), KEEP);
        assert!(read(&builds)[0].backups.is_empty());
        let _ = fs::remove_dir_all(&d);
    }
}
