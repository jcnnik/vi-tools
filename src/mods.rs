//! Kerosene (github.com/ACDevkit/Kerosene) in every build at once. For both larps, Vodka,
//! Vodka Continued, Tequila and (from 0.15.7 on) CNF the release's own install.bat puts it in place, as Kerosene's update.bat does (loader, SDL3, second
//! copies, backups). Kerosene's installer does not know Kelvaroq, which loads ViceHook.dll from
//! %LOCALAPPDATA%\Kelvaroq\mods (Kelvaroq's Mods page), and for Darner it wants another zip with the same mods folder
//! (%LOCALAPPDATA%\darner\mods): there the files of the zip's mods folder are
//! copied over, the player's own Kerosene files (settings, outfits, bookmarks) stay, as the zip has none.
//! larp-more-better 0.9 has larp.exe beside bin, where the installer does not look. It loads mods\ViceHook.dll by
//! itself, and for it the installer only fills the mods folder: there VI Tools copies the files too.
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::builds::{self, Build, Kind, Source};
use crate::install::{Asset, Release};
use crate::task::{Worker, R};

pub const NAME: &str = "Kerosene";
pub fn source() -> Source {
    Source::of(&[("github.com", "ACDevkit/Kerosene"), ("git.kerosene.gg", "ACDevKit/Kerosene")])
}

/// The larp zip: for larp, its forks and Vodka; its mods folder is what Kelvaroq needs too.
pub fn asset(r: &Release) -> Option<&Asset> {
    r.assets.iter().find(|a| a.name.ends_with("-larp.zip"))
}

/// Kerosene's place in one build.
#[derive(Clone, Debug)]
pub struct Target {
    pub build: Build,
    pub mods: PathBuf,
    /// The version in Kerosene\version.txt; None when Kerosene is not there.
    pub version: Option<String>,
    /// Why it cannot go into this build now.
    pub blocked: Option<String>,
}

impl Target {
    fn by_installer(&self) -> bool {
        match self.build.kind {
            Kind::Kelvaroq | Kind::Coroq | Kind::Darner => false,
            Kind::LarpMoreBetter => self.build.dir.join("bin").join("larp.exe").is_file(),
            _ => true,
        }
    }
}

