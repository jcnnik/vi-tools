//! Background jobs: they run on their own thread and talk to the window through `Event`s.
use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::fgfix::FgStatus;
use crate::install::{Host, Release};
use crate::nv;

pub type R<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// The error of a job the player cancelled.
pub const CANCELLED: &str = "cancelled";

#[derive(Clone, Copy, PartialEq)]
pub enum Level {
    Info,
    Ok,
    Warn,
    Error,
}

/// A file both the player and the new version changed that could not be merged.
pub struct Question {
    pub file: String,
    pub has_base: bool,
    pub reply: Sender<bool>,
}

pub enum Event {
    Log(Level, String),
    /// None ends the progress bar.
    Progress(Option<(String, u64, u64)>),
    /// The list and the host it came from (GitHub, or LarpCity's Gitea after a fallback).
    Releases(Result<(Host, Vec<Release>), String>),
    Ask(Question),
    /// LarpCity's larp.exe. Ok(None): no NVIDIA driver.
    Nv(Result<Option<nv::Status>, String>),
    /// The release list of the build in that folder, and the host it came from.
    BuildReleases(std::path::PathBuf, Result<(String, Vec<Release>), String>),
    /// The NVIDIA profile of the build in that folder.
    BuildNv(std::path::PathBuf, Result<Option<nv::Status>, String>),
    /// What the build in that folder takes on disk.
    BuildDisk(std::path::PathBuf, crate::builds::Disk),
    /// The builds' cover pictures.
    Covers(Vec<crate::covers::Cover>),
    /// What Setup offers, newest release first.
    Offers(Vec<crate::setup::Offer>),
    /// What each build that can be made from its source lacks on this PC.
    Tools(Vec<(crate::builds::Kind, Vec<&'static str>)>),
    /// Kerosene's release list.
    ModReleases(Result<(String, Vec<Release>), String>),
    /// The releases of Darner's launcher.
    LauncherReleases(Result<Vec<Release>, String>),
    Fg(FgStatus),
    Mfg(crate::framegen::MfgStatus),
    Done(String, Result<String, String>),
    /// VI Tools' own update check; `manual` checks report errors, the one at start stays quiet.
    SelfChecked { manual: bool, result: Result<Option<crate::update::Release>, String> },
    SelfProgress(f32),
    SelfInstalled(std::path::PathBuf),
    SelfFailed(String),
}

#[derive(Clone)]
pub struct Worker {
    tx: Sender<Event>,
    pub ctx: eframe::egui::Context,
    cancel: Arc<AtomicBool>,
    downloading: Arc<AtomicBool>,
}

impl Worker {
    pub fn new(tx: Sender<Event>, ctx: eframe::egui::Context) -> Self {
        Self { tx, ctx, cancel: Arc::default(), downloading: Arc::default() }
    }

    /// Stops the running job at its download; the next job starts without it.
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    /// An error once the player pressed Cancel.
    pub fn go_on(&self) -> R<()> {
        if self.cancelled() { Err(CANCELLED.into()) } else { Ok(()) }
    }

    /// Whether a download runs, the part of a job that Cancel stops.
    pub fn downloading(&self) -> bool {
        self.downloading.load(Relaxed)
    }

    pub fn set_downloading(&self, on: bool) {
        self.downloading.store(on, Relaxed);
    }

    pub fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        self.ctx.request_repaint();
    }

    pub fn log(&self, s: impl Into<String>) {
        self.send(Event::Log(Level::Info, s.into()));
    }

    pub fn ok(&self, s: impl Into<String>) {
        self.send(Event::Log(Level::Ok, s.into()));
    }

    pub fn warn(&self, s: impl Into<String>) {
        self.send(Event::Log(Level::Warn, s.into()));
    }

    pub fn progress(&self, label: &str, done: u64, total: u64) {
        self.send(Event::Progress(Some((label.to_string(), done, total))));
    }

    /// Blocks the job until the player answered in the window. A closed window counts as "keep mine".
    pub fn ask(&self, file: &str, has_base: bool) -> bool {
        let (reply, rx) = channel();
        self.send(Event::Ask(Question { file: file.to_string(), has_base, reply }));
        rx.recv().unwrap_or(false)
    }

    /// Runs `f` on a new thread; its result arrives as `Event::Done(label, ..)`.
    pub fn spawn(&self, label: &str, f: impl FnOnce(&Worker) -> R<String> + Send + 'static) {
        let w = self.clone();
        let label = label.to_string();
        self.cancel.store(false, Relaxed);
        std::thread::spawn(move || {
            let r = f(&w).map_err(|e| e.to_string());
            w.send(Event::Progress(None));
            w.send(Event::Done(label, r));
        });
    }

    /// Runs a read-only job whose result is its own event.
    pub fn spawn_quiet(&self, f: impl FnOnce(&Worker) + Send + 'static) {
        let w = self.clone();
        std::thread::spawn(move || f(&w));
    }
}

/// Limits progress events to a few a second.
pub struct Throttle(Instant);

impl Throttle {
    pub fn new() -> Self {
        Self(Instant::now() - Duration::from_secs(1))
    }

    pub fn due(&mut self) -> bool {
        if self.0.elapsed() >= Duration::from_millis(100) {
            self.0 = Instant::now();
            true
        } else {
            false
        }
    }
}
