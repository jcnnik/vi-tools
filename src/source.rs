//! Coroq and Darner built on this PC from the source of a release, for players who would rather not run
//! a downloaded program. The tools (Git, Rust, Visual Studio's C++ tools, the Windows SDK, for Coroq
//! Python) have to be there already: `missing` names those that are not. The result installs like a
//! downloaded release, with a backup and a rollback.
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use zip::write::SimpleFileOptions;

use crate::builds::{self, Build, Kind};
use crate::install::{self, Release};
use crate::task::{Throttle, Worker, R};

pub const KINDS: [Kind; 2] = [Kind::Coroq, Kind::Darner];

const TARGET: &str = "x86_64-pc-windows-msvc";

/// Microsoft's Direct3D runtime, which Darner's release carries and its source does not.
// shortcut: the version Darner asks for today (agility.rs, D3D12SDKVersion 620); change it when Darner does.
const D3D12_URL: &str = "https://www.nuget.org/api/v2/package/Microsoft.Direct3D.D3D12/1.620.2";
const D3D12_SHA256: &str = "70489669c2bbeaf318b62d72b0ac3e753d521387bfc848c9763791c4e920bfcc";
const D3D12_SIZE: u64 = 35_006_223;

/// PATH without quotes: one stray quote in an entry hides every entry after it from Rust's programs. With
/// rustup's folder, which a VI Tools started before rustup was installed does not have.
fn path() -> std::ffi::OsString {
    let own = std::env::var_os("USERPROFILE").map(|h| format!(";{}", PathBuf::from(h).join(".cargo").join("bin").display())).unwrap_or_default();
    (std::env::var("PATH").unwrap_or_default().replace('"', "") + &own).into()
}

/// A command without a window, and without settings of the player's that would change the build.
fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null()).env("GIT_TERMINAL_PROMPT", "0").env("PATH", path());
    for v in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET", "RUSTUP_TOOLCHAIN"] {
        c.env_remove(v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// What a command prints, if it ends well.
fn says(c: &mut Command) -> Option<String> {
    let out = c.output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

fn program_files() -> PathBuf {
    std::env::var_os("ProgramFiles(x86)").map_or_else(|| PathBuf::from(r"C:\Program Files (x86)"), PathBuf::from)
}

fn cpp_tools() -> bool {
    let vswhere = program_files().join("Microsoft Visual Studio").join("Installer").join("vswhere.exe");
    says(command(vswhere).args(["-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath"])).is_some()
}

/// The Windows SDK's shader compiler, where Darner's build looks for it too.
fn dxc() -> bool {
    fs::read_dir(program_files().join("Windows Kits").join("10").join("bin")).into_iter().flatten().flatten().any(|e| e.path().join("x64").join("dxc.exe").is_file())
}

/// A Python of 3.11 or later: "python" can also be the stub that opens the Microsoft Store.
fn python() -> Option<PathBuf> {
    let ask = "import sys; sys.exit(sys.version_info < (3, 11)) if sys.version_info < (3, 11) else print(sys.executable)";
    let manager = std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Python").join("bin").join("python.exe"));
    let found = [Some(PathBuf::from("python")), Some(PathBuf::from("py")), manager].into_iter().flatten().find_map(|p| says(command(p).args(["-X", "utf8", "-I", "-c", ask])));
    found.map(PathBuf::from).filter(|p| p.with_file_name("python.exe").is_file())
}

/// The tools a build of `kind` needs and this PC does not have.
pub fn missing(kind: Kind) -> Vec<&'static str> {
    let mut v = Vec::new();
    if says(command("git").arg("--version")).is_none() {
        v.push("Git (git-scm.com)");
    }
    if says(command("rustup").arg("--version")).is_none() || says(command("cargo").arg("--version")).is_none() {
        v.push("Rust (rustup.rs)");
    }
    if !cpp_tools() {
        v.push("Visual Studio 2022 Build Tools with \"Desktop development with C++\"");
    }
    if !dxc() {
        v.push("Windows 10 or 11 SDK (in the Visual Studio Installer)");
    }
    if kind == Kind::Coroq && python().is_none() {
        v.push("Python 3.11 or later (python.org)");
    }
    v
}

/// Runs a build step. With a `total` of crates it fills the progress bar; its last lines go into the log when it fails.
fn run(c: &mut Command, what: &str, total: u64, w: &Worker) -> R<()> {
    w.log(format!("{what} ..."));
    // cargo and git write their progress to stderr.
    let mut child = c.stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("{what}: {e}"))?;
    let (mut last, mut n, mut tick) = (std::collections::VecDeque::new(), 0, Throttle::new());
    for line in BufReader::new(child.stderr.take().ok_or("no output")?).split(b'\n') {
        let line = String::from_utf8_lossy(&line?).trim_end().to_string();
        if line.trim_start().starts_with("Compiling ") {
            n += 1;
        }
        if total > 0 && tick.due() {
            w.progress(what, n.min(total), total);
        }
        last.push_back(line);
        if last.len() > 40 {
            last.pop_front();
        }
    }
    let status = child.wait()?;
    if status.success() {
        return Ok(());
    }
    for l in last.iter().filter(|l| !l.trim().is_empty()) {
        w.log(format!("    {l}"));
    }
    Err(format!("{what} failed (code {}): see the log", status.code().unwrap_or(-1)).into())
}

