//! The first steps of a new player: where the game files are, and a build from nothing into
//! Builds\<name>, with the game folder already filled in. VI Tools never downloads the game.
use std::fs;
use std::path::{Path, PathBuf};

use crate::builds::{self, Build, Kind};
use crate::install::{self, Release, GAME_EXE};
use crate::mods;
use crate::source;
use crate::task::{Worker, R};

/// The builds Setup offers, in this order until their releases are known. Vodka comes last: it only installs from a zip the player has.
pub const OFFERED: [Kind; 7] = [Kind::VodkaContinued, Kind::Tequila, Kind::LarpMoreBetter, Kind::Coroq, Kind::Darner, Kind::Suspect, Kind::Vodka];

/// A build and the tag and time of the release Setup would install, if known.
pub type Offer = (Kind, Option<(String, String)>);

/// Asks every project at once for its releases; the build with the newest one comes first.
pub fn offers(w: &Worker) -> Vec<Offer> {
    let ask = |kind: Kind| {
        let (_, list) = builds::fetch_releases(kind.source(), w).map_err(|e| w.warn(format!("Could not load the releases of {}: {e}", kind.name()))).ok()?;
        let r = pick(&Build::fixed(kind, PathBuf::new()), &list)?;
        Some((r.tag_name.clone(), r.published_at.clone()?))
    };
    let mut v: Vec<Offer> = std::thread::scope(|s| {
        let jobs = OFFERED.map(|k| (k, (!k.discontinued()).then(|| s.spawn(move || ask(k)))));
        jobs.into_iter().map(|(k, j)| (k, j.and_then(|j| j.join().ok().flatten()))).collect()
    });
    newest_first(&mut v);
    v
}

/// Unknown ones last, in the order of OFFERED.
fn newest_first(v: &mut [Offer]) {
    v.sort_by(|(_, a), (_, b)| b.as_ref().map(|r| &r.1).cmp(&a.as_ref().map(|r| &r.1)));
}

/// Vodka's last release. Its own release pages are gone.
pub const VODKA_LAST: &str = "0.9.2";
/// The official vodka-win64.zip of 0.9.2, and vodka-win64-0.9.2.zip, the same files packed again (its
/// vodka.exe and vodka-launcher.exe are the official ones).
const VODKA_SHA256: [&str; 2] = ["8661734d7297ecf32f295c882f81f193d0ed5b208aa2a840608133d46a92fb3c", "a2c2f02d3fe6fe544f89b81024810ac6e3047a756909850145d096e817c22150"];

/// The game folder in `d`: `d` itself or a folder right below it.
pub fn game_in(d: &Path) -> Option<PathBuf> {
    let has = |p: &Path| p.join(GAME_EXE).is_file();
    if has(d) {
        return Some(d.to_path_buf());
    }
    fs::read_dir(d).ok()?.flatten().map(|e| e.path()).find(|p| has(p))
}

/// The folder chosen before, else one beside the builds, else one an installed build already uses.
pub fn find_game(bases: &[PathBuf], found: &[Build]) -> Option<PathBuf> {
    let used = |b: &Build| {
        let json = fs::read(b.dir.join("launcher-config.json")).ok().and_then(|t| serde_json::from_slice::<serde_json::Value>(&t).ok());
        json.and_then(|v| v["paths"]["gameDir"].as_str().map(str::to_string)).unwrap_or_else(|| install::game_dir(&b.dir).0)
    };
    remembered()
        .or_else(|| bases.iter().find_map(|d| game_in(d)))
        .or_else(|| found.iter().map(used).map(PathBuf::from).find(|p| p.join(GAME_EXE).is_file()))
}

/// Where a new build goes: beside the others if VI Tools looks there again, else into Builds beside
/// the game files. An installer may have put a build elsewhere (Vodka's: %LOCALAPPDATA%).
pub fn builds_dir(bases: &[PathBuf], found: &[Build], game: Option<&Path>) -> PathBuf {
    let parents: Vec<&Path> = found.iter().filter_map(|b| b.dir.parent()).filter(|p| bases.iter().any(|b| b == p || b.join("Builds") == *p)).collect();
    let named = parents.iter().find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Builds")));
    match named.or(parents.first()) {
        Some(p) => p.to_path_buf(),
        None => game.and_then(Path::parent).or(bases.first().map(PathBuf::as_path)).map_or_else(|| PathBuf::from("Builds"), |b| b.join("Builds")),
    }
}

