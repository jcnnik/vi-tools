//! Dragonfly, a launcher for Darner: a program of its own from a repository of its own (github.com/jcnnik/dragonfly), which
//! lies beside darner.exe. VI Tools installs it with Darner and keeps it up to date; it can also do that itself.
use std::fs;
use std::path::Path;

use crate::builds::{self, Source, STATE};
use crate::install::{Asset, Release};
use crate::task::{Worker, R};

pub const NAME: &str = "Dragonfly";
pub const EXE: &str = "darner-launcher.exe";

pub fn source() -> Source {
    Source::of(&[("github.com", "jcnnik/dragonfly")])
}

fn asset(r: &Release) -> Option<&Asset> {
    r.assets.iter().find(|a| a.name == EXE)
}

/// The release to install: the newest normal one with the program.
pub fn newest(list: &[Release]) -> Option<&Release> {
    list.iter().find(|r| !r.prerelease && !r.draft && asset(r).is_some())
}

/// The version of the one in a build's folder; none: it is not there.
pub fn version(dir: &Path) -> Option<String> {
    let exe = dir.join(EXE);
    exe.is_file().then(|| crate::framegen::product_version(&exe).unwrap_or("unknown".into()))
}

pub fn install(dir: &Path, r: &Release, w: &Worker) -> R<String> {
    let a = asset(r).ok_or("this release has no program")?;
    fs::create_dir_all(dir.join(STATE))?;
    let new = dir.join(STATE).join(EXE);
    builds::download(source(), r, a, &new, w)?;
    replace(&new, &dir.join(EXE))?;
    w.ok(format!("{NAME} {} installed beside darner.exe.", r.tag_name));
    Ok(format!("{NAME} {} installed", r.tag_name))
}

/// Puts `new` in the place of `exe`. One that runs cannot be written over, but it can be renamed: Dragonfly clears it away when it starts again.
fn replace(new: &Path, exe: &Path) -> R<()> {
    let old = exe.with_extension("old");
    let _ = fs::remove_file(&old);
    if exe.is_file() {
        fs::rename(exe, &old)?;
    }
    if let Err(e) = fs::rename(new, exe) {
        let _ = fs::rename(&old, exe);
        return Err(e.into());
    }
    let _ = fs::remove_file(&old);
    Ok(())
}

/// For a fresh Darner: the newest one, from its list.
pub fn add(dir: &Path, w: &Worker) -> R<String> {
    let (_, list) = builds::fetch_releases(source(), w)?;
    install(dir, newest(&list).ok_or("it has no release")?, w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_one_takes_the_place_of_the_old() {
        let d = std::env::temp_dir().join(format!("vi-tools-launcher-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let (new, exe) = (d.join("new"), d.join(EXE));
        for text in ["one", "two"] {
            fs::write(&new, text).unwrap();
            replace(&new, &exe).unwrap();
            assert_eq!(fs::read_to_string(&exe).unwrap(), text);
        }
        // Without a new one the old one stays.
        assert!(replace(&new, &exe).is_err());
        assert_eq!((fs::read_to_string(&exe).unwrap().as_str(), version(&d).as_deref()), ("two", Some("unknown")));
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        fs::remove_dir_all(&d).unwrap();
        assert_eq!(version(&d), None);
    }

    /// The published one over an older one, for real.
    #[test]
    #[ignore = "downloads the launcher"]
    fn installs_the_published_one() {
        let d = std::env::temp_dir().join(format!("vi-tools-launcher-real-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join(EXE), "old").unwrap();
        let w = Worker::new(std::sync::mpsc::channel().0, eframe::egui::Context::default());
        let said = add(&d, &w).unwrap();
        let version = version(&d).unwrap();
        assert!(said.contains(&version) && version.starts_with(|c: char| c.is_ascii_digit()), "{said}: {version}");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn takes_the_newest_normal_release_with_the_program() {
        let rel = |tag: &str, pre, name: &str| Release { tag_name: tag.into(), name: None, prerelease: pre, draft: false, published_at: None, body: None, assets: vec![Asset { name: name.into(), size: 1, browser_download_url: String::new(), digest: None }] };
        let list = [rel("v3", true, EXE), rel("v2", false, "other.zip"), rel("v1", false, EXE)];
        assert_eq!(newest(&list).map(|r| r.tag_name.as_str()), Some("v1"));
    }
}