/// `cargo build --release --locked` in `dir`, with `args`; `bar`: shown in the progress bar.
fn cargo(bar: bool, dir: &Path, args: &[&str], envs: &[(&str, &Path)], what: &str, w: &Worker) -> R<()> {
    let total = fs::read_to_string(dir.join("Cargo.lock")).ok().filter(|_| bar).map_or(0, |t| t.matches("[[package]]").count() as u64);
    let mut c = command("cargo");
    c.current_dir(dir).args(["build", "--release", "--locked"]).args(args);
    for (k, v) in envs {
        c.env(k, v);
    }
    run(&mut c, what, total, w)
}

/// A tag as git may get it: never an option, never a path out of its place.
fn plain_tag(tag: &str) -> bool {
    tag.starts_with(|c: char| c.is_ascii_alphanumeric()) && tag.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) && !tag.contains("..")
}

fn clone(kind: Kind, tag: &str, dir: &Path, w: &Worker) -> R<()> {
    if !plain_tag(tag) {
        return Err(format!("{tag} is not a tag VI Tools can build").into());
    }
    let mut c = command("git");
    // No login window for a repository that is gone.
    c.args(["-c", "credential.helper=", "-c", "core.longpaths=true", "clone", "--depth", "1", "--branch", tag]);
    // From Radicle, where the signed commits are: Coroq's on git.gtahub.st are others, with its prebuilt programs added.
    c.arg(format!("https://oak.radicle.garden/{}.git", builds::radicle_id(kind)?)).arg(dir);
    run(&mut c, &format!("Getting the source of {} {tag}", kind.name()), 0, w)?;
    let commit = says(command("git").arg("-C").arg(dir).args(["rev-parse", "HEAD"])).ok_or("git does not name the commit")?;
    if !builds::signed_commit(kind, tag, &commit)? {
        return Err(format!("Radicle lists no signed release of {} {tag} from commit {commit}: not built", kind.name()).into());
    }
    w.ok(format!("Source of {} {tag}: commit {} verified against Radicle.", kind.name(), &commit[..commit.len().min(12)]));
    Ok(())
}

/// Packs (file, name in the package) pairs into a zip that builds::install_zip takes: with all that
/// `package` has beside them, if there is one.
fn pack(files: &[(PathBuf, &str)], package: Option<&Path>, zip_path: &Path) -> R<()> {
    let mut z = zip::ZipWriter::new(File::create(zip_path)?);
    let mut top = String::new();
    if let Some(p) = package {
        let mut old = zip::ZipArchive::new(File::open(p)?)?;
        let plain = |n: &str| n.replace('\\', "/");
        top = builds::common_top(&old.file_names().map(plain).collect::<Vec<_>>());
        for i in 0..old.len() {
            let e = old.by_index_raw(i)?;
            if !files.iter().any(|(_, name)| plain(e.name()).eq_ignore_ascii_case(&format!("{top}{name}"))) {
                z.raw_copy_file(e)?;
            }
        }
    }
    for (p, name) in files {
        z.start_file(format!("{top}{name}"), SimpleFileOptions::default())?;
        std::io::copy(&mut File::open(p).map_err(|e| format!("the build made no {}: {e}", p.display()))?, &mut z)?;
    }
    Ok(z.finish()?.flush()?)
}