fn memory() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("vi-tools").join("game-dir.txt"))
}

/// The build started last: VI Tools opens with it.
pub fn last_played() -> Option<PathBuf> {
    fs::read_to_string(memory()?.with_file_name("last-build.txt")).ok().map(|t| PathBuf::from(t.trim()))
}

/// Only a convenience: nothing is said when it cannot be written.
pub fn remember_played(dir: &Path) {
    if let Some(f) = memory().map(|m| m.with_file_name("last-build.txt")) {
        let _ = fs::create_dir_all(f.parent().unwrap());
        let _ = fs::write(f, dir.display().to_string());
    }
}

/// The game folder chosen in an earlier session, while the game is still there.
pub fn remembered() -> Option<PathBuf> {
    let d = PathBuf::from(fs::read_to_string(memory()?).ok()?.trim());
    d.join(GAME_EXE).is_file().then_some(d)
}

pub fn remember(game: &Path) -> R<()> {
    let f = memory().ok_or("LOCALAPPDATA is not set")?;
    fs::create_dir_all(f.parent().unwrap())?;
    Ok(fs::write(f, game.display().to_string())?)
}

/// Tells a fresh build where the game is. False when its launcher has a profile of its own already.
fn set_game(b: &Build, game: &Path) -> R<bool> {
    let (exe, profile) = match b.kind {
        // Its launcher takes game-dir.txt over into lmb.toml at the first start.
        // VI Tools itself reads Darner's, for Play.
        Kind::LarpMoreBetter | Kind::Darner => return install::set_game_dir(&b.dir, &game.display().to_string()).map(|_| true),
        Kind::Tequila => ("tequila.exe", "app.tequila.launcher"),
        Kind::Vodka => ("vodka.exe", "app.skuza.vodka"),
        Kind::VodkaContinued => ("vodka-continued.exe", "app.skuza.vodka"),
        Kind::Suspect => return suspect_game(&builds::suspect_home().ok_or("LOCALAPPDATA is not set")?.join("launcher").join("config.json"), game),
        Kind::Coroq => return Err("Coroq keeps a library of its own".into()),
        _ => return Ok(false),
    };
    // A launcher-config.json beside the launcher makes it portable: it would no longer see an older profile and its saves.
    const FILE: &str = "launcher-config.json";
    let older = std::env::var_os("APPDATA").is_some_and(|a| Path::new(&a).join(profile).join(FILE).is_file());
    if older || b.dir.join(FILE).exists() {
        return Ok(false);
    }
    let bindings = Some(game.join("bindings.ini")).filter(|p| p.is_file()).unwrap_or_default();
    let config = serde_json::json!({ "paths": {
        "gameDir": game, "larpExe": b.dir.join(exe), "dataDir": b.dir.join("data"), "cacheDir": b.dir.join("cache"), "bindings": bindings,
    }});
    fs::write(b.dir.join(FILE), serde_json::to_vec_pretty(&config)?)?;
    Ok(true)
}

/// The game folder in the settings of Suspect's launcher, unless one is chosen there. Its other settings stay.
fn suspect_game(file: &Path, game: &Path) -> R<bool> {
    let mut v: serde_json::Value = match fs::read_to_string(file) {
        Ok(t) => serde_json::from_str(t.trim_start_matches('\u{feff}'))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e.into()),
    };
    let o = v.as_object_mut().ok_or("its config.json cannot be read")?;
    if o.get("game_dir").and_then(|d| d.as_str()).is_some_and(|d| !d.is_empty()) {
        return Ok(false);
    }
    o.insert("game_dir".into(), game.display().to_string().into());
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, serde_json::to_vec_pretty(&v)?)?;
    Ok(true)
}