pub fn targets(builds: &[Build]) -> Vec<Target> {
    builds
        .iter()
        // Kerosene knows the larps, Vodka, Vodka Continued, Tequila (both from 0.15.0 on) (by hand) Kelvaroq and Darner, not the projects added by link.
        // It does not name Coroq, which loads the same ViceHook.dll once the player turns it on in its Mods tab.
        // Suspect takes mods through its launcher (Mods page), and up to 2.4.0 brought a Kerosene of its own.
        .filter(|b| !matches!(b.kind, Kind::Custom | Kind::Suspect))
        .map(|b| {
            let mods = match b.kind {
                Kind::Kelvaroq | Kind::Coroq | Kind::Darner => std::env::var_os("LOCALAPPDATA").map_or_else(|| b.dir.join("mods"), |l| PathBuf::from(l).join(b.kind.name()).join("mods")),
                _ => b.dir.join("mods"),
            };
            let version = fs::read_to_string(mods.join("Kerosene").join("version.txt")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            // Both are bin\xinput1_4.dll: Kerosene's installer would stop at larp-mod-loader's.
            let blocked = (b.kind == Kind::LarpCity && crate::dlc::has_loader(&b.dir))
                .then(|| "bin\\xinput1_4.dll is larp-mod-loader's (Add-ons on the Game page): remove it there first".to_string());
            Target { build: b.clone(), mods, version, blocked }
        })
        .collect()
}

/// Installs or updates Kerosene `rel` in each target. Every target is tried; the result names those that failed.
pub fn install(rel: &Release, targets: &[Target], w: &Worker) -> R<String> {
    let a = asset(rel).ok_or("this release has no larp zip")?;
    let work = std::env::temp_dir().join("vi-tools-kerosene");
    fs::create_dir_all(&work)?;
    let zip_path = work.join(&a.name);
    builds::download(source(), rel, a, &zip_path, w)?;
    let dir = work.join(&rel.tag_name);
    let _ = fs::remove_dir_all(&dir);
    unpack(&zip_path, &dir)?;
    let version = rel.tag_name.trim_start_matches('v');

    let mut failed = Vec::new();
    for t in targets {
        let name = t.build.name();
        w.log(format!("{NAME} {version} into {name} ({}) ...", t.mods.display()));
        let r = if let Some(why) = &t.blocked {
            Err(why.clone().into())
        } else if t.by_installer() {
            run_installer(&dir, &t.build.dir, w)
        } else {
            copy_mods(&dir.join("mods"), &t.mods, version, w)
        };
        match r {
            Ok(()) => w.ok(format!("{NAME} {version} in {name}.")),
            Err(e) => {
                w.warn(format!("{name}: {e}"));
                failed.push(name);
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
    if failed.is_empty() {
        Ok(format!("{NAME} {version} in {} build(s)", targets.len()))
    } else {
        Err(format!("{NAME} {version} not installed in {} (see the log)", failed.join(", ")).into())
    }
}

fn unpack(zip_path: &Path, dir: &Path) -> R<()> {
    let mut zip = zip::ZipArchive::new(File::open(zip_path)?)?;
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        // enclosed_name rejects ../ and absolute paths in the zip.
        let Some(p) = e.enclosed_name() else { continue };
        let dst = dir.join(p);
        if e.is_dir() {
            fs::create_dir_all(&dst)?;
            continue;
        }
        fs::create_dir_all(dst.parent().unwrap())?;
        let mut v = Vec::new();
        e.read_to_end(&mut v)?;
        fs::write(dst, v)?;
    }
    Ok(())
}

/// install.bat "<build>" /y /nopause from the unpacked release, without a window; its output goes to the log.
#[cfg(windows)]
fn run_installer(dir: &Path, build: &Path, w: &Worker) -> R<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let bat = dir.join("install.bat");
    if !bat.is_file() {
        return Err("install.bat is not in the release".into());
    }
    // cmd /c strips the outer quotes and runs the rest as typed.
    let out = std::process::Command::new("cmd.exe")
        .arg("/d")
        .arg("/c")
        .raw_arg(format!("\"\"{}\" \"{}\" /y /nopause\"", bat.display(), build.display()))
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    for l in &lines {
        w.log(format!("    {l}"));
    }
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("install.bat ended with {}: {}", out.status.code().unwrap_or(-1), lines.last().unwrap_or(&"")).into())
    }
}

#[cfg(not(windows))]
fn run_installer(_: &Path, _: &Path, _: &Worker) -> R<()> {
    Err("Windows only".into())
}