/// As the project's releases are made: the native game program first, which darner.exe then carries together
/// with Microsoft's Direct3D runtime.
fn darner(src: &Path, tag: &str, w: &Worker) -> R<Vec<(PathBuf, &'static str)>> {
    let d3d = src.join("target").join("vi-tools-d3d12");
    fs::create_dir_all(&d3d)?;
    let nupkg = d3d.join("d3d12.zip");
    install::fetch(D3D12_URL, &nupkg, Some(D3D12_SHA256), D3D12_SIZE, "Microsoft's Direct3D 12 runtime", w)?;
    let mut dll = Vec::new();
    zip::ZipArchive::new(File::open(&nupkg)?)?.by_name("build/native/bin/x64/D3D12Core.dll")?.read_to_end(&mut dll)?;
    fs::write(d3d.join("D3D12Core.dll"), dll)?;

    let native = src.join("native");
    cargo(true, &native, &["-p", "darner-native"], &[], "Building Darner (1 of 2)", w)?;
    let parts = native.join("target").join("release");
    cargo(true, src, &["-p", "darner"], &[("DARNER_BUILD", Path::new(tag)), ("DARNER_NATIVE_DIR", &parts), ("DARNER_D3D12_DIR", &d3d)], "Building Darner (2 of 2)", w)?;
    Ok(vec![(src.join("target").join("release").join("darner.exe"), "darner.exe")])
}

/// The programs of Coroq's package, by the table in its README ("Run your build"). The engine gets the
/// profile its releases are optimized with, as pgo/build.sh gives it.
fn coroq(src: &Path, w: &Worker) -> R<Vec<(PathBuf, &'static str)>> {
    let (engine, launcher) = (src.join("engine"), src.join("launcher"));
    let mut args = vec!["-p", "coroq-engine", "--bin", "coroq-engine", "--bin", "coroq-watch", "--target", TARGET];
    let profile = engine.join("pgo").join("coroq.profdata").display().to_string().replace('\\', "/");
    let flags = format!(
        "target.{TARGET}.rustflags=['-Cprofile-use={profile}','-Cllvm-args=-pgo-warn-missing-function','-Cllvm-args=-no-pgo-warn-mismatch-comdat-weak=false','-Cllvm-args=-enable-ext-tsp-block-placement=true','-Cllvm-args=-hot-callsite-threshold=1000']"
    );
    // A quote in the path would end the text of the setting.
    if Path::new(&profile).is_file() && !profile.contains('\'') {
        args.extend(["--config", &flags]);
    }
    // Its build script runs "python".
    let python = python().ok_or("Python 3.11 or later is missing")?;
    let mut paths = python.parent().unwrap_or(Path::new("")).as_os_str().to_owned();
    paths.push(";");
    paths.push(path());
    // Both at once: the engine's last and longest step keeps only one core busy.
    std::thread::scope(|s| {
        let l = s.spawn(|| cargo(false, &launcher, &[], &[("PATH", Path::new(&paths))], "Building Coroq's launcher", w));
        let e = cargo(true, &engine, &args, &[], "Building Coroq's engine", w);
        e.and(l.join().unwrap_or_else(|_| Err("the launcher's build stopped".into())))
    })?;
    let (e, l) = (engine.join("target").join(TARGET).join("release"), launcher.join("target").join("release"));
    // Its build script puts these two three folders above its own output, which is release\build with cargo's newer folders.
    let made = |name: &str| Some(l.join("build").join(name)).filter(|p| p.is_file()).unwrap_or_else(|| l.join(name));
    Ok(vec![
        (e.join("coroq-engine.exe"), "native/coroq-engine.exe"),
        (e.join("coroq-watch.exe"), "native/coroq-watch.exe"),
        (l.join("coroq-launcher.exe"), "Coroq.exe"),
        (l.join("coroq-cli.exe"), "coroq-cli.exe"),
        (made("coroq-desktop.exe"), "coroq-desktop.exe"),
        (made("coroq-nvprofile.exe"), "coroq-nvprofile.exe"),
        (l.join("coroq_simd.dll"), "coroq_simd.dll"),
    ])
}

/// Builds `rel` from its source and installs it. Nothing in the build's folder changes before the
/// programs are made.
pub fn install(b: &Build, rel: &Release, w: &Worker) -> R<String> {
    if let Some(p) = b.running() {
        return Err(format!("{p} is running: close it first").into());
    }
    let missing = missing(b.kind);
    if !missing.is_empty() {
        return Err(format!("missing on this PC: {}", missing.join(", ")).into());
    }
    let work = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?).join("vi-tools").join("source").join(b.kind.name());
    let _lock = lock(work.parent().unwrap())?.ok_or("VI Tools is building already")?;
    if work.exists() {
        fs::remove_dir_all(&work)?;
    }
    let done = build(b, rel, &work, w);
    // Several gigabytes, and the next release starts from new source anyway.
    if let Err(e) = fs::remove_dir_all(&work) {
        w.warn(format!("{} could not be removed: {e}", work.display()));
    }
    done
}