/// Installs `kind` into `builds_dir`\<name>: its newest release (`build`: made here from its source), or for
/// Vodka the player's `zip`.
#[allow(clippy::too_many_arguments)]
pub fn install(kind: Kind, build: bool, builds_dir: &Path, game: &Path, zip: Option<&Path>, kerosene: Option<&Release>, w: &Worker) -> R<String> {
    let dir = builds_dir.join(kind.name());
    if dir.exists() && fs::read_dir(&dir)?.next().is_some() {
        return Err(format!("{} exists already and is not empty", dir.display()).into());
    }
    let b = Build::fixed(kind, dir);
    let done = match zip {
        Some(z) => from_zip(&b, z, w),
        None => newest(&b, build, w),
    };
    let done = match done {
        Ok(s) => s,
        Err(e) => {
            // The folder was missing or empty before: nothing of the player's is in it.
            let _ = fs::remove_dir_all(&b.dir);
            return Err(e);
        }
    };
    let mut notes = Vec::new();
    match set_game(&b, game) {
        Ok(true) => w.ok(format!("{}: game folder set to {}.", b.name(), game.display())),
        Ok(false) => w.log(format!("{}: its launcher keeps the settings it already has.", b.name())),
        Err(e) => notes.push(format!("choose the game folder in its launcher ({e})")),
    }
    if kind == Kind::Darner {
        if let Err(e) = crate::launcher::add(&b.dir, w) {
            notes.push(format!("its launcher {} is not installed ({e})", crate::launcher::NAME));
        }
    }
    let into = mods::targets(std::slice::from_ref(&b));
    if let Some(rel) = kerosene.filter(|_| !into.is_empty()) {
        if let Err(e) = mods::install(rel, &into, w) {
            notes.push(e.to_string());
        }
    }
    let mut s = match kind {
        Kind::Darner => "Darner is installed. Play starts it; the first start asks some questions in its console window".to_string(),
        // It says so when the engine is missing.
        Kind::Suspect => done,
        _ => format!("{} is installed. Open its launcher for the first start", b.name()),
    };
    for n in notes {
        s.push_str(&format!("; {n}"));
    }
    Ok(s)
}

/// The release Setup installs: the newest normal one, else the newest with a package.
fn pick<'a>(b: &Build, list: &'a [Release]) -> Option<&'a Release> {
    list.iter().find(|r| !r.prerelease && b.asset(r).is_some()).or_else(|| list.iter().find(|r| b.asset(r).is_some()))
}

fn newest(b: &Build, build: bool, w: &Worker) -> R<String> {
    let (_, list) = builds::fetch_releases(b.source(), w)?;
    let rel = pick(b, &list).ok_or(format!("{} has no release with a Windows package", b.name()))?;
    if build { source::install(b, rel, w) } else { builds::install(b, rel, w) }
}