/// Copies the release's mods folder into `mods`; replaced files go to Kerosene-backup\<time> next to
/// it, as Kerosene's installer keeps them. Writes Kerosene\version.txt as the installer does.
fn copy_mods(src: &Path, mods: &Path, version: &str, w: &Worker) -> R<()> {
    if !src.join("Kerosene.asi").is_file() {
        return Err("the release has no mods\\Kerosene.asi".into());
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let backup = mods.parent().unwrap_or(mods).join("Kerosene-backup").join(format!("vi-tools-{stamp}"));
    let (mut copied, mut saved) = (0, 0);
    let mut stack = vec![src.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d)?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let rel = p.strip_prefix(src)?;
            let dst = mods.join(rel);
            let new = fs::read(&p)?;
            match fs::read(&dst) {
                Ok(old) if old == new => continue,
                Ok(_) => {
                    let b = backup.join("mods").join(rel);
                    fs::create_dir_all(b.parent().unwrap())?;
                    fs::copy(&dst, &b)?;
                    saved += 1;
                }
                Err(_) => fs::create_dir_all(dst.parent().unwrap())?,
            }
            crate::fgfix::make_writable(&dst);
            // A DLL in use cannot be written: the game has it loaded.
            fs::write(&dst, &new).map_err(|e| format!("{}: {e} (is the game running?)", dst.display()))?;
            copied += 1;
        }
    }
    fs::write(mods.join("Kerosene").join("version.txt"), format!("{version}\r\n"))?;
    w.log(format!("    {copied} files copied, {saved} replaced ones in {}", backup.display()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_and_keeps_own_files() {
        let d = std::env::temp_dir().join(format!("vi-tools-kerosene-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (src, mods) = (d.join("zip").join("mods"), d.join("Kelvaroq").join("mods"));
        for (root, rel, t) in [(&src, "Kerosene.asi", "new"), (&src, "Kerosene/items.txt", "items 2"), (&mods, "Kerosene.asi", "old"), (&mods, "Kerosene/settings.ini", "mine"), (&mods, "Kerosene/version.txt", "0.13.0-alpha")] {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, t).unwrap();
        }
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        copy_mods(&src, &mods, "0.13.1-alpha", &w).unwrap();
        let read = |p: PathBuf| fs::read_to_string(p).unwrap();
        assert_eq!(read(mods.join("Kerosene.asi")), "new");
        assert_eq!(read(mods.join("Kerosene/items.txt")), "items 2");
        assert_eq!(read(mods.join("Kerosene/settings.ini")), "mine");
        assert_eq!(read(mods.join("Kerosene/version.txt")).trim(), "0.13.1-alpha");
        let backup = fs::read_dir(d.join("Kelvaroq").join("Kerosene-backup")).unwrap().next().unwrap().unwrap().path();
        assert_eq!(read(backup.join("mods/Kerosene.asi")), "old");
        let t = targets(&[Build::fixed(Kind::Vodka, d.join("Vodka"))]);
        assert_eq!((t[0].mods.clone(), t[0].version.clone()), (d.join("Vodka").join("mods"), None));
        let t = targets(&[Build::fixed(Kind::Cnf, d.join("CNF"))]);
        assert!(t[0].by_installer() && t[0].mods == d.join("CNF").join("mods"));
        let t = targets(&[Build::fixed(Kind::Coroq, d.join("Coroq"))]);
        assert!(t[0].mods.ends_with("Coroq/mods") && !t[0].by_installer());
        // larp-more-better: 0.9 has larp.exe beside bin, 0.8 in it.
        let lmb = d.join("LMB");
        let t = targets(&[Build::fixed(Kind::LarpMoreBetter, lmb.clone())]);
        assert!(t[0].mods == lmb.join("mods") && !t[0].by_installer());
        fs::create_dir_all(lmb.join("bin")).unwrap();
        fs::write(lmb.join("bin").join("larp.exe"), "").unwrap();
        assert!(t[0].by_installer());
        let _ = fs::remove_dir_all(&d);
    }

    /// Live: the newest release through its install.bat into folders that look like Vodka's, Tequila's and CNF's.
    #[test]
    #[ignore]
    fn live_installer() {
        let d = std::env::temp_dir().join(format!("vi-tools-kerosene-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let builds = [(Kind::Vodka, "vodka.exe"), (Kind::VodkaContinued, "vodka-continued.exe"), (Kind::Tequila, "tequila.exe"), (Kind::Cnf, "bin/cnf.exe")].map(|(k, exe)| {
            let dir = d.join(k.name());
            fs::create_dir_all(dir.join(exe).parent().unwrap()).unwrap();
            fs::write(dir.join(exe), "").unwrap();
            Build::fixed(k, dir)
        });
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let (_, list) = builds::fetch_releases(source(), &w).unwrap();
        let rel = list.iter().find(|r| asset(r).is_some()).unwrap();
        install(rel, &targets(&builds), &w).unwrap();
        let t = targets(&builds);
        assert_eq!(t.len(), builds.len());
        for t in t {
            assert_eq!(t.version.as_deref(), Some(rel.tag_name.trim_start_matches('v')));
            assert!(t.mods.join("Kerosene.asi").is_file() && t.build.dir.join(if t.build.kind == Kind::Cnf { "bin" } else { "" }).join("xinput1_4.dll").is_file());
        }
        println!("{}", d.display());
    }

    #[test]
    fn picks_the_larp_zip() {
        let a = |n: &str| Asset { name: n.into(), size: 1, browser_download_url: String::new(), digest: None };
        let r = Release { tag_name: "v0.13.1-alpha".into(), name: None, prerelease: false, draft: false, published_at: None, body: None, assets: vec![a("Kerosene-0.13.1-alpha-victory-darner.zip"), a("Kerosene-0.13.1-alpha-larp.zip")] };
        assert_eq!(asset(&r).unwrap().name, "Kerosene-0.13.1-alpha-larp.zip");
        assert!(source().owns("https://git.kerosene.gg/ACDevKit/Kerosene/releases/download/v0.13.1-alpha/x.zip"));
    }
}