/// Held while a build runs, by whichever VI Tools runs it; None when another one holds it.
fn lock(dir: &Path) -> R<Option<File>> {
    fs::create_dir_all(dir)?;
    let f = File::create(dir.join("lock"))?;
    Ok(f.try_lock().is_ok().then_some(f))
}

/// Removes the source a build left behind because VI Tools was closed meanwhile.
pub fn clean() {
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("vi-tools").join("source")).filter(|d| d.is_dir()) else { return };
    if let Ok(Some(_lock)) = lock(&dir) {
        for k in KINDS {
            let _ = fs::remove_dir_all(dir.join(k.name()));
        }
    }
}

fn build(b: &Build, rel: &Release, work: &Path, w: &Worker) -> R<String> {
    let tag = rel.tag_name.as_str();
    // The rest of Coroq's package (NVIDIA's, AMD's and Microsoft's files) is not in its source. First, so a
    // failed download does not cost the whole build.
    let package = if b.kind == Kind::Coroq { Some(builds::fetch_zip(b, rel, w)?) } else { None };
    clone(b.kind, tag, work, w)?;
    let files = match b.kind {
        Kind::Darner => darner(work, tag, w)?,
        Kind::Coroq => coroq(work, w)?,
        _ => return Err(format!("VI Tools cannot build {}", b.name()).into()),
    };
    let zip = work.join("built.zip");
    pack(&files, package.as_deref(), &zip)?;
    if let Some(p) = b.running() {
        w.warn(format!("{} is built and goes in as soon as {p} is closed.", b.name()));
        while b.running().is_some() {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
    builds::install_zip(b, &zip, tag, w)?;
    Ok(format!("{} {tag} built on this PC and installed", b.name()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_plain_tags() {
        assert!(plain_tag("v1.5.1") && plain_tag("v2026.12.24.04") && plain_tag("v1.6.0-beta.1"));
        assert!(!plain_tag("--upload-pack=x") && !plain_tag("a/../b") && !plain_tag("a b") && !plain_tag(""));
    }

    #[test]
    fn puts_built_files_into_the_package() {
        let d = std::env::temp_dir().join(format!("vi-tools-pack-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        for (n, t) in [("a", "old"), ("b", "kept"), ("new", "built")] {
            fs::write(d.join(n), t).unwrap();
        }
        let (package, out) = (d.join("package.zip"), d.join("out.zip"));
        pack(&[(d.join("a"), "C-1/native/Engine.exe"), (d.join("b"), "C-1/x.dll")], None, &package).unwrap();
        pack(&[(d.join("new"), "native/engine.exe")], Some(&package), &out).unwrap();
        let mut z = zip::ZipArchive::new(File::open(&out).unwrap()).unwrap();
        assert_eq!(z.len(), 2);
        let mut text = |n: &str| std::io::read_to_string(z.by_name(n).unwrap()).unwrap();
        assert_eq!((text("C-1/x.dll").as_str(), text("C-1/native/engine.exe").as_str()), ("kept", "built"));
        let _ = fs::remove_dir_all(&d);
    }

    /// Live, 10 minutes and more: SETUP_ONLY's newest release from its source. Run it with LOCALAPPDATA set to an empty folder.
    #[test]
    #[ignore]
    fn live_build() {
        let d = std::env::temp_dir().join(format!("vi-tools-source-{}", std::process::id()));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for e in rx {
                if let crate::task::Event::Log(_, s) = e {
                    println!("{s}");
                }
            }
        });
        let w = Worker::new(tx, eframe::egui::Context::default());
        let only = std::env::var("SETUP_ONLY").unwrap();
        let kind = KINDS.into_iter().find(|k| k.name() == only).unwrap();
        let (_, list) = builds::fetch_releases(kind.source(), &w).unwrap();
        let b = Build::fixed(kind, d.join(kind.name()));
        println!("{}", install(&b, &list[0], &w).unwrap());
        assert_eq!(Build::open(&b.dir).unwrap().kind, kind);
        assert!(builds::same_version(&b.installed().unwrap(), &list[0].tag_name));
    }
}