fn from_zip(b: &Build, zip: &Path, w: &Worker) -> R<String> {
    if !VODKA_SHA256.contains(&install::sha256_file(zip)?.as_str()) {
        return Err(format!("{} is not the vodka-win64.zip of {VODKA_LAST} (its SHA-256 differs): not installed", zip.display()).into());
    }
    w.ok(format!("Vodka {VODKA_LAST}: SHA-256 verified."));
    builds::install_zip(b, zip, VODKA_LAST, w)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live: what Setup offers now, in its order.
    #[test]
    #[ignore]
    fn live_offers() {
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let v = offers(&w);
        for (k, r) in &v {
            println!("{} {r:?}", k.name());
        }
        assert!(v.iter().all(|(k, r)| r.is_some() != k.discontinued()));
    }

    #[test]
    fn offers_the_newest_release_first() {
        let r = |t: &str| Some(("v1".to_string(), t.to_string()));
        let mut v = vec![(Kind::VodkaContinued, None), (Kind::Tequila, r("2026-12-26T05:30:32Z")), (Kind::Coroq, r("2026-12-27T00:19:29Z")), (Kind::Vodka, None)];
        newest_first(&mut v);
        assert_eq!(v.iter().map(|o| o.0).collect::<Vec<_>>(), [Kind::Coroq, Kind::Tequila, Kind::VodkaContinued, Kind::Vodka]);
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vi-tools-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("Game")).unwrap();
        fs::write(d.join("Game").join(GAME_EXE), "").unwrap();
        d
    }

    #[test]
    fn finds_the_game_beside_and_below() {
        let d = tmp("find");
        assert_eq!(game_in(&d), Some(d.join("Game")));
        assert_eq!(game_in(&d.join("Game")), Some(d.join("Game")));
        assert_eq!(game_in(&d.join("missing")), None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn sets_the_game_folder_of_suspect_once() {
        let d = tmp("suspect");
        let f = d.join("launcher").join("config.json");
        let read = || serde_json::from_slice::<serde_json::Value>(&fs::read(&f).unwrap()).unwrap();
        assert!(suspect_game(&f, Path::new("E:\\Game")).unwrap());
        assert_eq!(read(), serde_json::json!({ "game_dir": "E:\\Game" }));
        assert!(!suspect_game(&f, Path::new("E:\\Other")).unwrap());
        fs::write(&f, r#"{"game_dir":"","selected":"v2.4.0"}"#).unwrap();
        assert!(suspect_game(&f, Path::new("E:\\Game")).unwrap());
        assert_eq!(read(), serde_json::json!({ "game_dir": "E:\\Game", "selected": "v2.4.0" }));
        fs::write(&f, "{").unwrap();
        assert!(suspect_game(&f, Path::new("E:\\Game")).is_err());
        assert_eq!(fs::read(&f).unwrap(), b"{");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn puts_new_builds_where_they_are_found_again() {
        let p = |s: &str| PathBuf::from(s);
        let build = |d: &str| Build::fixed(Kind::Vodka, p(d));
        let bases = [p("D:/Tools"), p("C:/Users/a/AppData/Local/VODKA")];
        let game = p("D:/Games/GTA");
        // Vodka's setup install: not beside it.
        let setup = [build("C:/Users/a/AppData/Local/VODKA")];
        assert_eq!(builds_dir(&bases, &setup, Some(&game)), p("D:/Games/Builds"));
        assert_eq!(builds_dir(&bases, &setup, None), p("D:/Tools/Builds"));
        assert_eq!(builds_dir(&bases, &[], Some(&game)), p("D:/Games/Builds"));
        // Builds VI Tools found in a folder it searches: beside them.
        assert_eq!(builds_dir(&bases, &[setup[0].clone(), build("D:/Tools/Vodka")], Some(&game)), p("D:/Tools"));
        assert_eq!(builds_dir(&bases, &[build("D:/Tools/Vodka"), build("D:/Tools/Builds/B")], Some(&game)), p("D:/Tools/Builds"));
    }

    #[test]
    fn refuses_a_wrong_zip_and_used_folders() {
        let d = tmp("zip");
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let (zip, builds) = (d.join("vodka.zip"), d.join("Builds"));
        fs::write(&zip, "not vodka").unwrap();
        assert!(install(Kind::Vodka, false, &builds, &d.join("Game"), Some(&zip), None, &w).is_err());
        assert!(!builds.join("Vodka").exists());
        fs::create_dir_all(builds.join("Vodka")).unwrap();
        fs::write(builds.join("Vodka").join("mine.txt"), "mine").unwrap();
        assert!(install(Kind::Vodka, false, &builds, &d.join("Game"), Some(&zip), None, &w).is_err());
        assert!(builds.join("Vodka").join("mine.txt").is_file());
        let _ = fs::remove_dir_all(&d);
    }

    /// Live: every offered build (or the one in SETUP_ONLY) from nothing, Vodka from the zip in VODKA_ZIP. Run it with LOCALAPPDATA and APPDATA set to an empty folder.
    #[test]
    #[ignore]
    fn live_setup() {
        let d = tmp("live");
        let (builds, game) = (d.join("Builds"), d.join("Game"));
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let (_, list) = builds::fetch_releases(mods::source(), &w).unwrap();
        let kerosene = list.iter().find(|r| mods::asset(r).is_some());
        let zip = std::env::var_os("VODKA_ZIP").map(PathBuf::from);
        let only = std::env::var("SETUP_ONLY").ok();
        for k in OFFERED.into_iter().filter(|k| only.as_deref().is_none_or(|o| o == k.name())) {
            let z = zip.as_deref().filter(|_| k == Kind::Vodka);
            if k == Kind::Vodka && z.is_none() {
                continue;
            }
            println!("{}", install(k, false, &builds, &game, z, kerosene, &w).unwrap());
            let b = Build::open(&builds.join(k.name())).unwrap();
            assert!(b.kind == k && b.installed().is_some() && !b.starts().is_empty());
            assert!(mods::targets(std::slice::from_ref(&b)).iter().all(|t| t.mods.join("Kerosene.asi").is_file()));
            assert!(matches!(k, Kind::Coroq | Kind::Suspect) || find_game(&[], &[b]) == Some(game.clone()));
        }
        println!("{}", d.display());
    }
}
