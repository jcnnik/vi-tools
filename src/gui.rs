//! The window. Everything slow runs in `task::Worker` jobs; the window only draws state and turns
//! clicks into `Action`s, which are carried out after drawing.
//!
//! The look follows Unscene and OpenMouse Desktop: neutral zinc near-black, Geist, white primary
//! buttons, quiet outlined secondary ones and small status pills.
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use eframe::egui::{self, vec2, Align, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, RichText, Stroke};

use crate::builds::{self, Build, Kind};
use crate::covers;
use crate::dlc::{self, DlcStatus};
use crate::fgfix::{self, FgStatus, FileState, Launch};
use crate::framegen::{self, Gen, MfgStatus};
use crate::gpu::{self, Adapter};
use crate::install::{self, Gpu, Host, Release};
use crate::mods;
use crate::nv::{self, Change, Gsync};
use crate::saves::{self, Saves};
use crate::setup;
use crate::source;
use crate::task::{Event, Level, Question, Worker, CANCELLED, R};
use crate::update;

// Zinc, as in Unscene.
const BG: Color32 = Color32::from_rgb(9, 9, 11);
const SURFACE: Color32 = Color32::from_rgb(18, 18, 20);
const SURFACE_HOVER: Color32 = Color32::from_rgb(26, 26, 29);
const BORDER: Color32 = Color32::from_rgb(35, 35, 38);
const BORDER_STRONG: Color32 = Color32::from_rgb(63, 63, 70);
const TEXT: Color32 = Color32::from_rgb(250, 250, 250);
const MUTED: Color32 = Color32::from_rgb(161, 161, 170);
const FAINT: Color32 = Color32::from_rgb(113, 113, 122);
const SUCCESS: Color32 = Color32::from_rgb(34, 197, 94);
const WARNING: Color32 = Color32::from_rgb(245, 158, 11);
const DANGER: Color32 = Color32::from_rgb(239, 68, 68);

const SIDEBAR: f32 = 232.0;

pub fn run(bases: Vec<PathBuf>) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VI Tools")
            .with_inner_size([1080.0, 720.0])
            .with_min_inner_size([820.0, 540.0])
            .with_icon(Arc::new(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("bundled icon is a valid PNG"))),
        ..Default::default()
    };
    eframe::run_native(
        "VI Tools",
        options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            setup_theme(&cc.egui_ctx);
            Ok(Box::new(App::new(cc, bases)))
        }),
    )
}

// ---- look ---------------------------------------------------------------------------------------

fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Geist and Geist Mono (SIL OFL 1.1, assets/fonts/OFL.txt), egui's own fonts after them for symbols.
fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        ("geist", &include_bytes!("../assets/fonts/Geist-Regular.ttf")[..]),
        ("geist-medium", &include_bytes!("../assets/fonts/Geist-Medium.ttf")[..]),
        ("geist-semibold", &include_bytes!("../assets/fonts/Geist-SemiBold.ttf")[..]),
        ("geist-mono", &include_bytes!("../assets/fonts/GeistMono-Regular.ttf")[..]),
    ] {
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
    }
    let defaults = fonts.families[&FontFamily::Proportional].clone();
    let family = |primary: &str| -> Vec<String> { std::iter::once(primary.to_owned()).chain(defaults.iter().cloned()).collect() };
    fonts.families.insert(FontFamily::Proportional, family("geist"));
    fonts.families.insert(FontFamily::Name("medium".into()), family("geist-medium"));
    fonts.families.insert(FontFamily::Name("semibold".into()), family("geist-semibold"));
    fonts.families.insert(FontFamily::Monospace, family("geist-mono"));
    ctx.set_fonts(fonts);
}

fn setup_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        use egui::TextStyle;
        style.text_styles = [
            (TextStyle::Heading, semibold(15.0)),
            (TextStyle::Body, FontId::proportional(13.5)),
            (TextStyle::Button, medium(13.0)),
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Monospace, mono(12.0)),
        ]
        .into();
        let s = &mut style.spacing;
        s.item_spacing = vec2(8.0, 8.0);
        s.button_padding = vec2(12.0, 6.0);
        s.interact_size.y = 30.0;

        let v = &mut style.visuals;
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = SURFACE;
        v.faint_bg_color = SURFACE;
        v.text_edit_bg_color = Some(SURFACE);
        v.weak_text_color = Some(MUTED);
        v.selection.bg_fill = BORDER_STRONG;
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.hyperlink_color = TEXT;
        v.warn_fg_color = WARNING;
        v.error_fg_color = DANGER;

        let w = &mut v.widgets;
        let radius = CornerRadius::same(6);
        w.noninteractive.bg_fill = BG;
        w.noninteractive.weak_bg_fill = BG;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = radius;
        for (state, fill, stroke) in [
            (&mut w.inactive, SURFACE, BORDER),
            (&mut w.hovered, SURFACE_HOVER, BORDER_STRONG),
            (&mut w.active, BORDER, BORDER_STRONG),
            (&mut w.open, SURFACE_HOVER, BORDER_STRONG),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, stroke);
            state.fg_stroke = Stroke::new(1.0, TEXT);
            state.corner_radius = radius;
            state.expansion = 0.0;
        }
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Good,
    Warn,
    Bad,
    Quiet,
}

impl Tone {
    fn color(self) -> Color32 {
        match self {
            Tone::Good => SUCCESS,
            Tone::Warn => WARNING,
            Tone::Bad => DANGER,
            Tone::Quiet => MUTED,
        }
    }
}

/// White button with dark text: the one action a page is about.
fn primary(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).font(medium(13.5)).color(BG))
        .fill(TEXT)
        .stroke(Stroke::NONE)
        .corner_radius(6)
        .min_size(vec2(0.0, 32.0))
}

/// Orange button: something still needs doing here. Green stays for "done".
fn attention(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).font(medium(13.5)).color(BG))
        .fill(WARNING)
        .stroke(Stroke::NONE)
        .corner_radius(6)
        .min_size(vec2(0.0, 32.0))
}

/// A small warning triangle, drawn: the font's own is a colored emoji that ignores the text color.
fn paint_sign(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let tri = vec![c + vec2(0.0, -5.5), c + vec2(6.0, 5.0), c + vec2(-6.0, 5.0)];
    p.add(egui::Shape::convex_polygon(tri, Color32::TRANSPARENT, Stroke::new(1.3, color)));
    p.line_segment([c + vec2(0.0, -1.5), c + vec2(0.0, 1.6)], Stroke::new(1.3, color));
    p.circle_filled(c + vec2(0.0, 3.3), 0.8, color);
}

fn sign(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
    paint_sign(ui.painter(), r.center(), color);
}

/// Orange line with a warning sign under a control that still needs a click.
fn todo_note(ui: &mut egui::Ui, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        sign(ui, WARNING);
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(WARNING)).wrap());
    });
}

/// Outlined button for everything else.
fn secondary(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).font(medium(13.0)).color(TEXT)).corner_radius(6).min_size(vec2(0.0, 32.0))
}

/// Text-only button, framed on hover.
fn ghost(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(MUTED)).frame_when_inactive(false)
}

/// "● Connected": a dot and a word on a faint tint of the same color, sized to its text. States that
/// ask for something (Warn, Bad) get a warning sign in place of the dot.
fn pill(ui: &mut egui::Ui, tone: Tone, text: &str) {
    let c = tone.color();
    let todo = matches!(tone, Tone::Warn | Tone::Bad);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), medium(12.0), c);
    let left = if todo { 25.0 } else { 20.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(galley.size().x + left + 10.0, 22.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(255), c.gamma_multiply(0.14));
    if todo {
        paint_sign(p, egui::pos2(rect.left() + 15.0, rect.center().y), c);
    } else {
        p.circle_filled(egui::pos2(rect.left() + 12.0, rect.center().y), 3.0, c);
    }
    p.galley(egui::pos2(rect.left() + left, rect.center().y - galley.size().y / 2.0), galley, c);
}

/// A button across the whole width, its text centered.
fn wide(ui: &mut egui::Ui, enabled: bool, b: egui::Button<'static>) -> egui::Response {
    let w = ui.available_width();
    ui.add_enabled_ui(enabled, |ui| ui.add_sized([w, 32.0], b)).inner
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(8).inner_margin(Margin::same(18)).show(ui, add).inner
}

/// A choice of a few values in one framed row, as Unscene's filter. Returns the one clicked.
fn segmented(ui: &mut egui::Ui, enabled: bool, options: &[&str], selected: Option<usize>) -> Option<usize> {
    segmented_rec(ui, enabled, options, selected, None)
}

/// `segmented` with one option to point the player at: orange and named as recommended while not chosen,
/// tinted green once it is.
fn segmented_rec(ui: &mut egui::Ui, enabled: bool, options: &[&str], selected: Option<usize>, recommended: Option<usize>) -> Option<usize> {
    let mut clicked = None;
    Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(7).inner_margin(Margin::same(2)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.horizontal(|ui| {
            for (i, o) in options.iter().enumerate() {
                let on = selected == Some(i);
                let rec = recommended == Some(i);
                let (text, fill) = match (on, rec) {
                    (true, true) => (TEXT, SUCCESS.gamma_multiply(0.3)),
                    (true, false) => (TEXT, BORDER),
                    (false, true) => (BG, WARNING),
                    (false, false) => (MUTED, Color32::TRANSPARENT),
                };
                let label = if rec && !on { format!("{o} (recommended)") } else { o.to_string() };
                let b = egui::Button::new(RichText::new(label).font(medium(13.0)).color(text))
                    .fill(fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(5)
                    .min_size(vec2(0.0, 28.0));
                if ui.add_enabled(enabled, b).clicked() && !on {
                    clicked = Some(i);
                }
            }
        });
    });
    clicked
}

fn page_title(ui: &mut egui::Ui, title: &str, sub: &str) {
    ui.label(RichText::new(title).font(semibold(22.0)).color(TEXT));
    if !sub.is_empty() {
        ui.label(RichText::new(sub).color(MUTED));
    }
    ui.add_space(14.0);
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).font(semibold(14.0)).color(TEXT));
}

/// One entry of the sidebar, indented by `indent` points.
fn nav_item(ui: &mut egui::Ui, act: &mut Vec<Action>, t: Tab, name: &str, on: bool, tone: Option<Tone>, indent: i8) {
    let fill = if on { SURFACE_HOVER } else { Color32::TRANSPARENT };
    let size = if indent > 12 { 13.0 } else { 13.5 };
    let r = Frame::new().fill(fill).corner_radius(7).inner_margin(Margin { left: indent, right: 10, top: 7, bottom: 7 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().interact_size.y = 20.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new(name).font(medium(size)).color(if on { TEXT } else { MUTED }));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Only states that ask for something get a sign: green everywhere is noise.
                if let Some(tone) = tone.filter(|t| matches!(t, Tone::Warn | Tone::Bad)) {
                    sign(ui, tone.color());
                }
            });
        });
    });
    let resp = ui.interact(r.response.rect, ui.auto_id_with(("nav", name)), egui::Sense::click());
    if !on && resp.hovered() {
        ui.painter().rect_filled(r.response.rect, 7, SURFACE_HOVER.gamma_multiply(0.6));
    }
    if resp.clicked() {
        act.push(Action::Tab(t));
    }
    ui.add_space(1.0);
}

fn nav_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(12.0);
    ui.label(RichText::new(text.to_uppercase()).font(medium(11.0)).color(FAINT));
    ui.add_space(2.0);
}

const BUILD_HOVER: &str = "Gets the source of the release and builds the programs here. Takes many minutes and several GB while it runs, which are freed afterwards. Coroq also needs more than 12 GB of free memory. An update downloads the finished programs again unless you tick this box. Coroq's own updates and its Repair download them too.";

fn lacks(tools: &[&str]) -> String {
    format!("To build it here, install first:\n{}\nThen click Check again.", tools.join("\n"))
}

fn running_badge(ui: &mut egui::Ui, running: &Option<String>) {
    if let Some(p) = running {
        ui.label(RichText::new(format!("\u{25CF} Running")).size(11.5).color(SUCCESS)).on_hover_text(p);
    }
}

/// One install of "Update all".
type Job = Box<dyn FnOnce(&Worker) -> R<String> + Send>;

/// VI Tools' own program and its NVIDIA profile.
fn self_target() -> Option<(PathBuf, nv::Target)> {
    let exe = std::env::current_exe().ok()?;
    let name = exe.file_name()?.to_str()?.to_string();
    Some((exe, nv::Target::new("VI Tools", &[&name])))
}

/// How long ago, roughly: "5 min ago".
fn ago(t: std::time::SystemTime) -> String {
    match std::time::SystemTime::now().duration_since(t).map_or(0, |d| d.as_secs()) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86400 => format!("{} h ago", s / 3600),
        s if s < 2 * 86400 => "1 day ago".into(),
        s => format!("{} days ago", s / 86400),
    }
}

/// A line of Markdown as plain text: no bold, code or link signs, table cells apart by spaces. None for
/// the line under a table's head.
fn plain_md(line: &str) -> Option<String> {
    let mut t = line.trim().replace("**", "").replace('`', "");
    if t.starts_with('|') {
        if t.chars().all(|c| "|-: ".contains(c)) {
            return None;
        }
        t = t.trim_matches('|').split('|').map(str::trim).collect::<Vec<_>>().join("   ");
    }
    let mut out = String::new();
    let mut rest = t.as_str();
    // [text](url) and ![text](url) to text.
    while let Some((before, after)) = rest.split_once('[') {
        match after.split_once("](").and_then(|(text, r)| Some((text, r.split_once(')')?.1))) {
            Some((text, tail)) if !text.contains('[') => {
                out.push_str(before.strip_suffix('!').unwrap_or(before));
                out.push_str(text);
                rest = tail;
            }
            _ => {
                out.push_str(before);
                out.push('[');
                rest = after;
            }
        }
    }
    Some(out + rest)
}

/// Release notes: Markdown headings bold, the rest as plain lines.
fn notes(ui: &mut egui::Ui, body: &str) {
    ui.set_max_width(ui.available_width().min(720.0));
    for l in body.lines() {
        let t = l.trim_end();
        if t.trim().is_empty() {
            ui.add_space(2.0);
        } else if let Some(h) = t.trim_start().strip_prefix('#') {
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(plain_md(h.trim_start_matches('#')).unwrap_or_default()).font(semibold(13.5)).color(TEXT)).wrap());
        } else if let Some(p) = plain_md(t) {
            let indent = t.len() - t.trim_start().len();
            ui.add(egui::Label::new(RichText::new(" ".repeat(indent) + &p).color(MUTED)).wrap());
        }
    }
}

/// Label and value rows of a card.
fn rows(ui: &mut egui::Ui, id: &str, rows: &[(&str, String, Color32)]) {
    egui::Grid::new(id).num_columns(2).spacing([20.0, 7.0]).show(ui, |ui| {
        for (k, v, c) in rows {
            ui.label(RichText::new(*k).color(MUTED));
            ui.label(RichText::new(v).color(*c));
            ui.end_row();
        }
    });
}

fn level_color(l: Level) -> Color32 {
    match l {
        Level::Info => MUTED,
        Level::Ok => SUCCESS,
        Level::Warn => WARNING,
        Level::Error => DANGER,
    }
}

// ---- state ----------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    /// Every build and mod in one list.
    Library,
    /// A build other than LarpCity, by its place in App::builds.
    Build(usize),
    Mods,
    Saves,
    // LarpCity's pages.
    Overview,
    Releases,
    Nvidia,
    Framegen,
    Game,
}

impl Tab {
    fn larp(self) -> bool {
        matches!(self, Tab::Overview | Tab::Releases | Tab::Nvidia | Tab::Framegen | Tab::Game)
    }
}

/// A build VI Tools found, with what it knows about it.
struct BuildView {
    b: Build,
    installed: Option<String>,
    /// The release list and the host it came from.
    releases: Option<Result<(String, Arc<Vec<Release>>), String>>,
    nv: Option<Result<Option<nv::Status>, String>>,
    rollback: Option<install::Rollback>,
    /// Its program that runs now, if one does (checked every few seconds).
    running: Option<String>,
    disk: Option<builds::Disk>,
    /// The install a fresh install replaced: its folder and version.
    previous: Option<(PathBuf, String)>,
    /// larp-more-better's add-ons; None for the other builds.
    dlc: Option<DlcStatus>,
}

/// Where an installed version stands in a release list (newest first): the state to show and the
/// release to offer, with whether that one is a pre-release or not signed: no update to announce.
fn standing<'a>(installed: Option<&str>, releases: &'a Option<Result<(String, Arc<Vec<Release>>), String>>, unreachable: &str) -> (Tone, String, Option<(&'a Release, bool)>) {
    let list = match releases {
        None => return (Tone::Quiet, "Checking".into(), None),
        Some(Err(_)) => return (Tone::Bad, unreachable.into(), None),
        Some(Ok((_, l))) => l,
    };
    let Some(newest) = list.first() else { return (Tone::Warn, "No releases".into(), None) };
    match installed.and_then(|i| list.iter().position(|r| builds::same_version(&r.tag_name, i))) {
        None if installed.is_none() => (Tone::Warn, "Not installed".into(), Some((newest, newest.prerelease || newest.unsigned))),
        // Not in the list (a release only on the mirror, say): the version numbers decide.
        None if installed.is_some_and(|i| update::is_newer(&newest.tag_name, i)) => (Tone::Warn, format!("{} available", newest.tag_name), Some((newest, newest.prerelease || newest.unsigned))),
        None => (Tone::Warn, "Unknown version".into(), Some((newest, newest.prerelease || newest.unsigned))),
        Some(0) => (Tone::Good, "Up to date".into(), None),
        Some(n) => match list[..n].iter().find(|r| !r.prerelease && !r.unsigned) {
            Some(s) => (Tone::Warn, format!("{} available", s.tag_name), Some((s, false))),
            None if newest.unsigned => (Tone::Quiet, format!("{} not signed yet", newest.tag_name), Some((newest, true))),
            None => (Tone::Quiet, format!("{} test build", newest.tag_name), Some((newest, true))),
        },
    }
}

/// What the confirmation dialog asks about.
enum Ask {
    Install(usize, String),
    RollBack(usize),
    /// Kerosene into these builds (places in App::builds).
    Kerosene(Vec<usize>),
    /// The saves of this build (place in App::saves) over all others.
    Saves(usize),
    /// The newest backup of this build's saves back.
    Restore(usize),
    /// Every stable update of the builds, and Kerosene where it is behind.
    UpdateAll,
    /// What Disk::removable lists for this build.
    Clean(usize),
    /// A build and what it left elsewhere, into the Recycle Bin.
    Uninstall(builds::Build, builds::Leftovers),
    /// Back to the install a fresh install replaced.
    SwitchBack(usize),
}

enum Action {
    Tab(Tab),
    CheckAll,
    CheckReleases,
    Select(String),
    SetGpu(Gpu),
    Full(bool),
    AskInstall,
    QuickInstall(String),
    Install,
    CancelInstall,
    /// Stops the running download, and with it the job.
    CancelDownload,
    Answer(bool),
    Nv(nv::Target, Change),
    Ask(Option<Ask>),
    Confirmed,
    OpenFolder(PathBuf),
    /// Starts a build: its name, folder and how.
    Start(String, PathBuf, builds::Start),
    /// A desktop shortcut for a build other than LarpCity (which has Shortcut).
    BuildShortcut(usize),
    /// Collects what Uninstall takes away and asks.
    AskUninstall(usize),
    StartMenu,
    /// The Install dialog for that release, set to build it here.
    AskBuild(usize, String),
    /// Build it here from its source (Coroq, Darner).
    SetBuild(bool),
    /// Install into a fresh folder (larp-more-better).
    SetFresh(bool),
    /// Opens (Some) or closes the dialog that adds a build.
    AddOpen(bool),
    AddGo,
    /// Opens the Setup page.
    Setup,
    PickGame,
    /// Installs a build from nothing; Vodka asks for its zip.
    /// The kind, and whether to build it here.
    SetupInstall(Kind, bool),
    SetupKerosene(bool),
    FgApply,
    FgRevert,
    SetGen(Gen),
    SetMult(u8),
    FgSetup,
    FgRemove,
    SaveGameDir,
    PickGameDir,
    SetPrompts(&'static str),
    DlcSetup,
    DlcRemove,
    /// The same for larp-more-better.
    LmbDlcSetup(usize),
    LmbDlcRemove(usize),
    Shortcut,
    PickRoot,
    UseRoot,
    ToggleLog,
    CheckSelf,
    SelfUpdateNow,
    SelfLater,
    About(bool),
    AskRollBack(bool),
    RollBack,
}

/// Where the installed version stands among the releases for the chosen card.
enum Versions<'a> {
    Loading,
    Failed,
    None,
    /// The installed tag is not among them; the newest.
    Unknown(&'a Release),
    Current,
    /// Newer releases: the newest stable one among them if any, and the newest of all.
    Newer { stable: Option<&'a Release>, newest: &'a Release },
}

struct App {
    w: Worker,
    rx: Receiver<Event>,
    /// The folders searched for builds, and what was found there.
    bases: Vec<PathBuf>,
    builds: Vec<BuildView>,
    /// The cover of each kind of build, small and large. Empty without the game's splash picture.
    covers: Vec<(Kind, egui::TextureHandle, egui::TextureHandle)>,
    kerosene: Option<Result<(String, Arc<Vec<Release>>), String>>,
    kerosene_at: Vec<mods::Target>,
    saves: Vec<Saves>,
    /// G-SYNC in the driver profile of vi-tools.exe itself.
    self_gsync: Option<Gsync>,
    /// When the running programs and the releases were last checked, and how many updates were last announced.
    ticked: std::time::Instant,
    releases_checked: std::time::Instant,
    announced: usize,
    /// The Install dialog's "fresh folder" box.
    fresh: bool,
    /// Whether VI Tools has its entry in the Start menu.
    in_start_menu: bool,
    /// The Install dialog's "Build it on this PC" box.
    build: bool,
    /// What the builds that can be made from source lack here; empty until it is known.
    tools: Vec<(Kind, Vec<&'static str>)>,
    ask: Option<Ask>,
    /// The folder with the game files, for new builds.
    game_files: Option<PathBuf>,
    /// The Setup page is open (it always is without builds), and its Kerosene box.
    setup: bool,
    setup_kerosene: bool,
    /// The "add a build" dialog while open: the repository link and the name typed.
    add: Option<(String, String)>,
    /// LarpCity's folder: its pages work on it.
    root: Option<PathBuf>,
    root_input: String,
    installed: Option<String>,
    adapters: Vec<Adapter>,
    gpu: Option<Gpu>,
    tab: Tab,
    releases: Option<Arc<Vec<Release>>>,
    releases_err: Option<String>,
    /// Where the shown list came from: GitHub, or LarpCity's Gitea after a fallback.
    releases_from: Host,
    sel: Option<String>,
    full: bool,
    confirm: bool,
    /// The last install, which "Roll back" takes back.
    rollback: Option<install::Rollback>,
    confirm_rollback: bool,
    /// The About dialog of the version pill.
    about: bool,
    question: Option<Question>,
    busy: Option<String>,
    progress: Option<(String, u64, u64)>,
    log: Vec<(Level, String)>,
    log_open: bool,
    nv: Option<Result<Option<nv::Status>, String>>,
    nv_mb: u32,
    fg: Option<FgStatus>,
    mfg: Option<MfgStatus>,
    gen_override: Option<Gen>,
    mult: u8,
    mult_chosen: bool,
    game: (String, bool),
    game_input: String,
    /// LARP_PROMPTS as larp will get it, and where it is set.
    prompts: Option<(String, fgfix::Source)>,
    dlc: DlcStatus,
    focused: bool,
    self_update: Option<(Arc<update::Release>, SelfState)>,
    self_check: SelfCheck,
}

/// VI Tools' own update, once offered.
enum SelfState {
    Offered,
    Downloading(f32),
    Failed(String),
}

/// What the version pill next to the name shows.
enum SelfCheck {
    Unknown,
    Checking,
    Current,
    Available(String),
    Failed(String),
}

impl App {
    fn new(cc: &eframe::CreationContext, bases: Vec<PathBuf>) -> Self {
        let (tx, rx) = channel();
        let adapters = gpu::adapters();
        let gpu = gpu::classify(&adapters);
        let nv_mb = nv::recommended_mb(gpu::nvidia_vram(&adapters));
        let mut app = Self {
            w: Worker::new(tx, cc.egui_ctx.clone()),
            rx,
            bases,
            builds: Vec::new(),
            covers: Vec::new(),
            kerosene: None,
            kerosene_at: Vec::new(),
            saves: Vec::new(),
            self_gsync: None,
            ticked: std::time::Instant::now(),
            releases_checked: std::time::Instant::now(),
            announced: 0,
            fresh: false,
            in_start_menu: install::in_start_menu(),
            build: false,
            tools: Vec::new(),
            ask: None,
            game_files: None,
            setup: false,
            setup_kerosene: false,
            add: None,
            root: None,
            root_input: String::new(),
            installed: None,
            adapters,
            gpu,
            tab: Tab::Library,
            releases: None,
            releases_err: None,
            releases_from: Host::GitHub,
            sel: None,
            full: false,
            confirm: false,
            question: None,
            busy: None,
            progress: None,
            log: Vec::new(),
            log_open: false,
            nv: None,
            nv_mb,
            fg: None,
            mfg: None,
            gen_override: None,
            mult: 2,
            mult_chosen: false,
            game: (String::new(), false),
            game_input: String::new(),
            prompts: None,
            dlc: DlcStatus::default(),
            focused: true,
            self_update: None,
            self_check: SelfCheck::Unknown,
            rollback: None,
            confirm_rollback: false,
            about: false,
        };
        // Setup puts Builds beside the game files: look there too when they are not beside VI Tools.
        app.bases.extend(setup::remembered().and_then(|g| g.parent().map(Path::to_path_buf)));
        update::remove_old_version();
        // OptiScaler's dxgi.dll and MFG Unlocker's winmm.dll are proxies of system DLLs: next to this
        // exe Windows would load them into VI Tools too (it imports dxgi.dll itself).
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
            if ["dxgi.dll", "winmm.dll"].iter().any(|d| dir.join(d).is_file()) {
                app.log(Level::Error, format!("vi-tools.exe sits next to dxgi.dll or winmm.dll in {}. Move it to the folder that holds your builds, not into a bin folder.", dir.display()));
                app.log_open = true;
            }
        }
        // Debug builds skip it, so a dev build never replaces itself with a release.
        if !cfg!(debug_assertions) || std::env::var_os("VI_TOOLS_SELF_RELEASE").is_some() {
            app.check_self(false);
        }
        app.rescan();
        app.check_tools();
        app
    }

    /// Looks for builds in the base folders again and reads everything.
    fn rescan(&mut self) {
        let found = builds::scan(&self.bases);
        self.root = found.iter().find(|b| b.kind == Kind::LarpCity).map(|b| b.dir.clone());
        self.builds = found.into_iter().map(|b| BuildView { b, installed: None, releases: None, nv: None, rollback: None, running: None, disk: None, previous: None, dlc: None }).collect();
        self.root_input = self.bases.first().map_or(String::new(), |d| d.display().to_string());
        if matches!(self.tab, Tab::Build(_)) || (self.tab.larp() && self.root.is_none()) {
            self.tab = Tab::Library;
        }
        let found: Vec<Build> = self.builds.iter().map(|v| v.b.clone()).collect();
        self.game_files = setup::find_game(&self.bases, &found);
        self.load_covers();
        self.check_all();
        self.check_releases();
    }

    fn check_tools(&self) {
        self.w.spawn_quiet(|_| source::clean());
        self.w.spawn_quiet(|w| w.send(Event::Tools(source::KINDS.map(|k| (k, source::missing(k))).to_vec())));
    }

    /// Looks for the game's splash picture where the builds are and where they expect the game.
    fn load_covers(&self) {
        let mut dirs = self.bases.clone();
        dirs.extend(self.builds.iter().filter_map(|v| fgfix::read_text(&v.b.dir.join("game-dir.txt"))).map(|t| PathBuf::from(t.trim())));
        dirs.extend(self.root.as_ref().map(|r| PathBuf::from(install::game_dir(r).0)));
        dirs.extend(self.game_files.clone());
        let mut kinds = setup::OFFERED.to_vec();
        for v in &self.builds {
            if !kinds.contains(&v.b.kind) {
                kinds.push(v.b.kind);
            }
        }
        self.w.spawn_quiet(move |w| w.send(Event::Covers(covers::load(&dirs, &kinds))));
    }

    /// Draws a build's cover into `rect`, or its first letter without one.
    fn cover(&self, ui: &egui::Ui, b: &Build, rect: egui::Rect, large: bool, radius: CornerRadius) {
        if let Some((_, s, l)) = self.covers.iter().find(|c| c.0 == b.kind) {
            egui::Image::new(if large { l } else { s }).corner_radius(radius).paint_at(ui, rect);
        } else {
            ui.painter().rect_filled(rect, radius, SURFACE_HOVER);
            let first = b.name().chars().next().unwrap_or(' ').to_uppercase().to_string();
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, first, semibold(28.0), FAINT);
        }
    }

    /// The build at that place in `builds`, if it is still there.
    fn view(&self, i: usize) -> Option<&BuildView> {
        self.builds.get(i)
    }

    fn view_at(&mut self, dir: &Path) -> Option<&mut BuildView> {
        self.builds.iter_mut().find(|v| v.b.dir == dir)
    }

    /// The state and offer of a build: LarpCity's from its own list for the graphics card.
    fn build_standing(&self, v: &BuildView) -> (Tone, String, Option<(Release, bool)>) {
        if v.b.kind == Kind::LarpCity {
            let (tone, text) = self.version_state();
            let offer = self.offer().map(|(r, pre)| (r.clone(), pre));
            // An update waits for a click: orange, as everywhere.
            let tone = if offer.as_ref().is_some_and(|(_, pre)| !pre) { Tone::Warn } else { tone };
            return (tone, text, offer);
        }
        if v.b.kind.discontinued() {
            return (Tone::Quiet, "Discontinued, no more updates".into(), None);
        }
        let (tone, text, offer) = standing(v.installed.as_deref(), &v.releases, "Unreachable");
        (tone, text, offer.map(|(r, pre)| (r.clone(), pre)))
    }

    fn kerosene_newest(&self) -> Option<&Release> {
        match &self.kerosene {
            Some(Ok((_, l))) => l.iter().find(|r| !r.prerelease && mods::asset(r).is_some()),
            _ => None,
        }
    }

    /// Kerosene's state in one build.
    fn kerosene_state(&self, t: &mods::Target) -> (Tone, String) {
        match (&t.version, self.kerosene_newest()) {
            _ if t.blocked.is_some() && t.version.is_none() => (Tone::Quiet, "Blocked".into()),
            (None, _) => (Tone::Quiet, "Not installed".into()),
            (Some(v), Some(n)) if builds::same_version(v, &n.tag_name) => (Tone::Good, "Up to date".into()),
            (Some(_), Some(n)) => (Tone::Warn, format!("{} available", n.tag_name)),
            (Some(_), None) if matches!(self.kerosene, Some(Err(_))) => (Tone::Bad, "Unreachable".into()),
            (Some(_), None) => (Tone::Quiet, "Checking".into()),
        }
    }

    /// The builds with an older Kerosene, by their place in `builds`.
    /// Builds with an update waiting, and Kerosene where it is behind.
    fn update_count(&self) -> usize {
        self.builds.iter().filter(|v| self.build_standing(v).0 == Tone::Warn).count() + self.kerosene_outdated().len()
    }

    /// What "Update all" installs, one line each, in order: the builds with a stable update (test
    /// builds stay a click of their own), then Kerosene.
    fn update_all(&self) -> Vec<(String, Job)> {
        let mut jobs: Vec<(String, Job)> = Vec::new();
        for v in &self.builds {
            let Some((r, false)) = self.build_standing(v).2 else { continue };
            let line = format!("{}: {} to {}", v.b.name(), v.installed.as_deref().unwrap_or("none"), r.tag_name);
            if v.b.kind != Kind::LarpCity {
                let b = v.b.clone();
                jobs.push((line, Box::new(move |w| builds::install(&b, &r, w))));
                continue;
            }
            let (Some(root), Some(rs), Some(g)) = (self.root.clone(), self.releases.clone(), self.gpu) else { continue };
            // As QuickInstall: the full package when the update one is missing, and the other way round.
            let full = install::asset(&r, g, false).is_none() || (install::full_by_default(&root) && install::asset(&r, g, true).is_some());
            let installed = self.installed.clone();
            jobs.push((line, Box::new(move |w| install::install(&root, &rs, &r, g, installed.as_deref(), full, w))));
        }
        let outdated = self.kerosene_outdated();
        if let (false, Some(rel)) = (outdated.is_empty(), self.kerosene_newest().cloned()) {
            let targets: Vec<mods::Target> = outdated.iter().filter_map(|&i| self.view(i)).filter_map(|v| self.kerosene_at.iter().find(|t| t.build == v.b).cloned()).collect();
            let names: Vec<&str> = targets.iter().map(|t| t.build.name()).collect();
            jobs.push((format!("{} {} in {}", mods::NAME, rel.tag_name, names.join(", ")), Box::new(move |w| mods::install(&rel, &targets, w))));
        }
        jobs
    }

    fn kerosene_outdated(&self) -> Vec<usize> {
        let Some(n) = self.kerosene_newest() else { return Vec::new() };
        self.kerosene_at
            .iter()
            .filter(|t| t.blocked.is_none() && t.version.as_ref().is_some_and(|v| !builds::same_version(v, &n.tag_name)))
            .filter_map(|t| self.builds.iter().position(|v| v.b == t.build))
            .collect()
    }

    fn mods_tone(&self) -> Tone {
        if self.kerosene_outdated().is_empty() { Tone::Good } else { Tone::Warn }
    }

    fn has_nvidia(&self) -> bool {
        self.adapters.iter().any(|a| a.vendor == gpu::NVIDIA) || self.gpu == Some(Gpu::Nvidia)
    }

    /// Reads everything local again: version, game folder, NVIDIA profile, frame generation.
    fn check_all(&mut self) {
        let nvidia = self.has_nvidia();
        for v in &mut self.builds {
            v.installed = v.b.installed();
            v.previous = builds::previous(&v.b);
            v.dlc = (v.b.kind == Kind::LarpMoreBetter).then(|| dlc::lmb_status(&v.b.dir));
            let (dir, b) = (v.b.dir.clone(), v.b.clone());
            self.w.spawn_quiet(move |w| w.send(Event::BuildDisk(dir, builds::disk(&b))));
            if v.b.kind == Kind::LarpCity {
                continue;
            }
            v.rollback = v.b.last_install();
            if nvidia {
                let (dir, t) = (v.b.dir.clone(), v.b.nv());
                if t.exes.is_empty() {
                    continue;
                }
                self.w.spawn_quiet(move |w| w.send(Event::BuildNv(dir, nv::status(&t))));
            }
        }
        self.kerosene_at = mods::targets(&self.builds.iter().map(|v| v.b.clone()).collect::<Vec<_>>());
        self.saves = saves::read(&self.builds.iter().map(|v| v.b.clone()).collect::<Vec<_>>());
        if nvidia {
            if let Some((exe, t)) = self_target() {
                self.w.spawn_quiet(move |w| w.send(Event::BuildNv(exe, nv::status(&t))));
            }
        }
        let Some(root) = self.root.clone() else { return };
        self.installed = install::installed_tag(&root);
        self.rollback = install::last_install(&root);
        let game = install::game_dir(&root);
        if game.0 != self.game.0 || self.game_input.is_empty() {
            self.game_input = game.0.clone();
        }
        self.game = game;
        self.prompts = fgfix::scripts(&root).0.effective("larp_prompts", fgfix::menu_value(&root, "prompts"));
        self.dlc = dlc::status(&root);
        self.full = install::full_by_default(&root);
        if self.has_nvidia() {
            self.w.spawn_quiet(|w| w.send(Event::Nv(nv::status(&Kind::LarpCity.nv()))));
        }
        let gen = self.gen();
        let r2 = root.clone();
        self.w.spawn_quiet(move |w| w.send(Event::Fg(fgfix::status(&root))));
        self.w.spawn_quiet(move |w| w.send(Event::Mfg(framegen::status(&r2, gen))));
    }

    fn check_self(&mut self, manual: bool) {
        self.self_check = SelfCheck::Checking;
        self.w.spawn_quiet(move |w| w.send(Event::SelfChecked { manual, result: update::check() }));
    }

    fn start_self_update(&mut self) {
        let Some((release, state)) = &mut self.self_update else { return };
        *state = SelfState::Downloading(0.0);
        let release = release.clone();
        self.w.spawn_quiet(move |w| {
            let r = update::install(&release, |p| w.send(Event::SelfProgress(p)));
            w.send(match r {
                Ok(exe) => Event::SelfInstalled(exe),
                Err(e) => Event::SelfFailed(e),
            });
        });
    }

    /// Asks every project for its releases again: LarpCity's own list, the other builds and Kerosene.
    fn check_releases(&mut self) {
        if self.root.is_some() {
            self.releases = None;
            self.releases_err = None;
            self.w.spawn_quiet(|w| w.send(Event::Releases(install::fetch_releases(w))));
        }
        for v in self.builds.iter_mut().filter(|v| v.b.kind != Kind::LarpCity && !v.b.kind.discontinued()) {
            v.releases = None;
            let (dir, src) = (v.b.dir.clone(), v.b.source());
            self.w.spawn_quiet(move |w| w.send(Event::BuildReleases(dir, builds::fetch_releases(src, w))));
        }
        self.kerosene = None;
        self.w.spawn_quiet(|w| w.send(Event::ModReleases(builds::fetch_releases(mods::source(), w))));
    }

    fn log(&mut self, l: Level, s: impl Into<String>) {
        self.log.push((l, s.into()));
        if self.log.len() > 2000 {
            self.log.drain(..500);
        }
    }

    fn poll(&mut self) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::Log(l, s) => self.log(l, s),
                Event::Progress(p) => self.progress = p,
                Event::Releases(Ok((from, v))) => {
                    self.log(Level::Info, format!("Loaded {} releases from {}/{}.", v.len(), from.domain(), install::REPO));
                    self.releases_from = from;
                    self.releases = Some(Arc::new(v));
                    self.preselect();
                }
                Event::Releases(Err(e)) => {
                    self.log(Level::Error, format!("Could not load releases: {e}"));
                    self.releases_err = Some(e);
                }
                Event::Ask(q) => self.question = Some(q),
                Event::Tools(v) => self.tools = v,
                Event::Covers(v) => {
                    let tex = |k: Kind, size: &str, i| self.w.ctx.load_texture(format!("cover-{}-{size}", k.name()), i, egui::TextureOptions::LINEAR);
                    self.covers = v.into_iter().map(|c| (c.kind, tex(c.kind, "small", c.small), tex(c.kind, "large", c.large))).collect();
                }
                Event::SelfChecked { manual, result } => {
                    self.self_check = match result {
                        Ok(Some(r)) => {
                            let v = r.version.clone();
                            self.self_update = Some((Arc::new(r), SelfState::Offered));
                            self.about = false;
                            SelfCheck::Available(v)
                        }
                        Ok(None) => SelfCheck::Current,
                        Err(e) if manual => SelfCheck::Failed(e),
                        // Offline or rate-limited at start: stay quiet, the next start tries again.
                        Err(_) => SelfCheck::Unknown,
                    };
                }
                Event::SelfProgress(p) => {
                    if let Some((_, s)) = &mut self.self_update {
                        *s = SelfState::Downloading(p);
                    }
                }
                Event::SelfFailed(e) => {
                    if let Some((_, s)) = &mut self.self_update {
                        *s = SelfState::Failed(e);
                    }
                }
                Event::SelfInstalled(exe) => match std::process::Command::new(&exe).spawn() {
                    Ok(_) => std::process::exit(0),
                    Err(e) => {
                        if let Some((_, s)) = &mut self.self_update {
                            *s = SelfState::Failed(format!("Update installed, but the restart failed ({e}). Start VI Tools again."));
                        }
                    }
                },
                Event::Nv(s) => self.nv = Some(s),
                Event::BuildReleases(dir, r) => {
                    if let Err(e) = &r {
                        self.log(Level::Error, format!("Could not load the releases for {}: {e}", dir.display()));
                    }
                    if let Some(v) = self.view_at(&dir) {
                        v.releases = Some(r.map(|(host, l)| (host, Arc::new(l))));
                    }
                }
                Event::BuildDisk(dir, d) => {
                    if let Some(v) = self.view_at(&dir) {
                        v.disk = Some(d);
                    }
                }
                Event::BuildNv(dir, s) => {
                    if self_target().is_some_and(|(exe, _)| exe == dir) {
                        self.self_gsync = s.ok().flatten().map(|s| s.gsync);
                    } else                     if let Some(v) = self.view_at(&dir) {
                        v.nv = Some(s);
                    }
                }
                Event::ModReleases(r) => {
                    if let Err(e) = &r {
                        self.log(Level::Error, format!("Could not load {}'s releases: {e}", mods::NAME));
                    }
                    self.kerosene = Some(r.map(|(host, l)| (host, Arc::new(l))));
                }
                Event::Fg(s) => self.fg = Some(s),
                Event::Mfg(m) => {
                    // Start from what larp uses now, until the player picks a multiplier here.
                    if !self.mult_chosen {
                        if let Some(n) = m.needs.iter().find(|n| n.what == "F10 frame generation on").and_then(|n| n.detail.trim_end_matches('x').parse::<u8>().ok()) {
                            if m.gen.multipliers().contains(&n) {
                                self.mult = n;
                            }
                        }
                    }
                    self.mfg = Some(m);
                }
                Event::Done(label, r) => {
                    self.busy = None;
                    if r.is_ok() && (label == "Setup" || label == "Add build") {
                        self.setup = false;
                        self.tab = Tab::Library;
                    }
                    match r {
                        Ok(s) => self.log(Level::Ok, format!("{label}: {s}")),
                        Err(e) if e == CANCELLED => self.log(Level::Warn, format!("{label}: {e}")),
                        Err(e) => {
                            self.log(Level::Error, format!("{label}: {e}"));
                            self.log_open = true;
                        }
                    }
                    if label == "Add build" || label == "Setup" || label == "Uninstall" {
                        self.rescan();
                    }
                    self.check_all();
                    if label == "Install" && !self.game.1 && self.root.is_some() {
                        self.log(Level::Warn, "The game folder is missing or wrong (game-dir.txt).");
                        self.tab = Tab::Game;
                    }
                }
            }
        }
    }

    /// What the Releases page shows first: the update on offer, else the installed one, else the newest.
    fn preselect(&mut self) {
        if self.sel.as_ref().is_some_and(|t| self.list().iter().any(|r| &r.tag_name == t)) {
            return;
        }
        self.sel = match self.versions() {
            Versions::Newer { stable: Some(s), .. } => Some(s.tag_name.clone()),
            Versions::Newer { newest, .. } | Versions::Unknown(newest) => Some(newest.tag_name.clone()),
            Versions::Current => self.installed.clone(),
            _ => None,
        };
    }

    /// The releases for the chosen card, newest first.
    fn list(&self) -> Vec<&Release> {
        let (Some(rs), Some(g)) = (&self.releases, self.gpu) else { return Vec::new() };
        rs.iter().filter(|r| !r.draft && (install::asset(r, g, false).is_some() || install::asset(r, g, true).is_some())).collect()
    }

    fn versions(&self) -> Versions<'_> {
        if self.releases.is_none() {
            return if self.releases_err.is_some() { Versions::Failed } else { Versions::Loading };
        }
        let list = self.list();
        let Some(&newest) = list.first() else { return Versions::None };
        match self.installed.as_ref().and_then(|t| list.iter().position(|r| &r.tag_name == t)) {
            None => Versions::Unknown(newest),
            Some(0) => Versions::Current,
            Some(n) => Versions::Newer { stable: list[..n].iter().find(|r| !r.prerelease).copied(), newest },
        }
    }

    /// The release the window offers to install, and whether it is a pre-release.
    fn offer(&self) -> Option<(&Release, bool)> {
        match self.versions() {
            Versions::Newer { stable: Some(s), .. } => Some((s, false)),
            Versions::Newer { newest, .. } | Versions::Unknown(newest) => Some((newest, newest.prerelease)),
            _ => None,
        }
    }

    fn version_state(&self) -> (Tone, String) {
        let card = self.gpu.map_or("this graphics card", Gpu::label);
        match self.versions() {
            Versions::Loading => (Tone::Quiet, "Checking GitHub".into()),
            Versions::Failed => (Tone::Bad, "GitHub and git.larpcity.xyz unreachable".into()),
            Versions::None if self.gpu.is_none() => (Tone::Warn, "Graphics card not detected".into()),
            Versions::None => (Tone::Warn, format!("No releases for {card}")),
            Versions::Current => (Tone::Good, "Up to date".into()),
            Versions::Unknown(_) => (Tone::Warn, "Unknown version".into()),
            Versions::Newer { stable: Some(s), .. } => (Tone::Good, format!("{} available", s.tag_name)),
            Versions::Newer { newest, .. } => (Tone::Warn, format!("{} test build", newest.tag_name)),
        }
    }

    fn nv_state(&self) -> (Tone, &'static str) {
        self.nv_tone(&self.nv, true)
    }

    fn fg_state(&self) -> (Tone, &'static str) {
        match (&self.mfg, &self.fg) {
            (_, Some(f)) if f.launch == Launch::Unknown => (Tone::Bad, "Unknown launcher"),
            (None, _) => (Tone::Quiet, "Checking"),
            (Some(m), _) if m.ready() => (Tone::Good, "Ready"),
            (Some(_), _) => (Tone::Warn, "Needs setup"),
        }
    }

    fn detected_gen(&self) -> Option<Gen> {
        Some(framegen::generation(&self.adapters)).filter(|g| *g != Gen::Unknown)
    }

    /// The generation the page sets up for: the player's pick, else the detected one.
    fn gen(&self) -> Gen {
        self.gen_override.or(self.detected_gen()).unwrap_or(Gen::Other)
    }

    fn game_state(&self) -> (Tone, &'static str) {
        if self.game.1 {
            (Tone::Good, "Found")
        } else {
            (Tone::Bad, "Not set")
        }
    }

    fn run(&mut self, a: Action) {
        match a {
            Action::Tab(t) => {
                self.tab = t;
                self.setup = false;
            }
            Action::Setup => self.setup = true,
            Action::SetupKerosene(on) => self.setup_kerosene = on,
            Action::PickGame => {
                let Some(d) = pick_folder() else { return };
                let Some(game) = setup::game_in(&d) else {
                    self.log(Level::Error, format!("No {} in {} or the folders in it.", install::GAME_EXE, d.display()));
                    return;
                };
                if let Err(e) = setup::remember(&game) {
                    self.log(Level::Warn, format!("The game folder is only kept until VI Tools closes: {e}"));
                }
                self.log(Level::Ok, format!("Game files: {}", game.display()));
                self.game_files = Some(game);
                self.load_covers();
            }
            Action::SetupInstall(kind, build) => {
                let Some(game) = self.game_files.clone() else { return };
                let zip = if kind.discontinued() {
                    let Some(z) = pick_zip() else { return };
                    Some(z)
                } else {
                    None
                };
                let dir = self.use_builds_dir();
                let kerosene = self.kerosene_newest().filter(|_| self.setup_kerosene).cloned();
                self.busy = Some(format!("{} {}", if build { "Building" } else { "Installing" }, kind.name()));
                self.w.spawn("Setup", move |w| setup::install(kind, build, &dir, &game, zip.as_deref(), kerosene.as_ref(), w));
            }
            Action::CheckAll => {
                self.check_tools();
                self.check_all();
                self.check_releases();
            }
            Action::CheckReleases => self.check_releases(),
            Action::Select(t) => self.sel = Some(t),
            Action::SetGpu(g) => {
                self.gpu = Some(g);
                self.sel = None;
                self.preselect();
            }
            Action::Full(f) => self.full = f,
            Action::AskInstall => self.confirm = true,
            Action::QuickInstall(tag) => {
                self.sel = Some(tag);
                if let Some(root) = &self.root {
                    self.full = install::full_by_default(root);
                }
                let g = self.gpu.unwrap_or(Gpu::Nvidia);
                if let Some(r) = self.list().into_iter().find(|r| Some(&r.tag_name) == self.sel.as_ref()) {
                    if install::asset(r, g, false).is_none() {
                        self.full = true;
                    } else if install::asset(r, g, true).is_none() {
                        self.full = false;
                    }
                }
                self.confirm = true;
            }
            Action::CancelInstall => self.confirm = false,
            Action::CancelDownload => self.w.cancel(),
            Action::Install => {
                self.confirm = false;
                let (Some(root), Some(rs), Some(g), Some(tag)) = (self.root.clone(), self.releases.clone(), self.gpu, self.sel.clone()) else { return };
                let installed = self.installed.clone();
                let full = self.full;
                self.busy = Some(format!("Installing {tag}"));
                self.w.spawn("Install", move |w| {
                    let rel = rs.iter().find(|r| r.tag_name == tag).ok_or("release not found")?;
                    install::install(&root, &rs, rel, g, installed.as_deref(), full, w)
                });
            }
            Action::Answer(take_new) => {
                if let Some(q) = self.question.take() {
                    let _ = q.reply.send(take_new);
                }
            }
            Action::Start(name, dir, s) => match s.run(&dir) {
                Ok(()) => self.log(Level::Ok, format!("{name}: started {}", s.program().display())),
                Err(e) => self.log(Level::Error, format!("{name}: could not start {}: {e}", s.program().display())),
            },
            Action::BuildShortcut(i) => {
                let Some(b) = self.view(i).map(|v| v.b.clone()) else { return };
                self.w.spawn("Shortcut", move |_| builds::shortcut(&b));
            }
            Action::AskUninstall(i) => {
                let Some(b) = self.view(i).map(|v| v.b.clone()) else { return };
                let all: Vec<Build> = self.builds.iter().map(|v| v.b.clone()).collect();
                match builds::leftovers(&b, &all) {
                    Ok(l) => self.ask = Some(Ask::Uninstall(b, l)),
                    Err(e) => {
                        self.log(Level::Error, format!("Uninstall: {e}"));
                        self.log_open = true;
                    }
                }
            }
            Action::OpenFolder(d) => {
                let _ = std::process::Command::new("explorer.exe").arg(d).spawn();
            }
            Action::AddOpen(open) => self.add = open.then(Default::default),
            Action::AddGo => {
                let Some((link, name)) = self.add.take() else { return };
                let dir = self.use_builds_dir();
                self.busy = Some(format!("Adding {}", link.trim()));
                self.w.spawn("Add build", move |w| builds::add(&dir, &name, &link, w));
            }
            Action::Ask(a) => {
                if let Some(Ask::Install(i, tag)) = &a {
                    // larp-more-better wants a new folder when its minor version changes (0.6 to 0.7).
                    let minor = |v: &str| v.trim_start_matches('v').split('.').take(2).collect::<Vec<_>>().join(".");
                    self.fresh = self.view(*i).is_some_and(|v| v.b.kind == Kind::LarpMoreBetter && v.installed.as_deref().is_some_and(|x| minor(x) != minor(tag)));
                }
                self.build = false;
                self.ask = a;
            }
            Action::StartMenu => match install::add_to_start_menu() {
                Ok(s) => {
                    self.in_start_menu = true;
                    self.log(Level::Ok, s);
                }
                Err(e) => self.log(Level::Error, format!("Start menu: {e}")),
            },
            Action::AskBuild(i, tag) => {
                self.build = true;
                self.ask = Some(Ask::Install(i, tag));
            }
            Action::SetBuild(on) => self.build = on,
            Action::SetFresh(f) => self.fresh = f,
            Action::Confirmed => match self.ask.take() {
                Some(Ask::Install(i, tag)) => {
                    let Some(v) = self.view(i) else { return };
                    let Some(Ok((_, list))) = &v.releases else { return };
                    let (b, list) = (v.b.clone(), list.clone());
                    let fresh = self.fresh && b.kind == Kind::LarpMoreBetter;
                    let unsigned = self.unsigned(i, &tag);
                    let build = !unsigned && self.build && self.lacking(b.kind).is_some_and(|m| m.is_empty());
                    self.busy = Some(format!("{} {} {tag}", if build { "Building" } else { "Installing" }, b.name()));
                    self.w.spawn(&format!("{} install", b.name()), move |w| {
                        let rel = list.iter().find(|r| r.tag_name == tag).ok_or("release not found")?;
                        if build {
                            source::install(&b, rel, w)
                        } else if unsigned {
                            builds::install_unsigned(&b, rel, w)
                        } else if fresh {
                            builds::install_fresh(&b, rel, w)
                        } else {
                            builds::install(&b, rel, w)
                        }
                    });
                }
                Some(Ask::RollBack(i)) => {
                    let Some(b) = self.view(i).map(|v| v.b.clone()) else { return };
                    self.busy = Some(format!("Rolling back {}", b.name()));
                    self.w.spawn("Roll back", move |w| builds::roll_back(&b, w));
                }
                Some(Ask::Kerosene(at)) => {
                    let Some(rel) = self.kerosene_newest().cloned() else { return };
                    let targets: Vec<mods::Target> = at.iter().filter_map(|&i| self.view(i)).filter_map(|v| self.kerosene_at.iter().find(|t| t.build == v.b).cloned()).collect();
                    self.busy = Some(format!("Installing {} {}", mods::NAME, rel.tag_name));
                    self.w.spawn(mods::NAME, move |w| mods::install(&rel, &targets, w));
                }
                Some(Ask::Clean(i)) => {
                    let Some((b, Some(d))) = self.view(i).map(|v| (v.b.clone(), v.disk.clone())) else { return };
                    self.busy = Some(format!("Cleaning up {}", b.name()));
                    self.w.spawn("Clean up", move |_| builds::clean(&b, &d));
                }
                Some(Ask::SwitchBack(i)) => {
                    let Some(b) = self.view(i).map(|v| v.b.clone()) else { return };
                    self.busy = Some(format!("Switching {} back", b.name()));
                    self.w.spawn("Switch back", move |_| builds::switch_back(&b));
                }
                Some(Ask::Uninstall(b, l)) => {
                    self.busy = Some(format!("Uninstalling {}", b.name()));
                    self.w.spawn("Uninstall", move |_| builds::uninstall(&b, &l));
                }
                Some(Ask::UpdateAll) => {
                    let jobs = self.update_all();
                    self.busy = Some("Updating everything".into());
                    self.w.spawn("Update all", move |w| {
                        let (mut done, mut failed) = (Vec::new(), Vec::new());
                        for (line, job) in jobs {
                            if w.cancelled() {
                                failed.push(line);
                                continue;
                            }
                            w.log(format!("Update all: {line}"));
                            match job(w) {
                                Ok(s) => {
                                    w.log(format!("{line}: {s}"));
                                    done.push(line);
                                }
                                Err(e) => {
                                    w.log(format!("{line}: {e}"));
                                    failed.push(line);
                                }
                            }
                        }
                        if w.cancelled() {
                            return Err(format!("{} updated, then cancelled. Not updated: {}", done.len(), failed.join("; ")).into());
                        }
                        match failed.is_empty() {
                            true => Ok(format!("{} updated", done.len())),
                            false => Err(format!("{} updated, failed: {}", done.len(), failed.join("; ")).into()),
                        }
                    });
                }
                Some(Ask::Saves(i)) => {
                    let Some(from) = self.saves.get(i).cloned() else { return };
                    let to = self.saves.clone();
                    self.busy = Some("Copying saves".into());
                    self.w.spawn("Saves", move |w| saves::sync(&from, &to, w));
                }
                Some(Ask::Restore(i)) => {
                    let Some(s) = self.saves.get(i).cloned() else { return };
                    let Some(b) = s.backups.first().cloned() else { return };
                    self.busy = Some("Restoring saves".into());
                    self.w.spawn("Saves", move |_| saves::restore(&s, &b));
                }
                None => {}
            },
            Action::Nv(t, c) => {
                self.busy = Some("Writing the NVIDIA profile".into());
                self.log(Level::Info, format!("Writing the NVIDIA profile of {} (Windows may ask for administrator rights) ...", t.exes.join(" and ")));
                let when = if self_target().is_some_and(|(_, s)| s == t) { "when VI Tools starts again" } else { "from the next game start" };
                self.w.spawn("NVIDIA profile", move |w| {
                    for l in nv::apply_or_elevate(c, &t)? {
                        w.log(l);
                    }
                    Ok(format!("saved. It applies {when}."))
                });
            }
            Action::FgApply => {
                let Some(root) = self.root.clone() else { return };
                self.busy = Some("Switching to Streamline".into());
                self.w.spawn("Frame generation", move |w| fgfix::apply(&root, w));
            }
            Action::SetGen(g) => {
                self.gen_override = if Some(g) == self.detected_gen() { None } else { Some(g) };
                if !g.multipliers().contains(&self.mult) {
                    self.mult = 2;
                }
                self.check_all();
            }
            Action::SetMult(m) => {
                self.mult = m;
                self.mult_chosen = true;
            }
            Action::FgSetup => {
                let Some(root) = self.root.clone() else { return };
                let (gen, mult) = (self.gen(), self.mult);
                self.busy = Some(format!("Setting up frame generation ({}, {mult}x)", gen.label()));
                self.w.spawn("Frame generation", move |w| framegen::setup(&root, gen, mult, w));
            }
            Action::FgRemove => {
                let Some(root) = self.root.clone() else { return };
                self.busy = Some("Removing OptiScaler and MFG Unlocker".into());
                self.w.spawn("Frame generation", move |_| framegen::remove(&root));
            }
            Action::FgRevert => {
                let Some(root) = self.root.clone() else { return };
                self.busy = Some("Switching to NGX".into());
                self.w.spawn("Frame generation", move |_| fgfix::revert(&root));
            }
            Action::SaveGameDir => {
                let Some(root) = self.root.clone() else { return };
                match install::set_game_dir(&root, &self.game_input) {
                    Ok(d) => self.log(Level::Ok, format!("Game folder set: {d}")),
                    Err(e) => self.log(Level::Error, e.to_string()),
                }
                self.game = install::game_dir(&root);
            }
            Action::SetPrompts(v) => {
                let Some(root) = self.root.clone() else { return };
                match fgfix::set_var(&root, "LARP_PROMPTS", Some(v)) {
                    Ok(_) => self.log(Level::Ok, format!("Button icons: LARP_PROMPTS = {v}, from the next game start.")),
                    Err(e) => self.log(Level::Error, format!("Button icons: {e}")),
                }
                self.check_all();
            }
            Action::DlcSetup => {
                let Some(root) = self.root.clone() else { return };
                self.busy = Some("Setting up add-ons".into());
                self.w.spawn("Add-ons", move |w| dlc::setup(&root, w));
            }
            Action::DlcRemove => {
                let Some(root) = self.root.clone() else { return };
                self.busy = Some("Removing the add-on loader".into());
                self.w.spawn("Add-ons", move |_| dlc::remove(&root));
            }
            Action::LmbDlcSetup(i) => {
                let Some(dir) = self.view(i).map(|v| v.b.dir.clone()) else { return };
                self.busy = Some("Setting up add-ons".into());
                self.w.spawn("Add-ons", move |w| dlc::lmb_setup(&dir, w));
            }
            Action::LmbDlcRemove(i) => {
                let Some(dir) = self.view(i).map(|v| v.b.dir.clone()) else { return };
                self.busy = Some("Removing the add-on plugin".into());
                self.w.spawn("Add-ons", move |_| dlc::lmb_remove(&dir));
            }
            Action::PickGameDir => {
                if let Some(d) = pick_folder() {
                    self.game_input = d.display().to_string();
                }
            }
            Action::Shortcut => {
                let Some(root) = self.root.clone() else { return };
                self.w.spawn("Shortcuts", move |_| install::shortcuts(&root));
            }
            Action::PickRoot => {
                if let Some(d) = pick_folder() {
                    self.root_input = d.display().to_string();
                    self.run(Action::UseRoot);
                }
            }
            Action::UseRoot => {
                let d = PathBuf::from(self.root_input.trim().trim_matches('"'));
                if builds::scan(std::slice::from_ref(&d)).is_empty() {
                    self.log(Level::Error, format!("No build in {} or the folders in it.", d.display()));
                } else {
                    self.bases.insert(0, d);
                    self.rescan();
                }
            }
            Action::ToggleLog => self.log_open = !self.log_open,
            Action::CheckSelf => {
                if let SelfCheck::Available(_) = self.self_check {
                    // The pill reopens the dialog that "Later" closed.
                    if self.self_update.is_none() {
                        self.check_self(true);
                    }
                } else {
                    self.check_self(true);
                }
            }
            Action::SelfUpdateNow => self.start_self_update(),
            Action::SelfLater => self.self_update = None,
            Action::About(open) => self.about = open,
            Action::AskRollBack(open) => self.confirm_rollback = open,
            Action::RollBack => {
                self.confirm_rollback = false;
                let Some(root) = self.root.clone() else { return };
                self.busy = Some("Rolling back".into());
                self.w.spawn("Roll back", move |w| install::roll_back(&root, w));
            }
        }
    }

    // ---- sidebar ----------------------------------------------------------------------------------

    fn sidebar(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("VI Tools").font(semibold(15.0)).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.version_pill(ui, act));
        });
        ui.add_space(18.0);
        let updates = self.builds.iter().filter(|v| self.build_standing(v).0 == Tone::Warn).count();
        nav_item(ui, act, Tab::Library, "Library", !self.setup && self.tab == Tab::Library, (updates > 0).then_some(Tone::Warn), 12);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("BUILDS").font(medium(11.0)).color(FAINT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let b = ui.add_enabled(self.busy.is_none(), ghost("+ Add").small()).on_hover_text("Install another build");
                if b.clicked() {
                    act.push(Action::Setup);
                }
            });
        });
        for (i, v) in self.builds.iter().enumerate() {
            let tone = Some(self.build_standing(v).0);
            if v.b.kind != Kind::LarpCity {
                nav_item(ui, act, Tab::Build(i), v.b.name(), !self.setup && self.tab == Tab::Build(i), tone, 12);
                continue;
            }
            // LarpCity has pages of its own: shown below it while one is open.
            let tone = if [self.nv_state().0, self.fg_state().0, self.game_state().0].iter().any(|t| matches!(t, Tone::Warn | Tone::Bad)) { Some(Tone::Warn) } else { tone };
            nav_item(ui, act, Tab::Overview, v.b.name(), !self.setup && self.tab == Tab::Overview, tone, 12);
            if self.tab.larp() {
                for (t, name, tone) in [
                    (Tab::Releases, "Releases", self.version_state().0),
                    (Tab::Nvidia, "NVIDIA profile", self.nv_state().0),
                    (Tab::Framegen, "Frame generation", self.fg_state().0),
                    (Tab::Game, "Game", self.game_state().0),
                ] {
                    nav_item(ui, act, t, name, !self.setup && self.tab == t, Some(tone), 26);
                }
            }
        }
        if self.builds.is_empty() {
            ui.label(RichText::new("None found").size(12.5).color(FAINT));
        }
        nav_heading(ui, "Mods");
        nav_item(ui, act, Tab::Mods, mods::NAME, !self.setup && self.tab == Tab::Mods, Some(self.mods_tone()), 12);
        nav_heading(ui, "Data");
        let behind = self.saves.iter().any(|s| self.saves_state(s).0 == Tone::Warn);
        nav_item(ui, act, Tab::Saves, "Saves", !self.setup && self.tab == Tab::Saves, Some(if behind { Tone::Warn } else { Tone::Good }), 12);
    }

    /// The bottom of the sidebar: on LarpCity's pages its installed version and update, as OpenMouse's card.
    fn sidebar_card(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        if let (Some((_, t)), true) = (self_target(), self.self_gsync.is_some_and(|g| g != Gsync::Off)) {
            let hover = "G-SYNC makes this window flicker. Turns it off for vi-tools.exe only, in the NVIDIA driver (Windows asks for administrator rights). Applies when VI Tools starts again.";
            if ui.add_enabled(self.busy.is_none(), ghost("G-SYNC off for VI Tools")).on_hover_text(hover).clicked() {
                act.push(Action::Nv(t, Change { heap_mb: None, gsync_off: Some(true) }));
            }
        }
        if !self.in_start_menu && ui.add(ghost("Add to Start menu")).on_hover_text("Puts VI Tools into the Windows Start menu").clicked() {
            act.push(Action::StartMenu);
        }
        if !self.tab.larp() {
            if ui.add_enabled(self.busy.is_none(), ghost("Check again")).clicked() {
                act.push(Action::CheckAll);
            }
            return;
        }
        {
            Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(8).inner_margin(Margin::same(14)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.label(RichText::new("Installed").font(medium(12.0)).color(MUTED));
                ui.label(RichText::new(self.installed.as_deref().unwrap_or("none")).font(semibold(17.0)).color(TEXT));
                let (tone, text) = self.version_state();
                pill(ui, tone, &text);
                if let Some((r, pre)) = self.offer() {
                    ui.add_space(4.0);
                    let label = format!("Install {}", r.tag_name);
                    let b = if pre { secondary(label) } else { primary(label) };
                    if wide(ui, self.busy.is_none(), b).clicked() {
                        act.push(Action::QuickInstall(r.tag_name.clone()));
                    }
                }
                if let Some(r) = &self.rollback {
                    ui.add_space(2.0);
                    let b = ui.add_enabled(self.busy.is_none(), ghost(format!("Roll back to {}", r.from)));
                    if b.on_hover_text(format!("Takes the install of {} back", r.to)).clicked() {
                        act.push(Action::AskRollBack(true));
                    }
                }
                });
            });
            ui.add_space(2.0);
            if self.root.is_some() && ui.add_enabled(self.busy.is_none(), ghost("Check again")).clicked() {
                act.push(Action::CheckAll);
            }
        }
    }

    // ---- pages ----------------------------------------------------------------------------------

    fn overview(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let gpus = self.adapters.iter().map(Adapter::label).collect::<Vec<_>>().join(", ");
        page_title(ui, "LarpCity", if gpus.is_empty() { "No graphics card detected" } else { &gpus });
        if let Some((i, v)) = self.builds.iter().enumerate().find(|(_, v)| v.b.kind == Kind::LarpCity) {
            ui.horizontal(|ui| {
                self.start_buttons(ui, act, &v.b, false);
                if ui.add_enabled(self.busy.is_none(), ghost("Desktop shortcut")).on_hover_text("GTA VI.lnk on the desktop and in the Start menu").clicked() {
                    act.push(Action::Shortcut);
                }
                self.uninstall_button(ui, act, i);
                running_badge(ui, &v.running);
            });
            ui.add_space(12.0);
        }

        let width = ui.available_width();
        let cols = if width > 760.0 { 2 } else { 1 };
        let gap = 16.0;
        let card_w = (width - gap * (cols as f32 - 1.0)) / cols as f32;
        let cards: Vec<Box<dyn Fn(&mut egui::Ui, &mut Vec<Action>) + '_>> = vec![
            Box::new(|ui, act| self.card_version(ui, act)),
            Box::new(|ui, act| self.card_nvidia(ui, act)),
            Box::new(|ui, act| self.card_framegen(ui, act)),
            Box::new(|ui, act| self.card_game(ui, act)),
        ];
        for chunk in cards.chunks(cols) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for c in chunk {
                    ui.allocate_ui_with_layout(vec2(card_w, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(card_w);
                        card(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.set_min_height(150.0);
                            c(ui, act)
                        });
                    });
                }
            });
            ui.add_space(gap - 8.0);
        }
        if let Some(i) = self.builds.iter().position(|v| v.b.kind == Kind::LarpCity) {
            ui.add_space(10.0);
            self.storage(ui, act, i);
        }
        ui.add_space(4.0);
        ui.label(RichText::new("Everything is read again at start, after each action and when you come back to this window.").size(12.0).color(FAINT));
    }

    fn card_head(ui: &mut egui::Ui, title: &str, tone: Tone, state: &str) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).font(semibold(16.0)).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| pill(ui, tone, state));
        });
    }

    fn card_version(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let (tone, state) = self.version_state();
        Self::card_head(ui, "LarpCity", tone, &state);
        ui.label(RichText::new(format!("{} release", self.gpu.map_or("Unknown", Gpu::label))).size(12.5).color(MUTED));
        ui.add_space(6.0);
        let latest = self.list().first().map_or("-".to_string(), |r| r.tag_name.clone());
        rows(ui, "ov_ver", &[("Installed", self.installed.clone().unwrap_or("none".into()), TEXT), ("Newest", latest, TEXT)]);
        ui.add_space(10.0);
        match self.offer() {
            Some((r, pre)) => {
                let label = format!("Install {}", r.tag_name);
                if wide(ui, self.busy.is_none(), if pre { secondary(label) } else { primary(label) }).clicked() {
                    act.push(Action::QuickInstall(r.tag_name.clone()));
                }
            }
            None => {
                if wide(ui, true, secondary("View releases")).clicked() {
                    act.push(Action::Tab(Tab::Releases));
                }
            }
        }
    }

    fn card_nvidia(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let (tone, state) = self.nv_state();
        Self::card_head(ui, "NVIDIA profile", tone, state);
        ui.label(RichText::new("Shader heap and G-SYNC for larp.exe").size(12.5).color(MUTED));
        ui.add_space(6.0);
        let (heap, gsync) = match &self.nv {
            Some(Ok(Some(s))) => (
                s.heap_mb().map_or("driver default (512 MiB)".to_string(), |mb| format!("{mb} MiB")),
                gsync_text(s.gsync).to_string(),
            ),
            _ => ("-".into(), "-".into()),
        };
        rows(ui, "ov_nv", &[("Shader heap", heap, TEXT), ("G-SYNC", gsync, TEXT)]);
        ui.add_space(10.0);
        let b = if tone == Tone::Bad || tone == Tone::Warn { attention("Configure") } else { secondary("Configure") };
        if wide(ui, self.has_nvidia(), b).clicked() {
            act.push(Action::Tab(Tab::Nvidia));
        }
    }

    fn card_framegen(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let (tone, state) = self.fg_state();
        Self::card_head(ui, "Frame generation", tone, state);
        ui.label(RichText::new(format!("Route for {}", self.gen().label())).size(12.5).color(MUTED));
        ui.add_space(6.0);
        let mult = self.fg.as_ref().and_then(|f| f.multiplier.as_ref()).map_or("larp's default".to_string(), |m| m.0.clone());
        let backend = match self.fg.as_ref().map(|f| f.launch) {
            Some(Launch::Streamline) => "Streamline",
            Some(Launch::Ngx) => "NGX",
            _ => "-",
        };
        rows(ui, "ov_fg", &[("Multiplier", mult, TEXT), ("Backend", backend.to_string(), TEXT)]);
        ui.add_space(10.0);
        let b = if tone == Tone::Good { secondary("Configure") } else { attention("Set up") };
        if wide(ui, true, b).clicked() {
            act.push(Action::Tab(Tab::Framegen));
        }
    }

    fn card_game(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let (tone, state) = self.game_state();
        Self::card_head(ui, "Game", tone, state);
        ui.label(RichText::new(format!("Folder with {}", install::GAME_EXE)).size(12.5).color(MUTED));
        ui.add_space(6.0);
        let path = if self.game.0.is_empty() { "not set".to_string() } else { self.game.0.clone() };
        ui.label(RichText::new(path).font(mono(12.0)).color(if self.game.1 { TEXT } else { DANGER }));
        let layout = match &self.fg {
            Some(f) if f.user_ps1 => "Own launch lines: user.ps1",
            Some(_) => "Own launch lines: bin\\launch.ps1 (old layout)",
            None => "",
        };
        ui.label(RichText::new(layout).size(12.5).color(MUTED));
        let icons = self.prompts.as_ref().and_then(|(v, _)| prompts_index(v)).map_or("-", |i| PROMPTS[i].0);
        ui.label(RichText::new(format!("Button icons: {icons}")).size(12.5).color(MUTED));
        let addons = if self.dlc.done() { "on" } else if self.dlc.any() { "incomplete" } else { "off" };
        ui.label(RichText::new(format!("Add-ons: {addons}")).size(12.5).color(MUTED));
        ui.add_space(10.0);
        let b = if self.game.1 { secondary("Change") } else { attention("Set game folder") };
        if wide(ui, true, b).clicked() {
            act.push(Action::Tab(Tab::Game));
        }
    }

    fn releases(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        if self.releases.is_none() {
            page_title(ui, "Releases", "");
            if let Some(e) = &self.releases_err {
                ui.colored_label(DANGER, format!("Could not load releases: {e}"));
                if ui.add(secondary("Try again")).clicked() {
                    act.push(Action::CheckReleases);
                }
            } else {
                ui.spinner();
            }
            return;
        }
        let list = self.list();
        let inst = self.installed.as_ref().and_then(|t| list.iter().position(|r| &r.tag_name == t));
        egui::Panel::left("release_list")
            .resizable(false)
            .exact_size(280.0)
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin { left: 0, right: 16, top: 0, bottom: 0 }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Releases").font(semibold(22.0)).color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(ghost("Reload")).clicked() {
                            act.push(Action::CheckReleases);
                        }
                    });
                });
                if self.releases_from == Host::Gitea {
                    todo_note(ui, &format!("GitHub unreachable: list from {} (fallback).", Host::Gitea.domain()));
                }
                ui.add_space(4.0);
                let cur = Gpu::ALL.iter().position(|g| Some(*g) == self.gpu);
                if let Some(i) = segmented(ui, true, &["NVIDIA", "AMD", "Intel Arc"], cur) {
                    act.push(Action::SetGpu(Gpu::ALL[i]));
                }
                ui.add_space(8.0);
                egui::ScrollArea::vertical().id_salt("releases").auto_shrink([false, false]).show(ui, |ui| {
                    for (i, r) in list.iter().enumerate() {
                        let selected = self.sel.as_deref() == Some(&r.tag_name);
                        let older = inst.is_some_and(|n| i > n);
                        let fr = Frame::new()
                            .fill(if selected { SURFACE } else { Color32::TRANSPARENT })
                            .stroke(Stroke::new(1.0, if selected { BORDER_STRONG } else { Color32::TRANSPARENT }))
                            .corner_radius(7)
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&r.tag_name).font(medium(14.0)).color(if older { MUTED } else { TEXT }));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| match inst {
                                        Some(n) if i < n => pill(ui, Tone::Good, "New"),
                                        Some(n) if i == n => pill(ui, Tone::Quiet, "Installed"),
                                        _ => {}
                                    });
                                });
                                ui.horizontal(|ui| {
                                    let date = r.published_at.as_deref().map_or(String::new(), |d| d.get(..10).unwrap_or(d).to_string());
                                    ui.label(RichText::new(date).font(mono(11.5)).color(FAINT));
                                    if r.prerelease {
                                        ui.label(RichText::new("pre-release").size(11.5).color(WARNING));
                                    }
                                });
                            });
                        let resp = ui.interact(fr.response.rect, egui::Id::unique(("rel", &r.tag_name)), egui::Sense::click());
                        if resp.hovered() && !selected {
                            ui.painter().rect_filled(fr.response.rect, 7, SURFACE.gamma_multiply(0.7));
                        }
                        if resp.clicked() {
                            act.push(Action::Select(r.tag_name.clone()));
                        }
                    }
                });
            });
        egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 8, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
            let Some(r) = self.sel.as_ref().and_then(|t| list.iter().find(|r| &r.tag_name == t)) else {
                ui.add_space(40.0);
                ui.label(RichText::new("Pick a release on the left.").color(MUTED));
                return;
            };
            let g = self.gpu.unwrap_or(Gpu::Nvidia);
            let pos = list.iter().position(|x| x.tag_name == r.tag_name);
            // The action first, so the button never hides below the changelog.
            card(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&r.tag_name).font(semibold(22.0)).color(TEXT));
                    if r.prerelease {
                        pill(ui, Tone::Warn, "Pre-release");
                    }
                    match (inst, pos) {
                        (Some(n), Some(p)) if p < n => pill(ui, Tone::Good, "Newer"),
                        (Some(n), Some(p)) if p == n => pill(ui, Tone::Quiet, "Installed"),
                        (Some(_), Some(_)) => pill(ui, Tone::Warn, "Older: downgrade"),
                        _ => {}
                    }
                });
                let date = r.published_at.as_deref().map_or(String::new(), |d| d.get(..10).unwrap_or(d).to_string());
                let title = r.name.as_deref().unwrap_or("").trim();
                ui.label(RichText::new(if title.is_empty() || title == r.tag_name { date } else { format!("{title}, {date}") }).color(MUTED));
                ui.add_space(10.0);
                let up = install::asset(r, g, false);
                let full = install::asset(r, g, true);
                let older = matches!((inst, pos), (Some(n), Some(p)) if p > n);
                // Going back takes the full package: see install::install.
                let use_full = ((self.full || older) && full.is_some()) || up.is_none();
                ui.horizontal(|ui| {
                    let mut names: Vec<String> = Vec::new();
                    if let Some(a) = up {
                        names.push(format!("Update  {:.0} MB", a.size as f64 / 1e6));
                    }
                    if let Some(a) = full {
                        names.push(format!("Full  {:.0} MB", a.size as f64 / 1e6));
                    }
                    let opts: Vec<&str> = names.iter().map(String::as_str).collect();
                    let sel = if use_full { opts.len() - 1 } else { 0 };
                    if let Some(i) = segmented(ui, !(older && full.is_some()), &opts, Some(sel)) {
                        act.push(Action::Full(up.is_none() || i == 1));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let newer = matches!((inst, pos), (Some(n), Some(p)) if p < n);
                        let label = format!("Install {}", r.tag_name);
                        let b = if newer && !r.prerelease { primary(label) } else { secondary(label) };
                        if ui.add_enabled(self.busy.is_none() && (up.is_some() || full.is_some()), b).clicked() {
                            act.push(Action::Full(use_full));
                            act.push(Action::AskInstall);
                        }
                        ui.hyperlink_to(RichText::new("Release page").color(MUTED), format!("https://{}/{}/releases/tag/{}", self.releases_from.domain(), install::REPO, r.tag_name));
                    });
                });
                ui.label(
                    RichText::new(if older && full.is_some() {
                        "Going back always takes the full package, so no file of the newer version stays behind."
                    } else if use_full {
                        "Everything, including bin\\dlss, bin\\fsr and bin\\D3D12."
                    } else {
                        "Only the files that changed."
                    })
                        .size(12.0)
                        .color(FAINT),
                );
            });
            ui.add_space(14.0);
            section(ui, "Changes");
            egui::ScrollArea::vertical().id_salt("notes").auto_shrink([false, false]).show(ui, |ui| {
                notes(ui, r.body.as_deref().unwrap_or(""));
            });
        });
    }

    fn nvidia(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        page_title(ui, "NVIDIA profile", "A bigger shader heap prevents crash 0x887A0005. Set the same way as larp.exe nv-profile.");
        self.nv_controls(ui, act, &Build::fixed(Kind::LarpCity, self.root.clone().unwrap_or_default()), &self.nv);
    }

    /// The builds other than `kind` that run a program of the same name: the driver gives them one profile.
    fn sharing(&self, b: &Build) -> Vec<String> {
        let mine: Vec<String> = b.nv().exes.iter().map(|e| e.to_ascii_lowercase()).collect();
        let mut v: Vec<String> = self.builds.iter().filter(|o| o.b.dir != b.dir && o.b.nv().exes.iter().any(|e| mine.contains(&e.to_ascii_lowercase()))).map(|o| o.b.name().to_string()).collect();
        v.dedup();
        v
    }

    /// The state of a build's NVIDIA profile; the heap of Kelvaroq and Coroq is their launcher's business.
    fn nv_tone(&self, nv: &Option<Result<Option<nv::Status>, String>>, sets_heap: bool) -> (Tone, &'static str) {
        if !self.has_nvidia() {
            return (Tone::Quiet, "No NVIDIA card");
        }
        match nv {
            None => (Tone::Quiet, "Checking"),
            Some(Err(_)) => (Tone::Bad, "Unreadable"),
            Some(Ok(None)) => (Tone::Quiet, "No NVIDIA driver"),
            Some(Ok(Some(_))) if !sets_heap => (Tone::Good, "Read"),
            Some(Ok(Some(s))) if s.heap_mb() >= Some(self.nv_mb) => (Tone::Good, "Set up"),
            Some(Ok(Some(s))) if s.heap_ok() => (Tone::Warn, "Heap below recommended"),
            Some(Ok(Some(_))) => (Tone::Bad, "Shader heap not set"),
        }
    }

    /// The profile card, the shader heap and G-SYNC for the programs of `kind`.
    fn nv_controls(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, b: &Build, nv: &Option<Result<Option<nv::Status>, String>>) {
        if !self.has_nvidia() {
            ui.label(RichText::new("No NVIDIA card detected: nothing to set here.").color(MUTED));
            return;
        }
        let target = b.nv();
        if target.exes.is_empty() {
            ui.label(RichText::new("No program (.exe) in this folder or its bin folder yet.").color(MUTED));
            return;
        }
        let kind = b.kind;
        let sets_heap = kind.sets_heap();
        let rec = self.nv_mb;
        let status = match nv {
            Some(Ok(Some(s))) => Some(s),
            _ => None,
        };
        let idle = self.busy.is_none() && status.is_some();
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            let (tone, state) = self.nv_tone(nv, sets_heap);
            ui.horizontal(|ui| {
                ui.label(RichText::new(target.exes.join(", ")).font(semibold(16.0)).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| pill(ui, tone, state));
            });
            ui.add_space(6.0);
            match (nv, status) {
                (Some(Err(e)), _) => {
                    ui.colored_label(DANGER, e);
                }
                (Some(Ok(None)), _) => {
                    ui.label(RichText::new("No NVIDIA driver found.").color(MUTED));
                }
                (_, Some(s)) => {
                    let profile = match &s.profile {
                        Some(p) => (p.clone(), TEXT),
                        None if s.ours_exists => (format!("in no profile (\"{}\" exists)", target.profile), DANGER),
                        None => ("in no profile".to_string(), if sets_heap { DANGER } else { MUTED }),
                    };
                    let heap = match s.heap_mb() {
                        Some(mb) if mb >= rec || !sets_heap => (format!("{mb} MiB"), TEXT),
                        Some(mb) if s.heap_ok() => (format!("{mb} MiB (recommended: {rec} MiB)"), WARNING),
                        Some(mb) => (format!("{mb} MiB (too small)"), DANGER),
                        None => ("driver default, 512 MiB".to_string(), if sets_heap { DANGER } else { MUTED }),
                    };
                    rows(ui, &format!("nv_rows_{}", target.exe()), &[("Profile", profile.0, profile.1), ("Shader heap", heap.0, heap.1), ("G-SYNC", gsync_text(s.gsync).to_string(), TEXT)]);
                }
                _ => {
                    ui.spinner();
                }
            }
            let shared = self.sharing(b);
            if !shared.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{} also runs a {}: the driver tells programs apart by file name only, so changes here apply to it too.", shared.join(" and "), target.exe())).size(12.0).color(FAINT));
            }
        });
        ui.add_space(18.0);
        section(ui, "Shader heap");
        if sets_heap {
            ui.label(RichText::new(format!("{rec} MiB is recommended for this card (2048 MiB from 12 GB of VRAM, 1024 MiB below).")).color(MUTED));
            let cur = status.and_then(|s| s.heap_mb()).and_then(|mb| nv::SIZES_MB.iter().position(|&x| x == mb));
            let labels: Vec<String> = nv::SIZES_MB.iter().map(|mb| format!("{mb} MiB")).collect();
            let opts: Vec<&str> = labels.iter().map(String::as_str).collect();
            let rec_i = nv::SIZES_MB.iter().position(|&x| x == rec);
            if let Some(i) = segmented_rec(ui, idle, &opts, cur, rec_i) {
                act.push(Action::Nv(target.clone(), Change { heap_mb: Some(nv::SIZES_MB[i]), gsync_off: None }));
            }
            if cur != rec_i && status.is_some() {
                todo_note(ui, &format!("Not set yet: click the orange {rec} MiB button."));
            }
        } else {
            ui.label(RichText::new(format!("{}'s launcher sets the heap of its profile itself and checks it before each game (in its Settings).", kind.name())).color(MUTED));
        }
        ui.add_space(14.0);
        section(ui, &format!("G-SYNC for {}", target.exes.join(" and ")));
        ui.label(RichText::new("On leaves it to the driver's global setting. Off writes it into the program's profile.").color(MUTED));
        let off = status.is_some_and(|s| s.gsync == Gsync::Off);
        if let Some(i) = segmented(ui, idle, &["On", "Off"], status.map(|_| usize::from(off))) {
            act.push(Action::Nv(target.clone(), Change { heap_mb: None, gsync_off: Some(i == 1) }));
        }
        if !sets_heap {
            ui.label(RichText::new(format!("{}'s launcher removes G-SYNC off when it writes its profile again (Apply now, Repair): then set it here again.", kind.name())).size(12.0).color(WARNING));
        }
        ui.add_space(16.0);
        if let Some(s) = status {
            let v = |x: Option<u32>| x.map_or("unset".to_string(), |v| v.to_string());
            ui.label(
                RichText::new(format!(
                    "0x001ABC0F = {}    VRR_MODE 0x1194F158 = {}    VRR_APP_OVERRIDE 0x10A879CF = {}",
                    s.heap.map_or("unset".into(), |b| format!("0x{b:08X}")),
                    v(s.vrr.0),
                    v(s.vrr.1)
                ))
                .font(mono(11.5))
                .color(FAINT),
            );
        }
        ui.label(RichText::new("Changes need administrator rights; Windows asks once per change. Check again after an NVIDIA driver update.").size(12.0).color(FAINT));
    }

    fn framegen(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        page_title(ui, "Frame generation", "Set up for the card in this PC, the way LarpCity's FRAME-GENERATION.md describes it.");
        let gen = self.gen();
        let idle = self.busy.is_none();
        let card_name = self.adapters.iter().filter(|a| a.vendor == gpu::NVIDIA).max_by_key(|a| a.vram).or(self.adapters.first()).map_or("No graphics card detected".to_string(), |a| a.name.clone());
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            let (tone, state) = self.fg_state();
            ui.horizontal(|ui| {
                ui.label(RichText::new(&card_name).font(semibold(16.0)).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| pill(ui, tone, state));
            });
            ui.label(RichText::new(route_text(gen)).color(MUTED));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Card").color(MUTED));
                ui.add_space(14.0);
                let names: Vec<String> = Gen::CHOICES
                    .iter()
                    .map(|g| if Some(*g) == self.detected_gen() { format!("{} (detected)", g.label()) } else { g.label().to_string() })
                    .collect();
                let opts: Vec<&str> = names.iter().map(String::as_str).collect();
                if let Some(i) = segmented(ui, idle, &opts, Gen::CHOICES.iter().position(|g| *g == gen)) {
                    act.push(Action::SetGen(Gen::CHOICES[i]));
                }
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Frames").color(MUTED));
                ui.add_space(4.0);
                let mults = gen.multipliers();
                let names: Vec<String> = mults.iter().map(|m| format!("{m}x")).collect();
                let opts: Vec<&str> = names.iter().map(String::as_str).collect();
                if let Some(i) = segmented(ui, idle, &opts, mults.iter().position(|m| *m == self.mult)) {
                    act.push(Action::SetMult(mults[i]));
                }
            });
            // Set up installs MFG Unlocker at 2x too; say so here, not only once 3x is picked.
            if self.mult == 2 && matches!(gen, Gen::Rtx40 | Gen::Rtx2030) {
                let text = "MFG Unlocker is installed at 2x too (recommended): then 3x and more work straight from the F10 menu.";
                if self.mfg.as_ref().is_some_and(|m| m.ready()) {
                    ui.label(RichText::new(text).size(12.5).color(MUTED));
                } else {
                    todo_note(ui, text);
                }
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let ready = self.mfg.as_ref().is_some_and(|m| m.ready());
                let label = if ready { format!("Apply {}x again", self.mult) } else { format!("Set up for {}x", self.mult) };
                let b = if ready { secondary(label) } else { attention(label) };
                if ui.add_enabled(idle && self.root.is_some(), b).clicked() {
                    act.push(Action::FgSetup);
                }
                if matches!(gen, Gen::Rtx2030 | Gen::Rtx40) && self.mfg.as_ref().is_some_and(|m| !m.installed.is_empty()) && ui.add_enabled(idle, secondary("Remove")).clicked() {
                    act.push(Action::FgRemove);
                }
            });
            ui.label(RichText::new(setup_note(gen)).size(12.0).color(FAINT));
        });

        ui.add_space(18.0);
        section(ui, "What this card needs");
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            match &self.mfg {
                None => {
                    ui.spinner();
                }
                Some(m) => {
                    egui::Grid::new("needs").num_columns(3).spacing([20.0, 9.0]).show(ui, |ui| {
                        for n in &m.needs {
                            ui.label(RichText::new(&n.what).color(TEXT));
                            pill(ui, if n.ok { Tone::Good } else { Tone::Warn }, if n.ok { "OK" } else { "Missing" });
                            ui.label(RichText::new(&n.detail).font(mono(11.5)).color(FAINT));
                            ui.end_row();
                        }
                    });
                    if !m.has_settings {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Start the game once so larp writes its settings; then the F10 values can be set here.").size(12.0).color(WARNING));
                    }
                }
            }
        });

        // Pacing: on RTX 40 and 50 the backend is a choice; on RTX 20/30 the route needs Streamline.
        if matches!(gen, Gen::Rtx50 | Gen::Rtx40) {
            if let Some(f) = &self.fg {
                ui.add_space(18.0);
                section(ui, "Pacing backend");
                card(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("larp's own NGX path judders from 3x on some cards (larpcity/larp#3757). NVIDIA Streamline paces the frames itself.").color(MUTED));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let sel = match f.launch {
                            Launch::Ngx => Some(0),
                            Launch::Streamline => Some(1),
                            Launch::Unknown => None,
                        };
                        if let Some(i) = segmented(ui, idle && f.launch != Launch::Unknown, &["NGX", "Streamline"], sel) {
                            act.push(if i == 1 { Action::FgApply } else { Action::FgRevert });
                        }
                        ui.label(RichText::new(format!("set in {}", f.source.label())).color(FAINT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if f.launch == Launch::Streamline && !f.done() {
                                if ui.add_enabled(idle, attention("Download missing files")).clicked() {
                                    act.push(Action::FgApply);
                                }
                            } else if f.launch == Launch::Streamline && ui.add_enabled(idle, secondary("Verify files")).clicked() {
                                act.push(Action::FgApply);
                            }
                        });
                    });
                    if f.launch == Launch::Streamline {
                        ui.add_space(8.0);
                        egui::Grid::new("fg_files").num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
                            for (name, st) in &f.files {
                                ui.label(RichText::new(*name).font(mono(12.0)).color(TEXT));
                                let tone = match st {
                                    FileState::Ok | FileState::OtherSigned => Tone::Good,
                                    FileState::Outdated => Tone::Warn,
                                    FileState::Bad | FileState::Missing => Tone::Bad,
                                };
                                pill(ui, tone, st.label());
                                ui.end_row();
                            }
                        });
                    }
                });
            }
        }
    }

    fn game_tab(&mut self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        page_title(ui, "Game", "Game folder, button icons, add-ons and shortcuts.");
        let (tone, state) = self.game_state();
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Game folder").font(semibold(16.0)).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| pill(ui, tone, state));
            });
            ui.label(RichText::new(format!("The folder with {}, kept in game-dir.txt.", install::GAME_EXE)).color(MUTED));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 190.0).max(240.0);
                ui.add(egui::TextEdit::singleline(&mut self.game_input).font(mono(12.5)).desired_width(w).margin(Margin::symmetric(10, 7)));
                if cfg!(windows) && ui.add(secondary("Browse")).clicked() {
                    act.push(Action::PickGameDir);
                }
                if ui.add(primary("Save")).clicked() {
                    act.push(Action::SaveGameDir);
                }
            });
        });
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Button icons").font(semibold(16.0)).color(TEXT));
            ui.label(RichText::new("Which buttons the game shows. Auto follows the controller connected; PC shows keyboard keys.").color(MUTED));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let names = PROMPTS.map(|p| p.0);
                let cur = self.prompts.as_ref().and_then(|(v, _)| prompts_index(v));
                if let Some(i) = segmented(ui, self.busy.is_none(), &names, cur) {
                    act.push(Action::SetPrompts(PROMPTS[i].1));
                }
                if let Some((_, src)) = &self.prompts {
                    ui.label(RichText::new(format!("set in {}", src.label())).color(FAINT));
                }
            });
            ui.label(RichText::new("Written as LARP_PROMPTS to user.ps1 (bin\\launch.ps1 in the old layout). Takes effect at the next game start.").size(12.0).color(FAINT));
        });
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            let d = &self.dlc;
            let (tone, state) = if d.done() { (Tone::Good, "On") } else if d.any() { (Tone::Warn, "Incomplete") } else { (Tone::Quiet, "Off") };
            ui.horizontal(|ui| {
                ui.label(RichText::new("Add-ons").font(semibold(16.0)).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| pill(ui, tone, state));
            });
            ui.label(RichText::new("larp's offline store reports every add-on as not owned. larp-mod-loader makes it report the game's add-ons as owned, without touching larp.exe.").color(MUTED));
            ui.add_space(6.0);
            let yes = |b: bool| if b { "OK" } else { "missing" };
            rows(ui, "dlc", &[
                (&format!("Loader {} (bin\\xinput1_4.dll)", dlc::VERSION), yes(d.loader).into(), if d.loader { SUCCESS } else { MUTED }),
                ("Plugin (mods\\xstore-durables.dll)", yes(d.plugin).into(), if d.plugin { SUCCESS } else { MUTED }),
                ("durables.txt", if d.ids { dlc::NAMES.join(", ") } else { "missing".into() }, if d.ids { SUCCESS } else { MUTED }),
                ("Last game start", d.valid.map_or("no log yet".into(), |n| format!("{n} add-on checks answered as owned")), if d.valid.unwrap_or(0) > 0 { SUCCESS } else { MUTED }),
            ]);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let free = self.busy.is_none();
                if ui.add_enabled(free && !d.done(), primary("Set up")).clicked() {
                    act.push(Action::DlcSetup);
                }
                if ui.add_enabled(free && d.any(), secondary("Remove")).clicked() {
                    act.push(Action::DlcRemove);
                }
            });
            ui.label(RichText::new("Downloads larp-mod-loader from GitHub (github.com/Koscheiles/larp-mod-loader), checked against a pinned SHA-256. Only for add-ons you own.").size(12.0).color(FAINT));
        });
        if cfg!(windows) {
            ui.add_space(12.0);
            card(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Shortcuts").font(semibold(16.0)).color(TEXT));
                        ui.label(RichText::new("\"GTA VI\" on your desktop and in the Start menu starts the game through bin\\launch.ps1. Its icon is gta6.ico in the Larp folder, made from the game's own logo if there is none.").color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(secondary("Add shortcuts")).clicked() {
                            act.push(Action::Shortcut);
                        }
                    });
                });
            });
        }
    }

    /// Where an added build goes (setup::builds_dir).
    fn builds_dir(&self) -> PathBuf {
        let found: Vec<Build> = self.builds.iter().map(|v| v.b.clone()).collect();
        setup::builds_dir(&self.bases, &found, self.game_files.as_deref())
    }

    /// `builds_dir` for an install: searched from now on, also after a restart.
    fn use_builds_dir(&mut self) -> PathBuf {
        if let Some(Err(e)) = self.game_files.as_deref().map(setup::remember) {
            self.log(Level::Warn, format!("The game folder could not be remembered: {e}"));
        }
        let dir = self.builds_dir();
        self.bases.extend(dir.parent().map(Path::to_path_buf).filter(|d| !self.bases.contains(d)));
        dir
    }

    /// The dialog behind the "+" of the sidebar: a repository link and a name.
    fn add_dialog(&mut self, ctx: &egui::Context, act: &mut Vec<Action>) {
        let dir = self.builds_dir();
        let Some((link, name)) = &mut self.add else { return };
        let frame = Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(10).inner_margin(Margin::same(22));
        let m = egui::Modal::new(egui::Id::unique("add_build")).backdrop_color(Color32::from_black_alpha(170)).frame(frame).show(ctx, |ui| {
            ui.set_width(500.0);
            ui.label(RichText::new("Add a build").font(semibold(16.0)).color(TEXT));
            ui.label(RichText::new("Paste the link of its repository on GitHub, or on a Gitea or Forgejo server. VI Tools downloads its newest release with a Windows zip and keeps it up to date like the others.").color(MUTED));
            ui.add_space(10.0);
            ui.label(RichText::new("Repository").font(medium(12.0)).color(MUTED));
            let l = ui.add(egui::TextEdit::singleline(link).font(mono(12.5)).hint_text("https://github.com/owner/repo").desired_width(f32::INFINITY).margin(Margin::symmetric(10, 7)));
            if ui.memory(|m| m.focused().is_none()) {
                l.request_focus();
            }
            let parsed = builds::Source::parse(link);
            let default = parsed.as_ref().map_or(String::new(), |s| s.repo_name().to_string());
            ui.add_space(6.0);
            ui.label(RichText::new("Name").font(medium(12.0)).color(MUTED));
            ui.add(egui::TextEdit::singleline(name).font(mono(12.5)).hint_text(&default).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 7)));
            let folder = if name.trim().is_empty() { default.clone() } else { name.trim().to_string() };
            ui.add_space(4.0);
            match &parsed {
                Err(e) if !link.trim().is_empty() => {
                    ui.label(RichText::new(e).size(12.0).color(WARNING));
                }
                Err(_) => {}
                Ok(s) => {
                    ui.label(RichText::new(format!("From {} into {}", s.label(), dir.join(&folder).display())).font(mono(11.5)).color(FAINT));
                }
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new("Only add projects you trust: their programs run with your rights. Downloads are checked against the SHA-256 the release lists; a release without one is not installed.").size(12.0).color(FAINT)).wrap());
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(parsed.is_ok() && !folder.is_empty(), primary("Add and install")).clicked() {
                    act.push(Action::AddGo);
                }
                if ui.add(secondary("Cancel")).clicked() {
                    act.push(Action::AddOpen(false));
                }
            });
        });
        if m.should_close() {
            act.push(Action::AddOpen(false));
        }
    }

    /// Setup: the game files, then the builds to choose from. The first page of a new player, later behind "+ Add".
    fn setup_page(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let first = self.builds.is_empty();
        let idle = self.busy.is_none();
        page_title(ui, if first { "Set up GTA VI" } else { "Add a build" }, if first { "Two steps: your game files, then a build to play them with." } else { "" });
        section(ui, "1. Game files");
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let b = if self.game_files.is_some() { secondary("Change") } else { primary("Choose folder") };
                    if ui.add_enabled(idle, b).clicked() {
                        act.push(Action::PickGame);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| match &self.game_files {
                        Some(g) => {
                            pill(ui, Tone::Good, "Found");
                            let t = g.display().to_string();
                            ui.add(egui::Label::new(RichText::new(&t).font(mono(12.0)).color(TEXT)).truncate()).on_hover_text(&t);
                        }
                        None => todo_note(ui, &format!("Not found. Choose the folder with {}.", install::GAME_EXE)),
                    });
                });
            });
            if self.game_files.is_none() {
                ui.label(RichText::new("VI Tools does not download the game: you need your own files.").size(12.0).color(FAINT));
            }
        });
        ui.add_space(14.0);
        section(ui, "2. Build");
        for kind in setup::OFFERED {
            self.setup_row(ui, act, kind, idle);
            ui.add_space(2.0);
        }
        let mut on = self.setup_kerosene;
        if ui.add_enabled(idle && self.kerosene_newest().is_some(), egui::Checkbox::new(&mut on, "Install the Kerosene mod menu too")).changed() {
            act.push(Action::SetupKerosene(on));
        }
        if self.game_files.is_some() || !first {
            ui.label(RichText::new(format!("Builds go into {}.", self.builds_dir().display())).size(12.0).color(FAINT));
        }
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(idle, secondary("Other build by link")).clicked() {
                act.push(Action::AddOpen(true));
            }
            if first && ui.add_enabled(idle, secondary("I already have builds")).on_hover_text("Choose the folder that holds them, or the one with a Builds folder in it").clicked() {
                act.push(Action::PickRoot);
            }
        });
    }

    /// The tools missing to make `kind` from its source; None when it cannot be made here or the check still runs.
    fn lacking(&self, kind: Kind) -> Option<&Vec<&'static str>> {
        self.tools.iter().find(|(k, _)| *k == kind).map(|(_, m)| m)
    }

    fn setup_row(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, kind: Kind, idle: bool) {
        const HEIGHT: f32 = 72.0;
        let have = self.builds.iter().any(|v| v.b.kind == kind);
        Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_height(HEIGHT);
                let wide = ui.available_width() > 600.0;
                if wide {
                    let (rect, _) = ui.allocate_exact_size(vec2(HEIGHT * 16.0 / 9.0, HEIGHT), egui::Sense::hover());
                    self.cover(ui, &Build::fixed(kind, PathBuf::new()), rect, false, CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 });
                }
                ui.add_space(if wide { 10.0 } else { 18.0 });
                ui.vertical(|ui| {
                    ui.add_space(if kind.discontinued() { 15.0 } else { 26.0 });
                    ui.label(RichText::new(kind.name()).font(semibold(15.0)).color(TEXT));
                    if kind.discontinued() {
                        ui.label(RichText::new(format!("Discontinued. Needs the zip of {}.", setup::VODKA_LAST)).size(12.0).color(MUTED));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(16.0);
                    if have {
                        pill(ui, Tone::Good, "Installed");
                        return;
                    }
                    let b = if kind.discontinued() { secondary("Choose zip") } else { primary("Install") };
                    let ready = idle && self.game_files.is_some();
                    if ui.add_enabled(ready, b.min_size(vec2(96.0, 32.0))).on_disabled_hover_text("Choose your game files first").clicked() {
                        act.push(Action::SetupInstall(kind, false));
                    }
                    if let Some(lack) = self.lacking(kind) {
                        let why = if lack.is_empty() { "Choose your game files first".to_string() } else { lacks(lack) };
                        if ui.add_enabled(ready && lack.is_empty(), secondary("Build here").min_size(vec2(96.0, 32.0))).on_hover_text(BUILD_HOVER).on_disabled_hover_text(why).clicked() {
                            act.push(Action::SetupInstall(kind, true));
                        }
                    }
                });
            });
        });
    }

    /// The newest version of a build's list, as text.
    fn newest_text(&self, v: &BuildView) -> String {
        if v.b.kind == Kind::LarpCity {
            return self.list().first().map_or("-".into(), |r| r.tag_name.clone());
        }
        match &v.releases {
            Some(Ok((_, l))) => l.first().map_or("-".into(), |r| r.tag_name.clone()),
            _ => "-".into(),
        }
    }

    /// The button that installs `offer` into the build at place `i`.
    /// Play and Launcher; `first`: only the first way, as "Play".
    fn start_buttons(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, b: &Build, first: bool) {
        let starts = b.starts();
        // Darner stays in the background to prepare shaders after a game, and only its next start ends that.
        let running = b.kind != Kind::Darner && self.builds.iter().any(|v| v.b == *b && v.running.is_some());
        for (n, (label, s)) in starts.iter().enumerate().take(if first { 1 } else { starts.len() }) {
            let label = if first && label.starts_with("Play") { "Play" } else { label };
            let button = if n == 0 { primary(label) } else { secondary(label) };
            // In the Library the buttons of all rows line up.
            let button = if first { button.min_size(vec2(88.0, 32.0)) } else { button };
            let hover = match s {
                builds::Start::Exe(p, a) | builds::Start::Hidden(p, a) => format!("{} {}", p.display(), a.join(" ")),
                builds::Start::Script(p) => p.display().to_string(),
            };
            if ui.add_enabled(!running, button).on_hover_text(hover.trim_end().to_string()).on_disabled_hover_text("Running now").clicked() {
                act.push(Action::Start(b.name().to_string(), b.dir.clone(), s.clone()));
            }
        }
    }

    /// `short`: "Update" without the version (the Library shows it in a column).
    /// Whether that release of the build lacks its maintainer's signature.
    fn unsigned(&self, i: usize, tag: &str) -> bool {
        matches!(self.view(i).map(|v| &v.releases), Some(Some(Ok((_, l)))) if l.iter().any(|r| r.tag_name == tag && r.unsigned))
    }

    fn offer_button(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, i: usize, v: &BuildView, offer: &(Release, bool), short: bool) {
        let (r, pre) = offer;
        let verb = if v.installed.is_some() { "Update" } else { "Install" };
        let label = if short { verb.to_string() } else if v.installed.is_some() { format!("Update to {}", r.tag_name) } else { format!("Install {}", r.tag_name) };
        let b = if short && r.unsigned { secondary(label).min_size(vec2(72.0, 32.0)) } else if short { attention(label).min_size(vec2(72.0, 32.0)) } else if *pre { secondary(label) } else { primary(label) };
        if ui.add_enabled(self.busy.is_none() && v.running.is_none(), b).clicked() {
            act.push(if v.b.kind == Kind::LarpCity { Action::QuickInstall(r.tag_name.clone()) } else { Action::Ask(Some(Ask::Install(i, r.tag_name.clone()))) });
        }
    }

    fn library(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let folders: Vec<String> = {
            let mut f: Vec<String> = self.builds.iter().filter_map(|v| v.b.dir.parent()).map(|p| p.display().to_string()).collect();
            let mut seen = std::collections::HashSet::new();
            f.retain(|d| seen.insert(d.clone()));
            f
        };
        page_title(ui, "Library", &folders.join(", "));
        for (i, v) in self.builds.iter().enumerate() {
            self.library_row(ui, act, i, v);
            ui.add_space(2.0);
        }
        {
            let n = self.update_all().len();
            if n > 0 {
                ui.add_space(8.0);
                if wide(ui, self.busy.is_none(), attention(format!("Update all ({n})"))).on_hover_text("Every build with an update, then Kerosene wherever it is behind").clicked() {
                    act.push(Action::Ask(Some(Ask::UpdateAll)));
                }
            }
        }
        ui.add_space(16.0);
        section(ui, "Mods");
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            self.kerosene_rows(ui, act);
        });
    }

    /// One build: its cover, name, version and state, the buttons on the right.
    fn library_row(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, i: usize, v: &BuildView) {
        const HEIGHT: f32 = 84.0;
        let (tone, text, offer) = self.build_standing(v);
        let tab = if v.b.kind == Kind::LarpCity { Tab::Overview } else { Tab::Build(i) };
        Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_height(HEIGHT);
                let wide = ui.available_width() > 600.0;
                if wide {
                    let (rect, r) = ui.allocate_exact_size(vec2(HEIGHT * 16.0 / 9.0, HEIGHT), egui::Sense::click());
                    self.cover(ui, &v.b, rect, false, CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 });
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        act.push(Action::Tab(tab));
                    }
                }
                ui.add_space(if wide { 10.0 } else { 18.0 });
                ui.vertical(|ui| {
                    ui.spacing_mut().interact_size.y = 22.0;
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        let name = ui.add(egui::Label::new(RichText::new(v.b.name()).font(semibold(16.0)).color(TEXT)).sense(egui::Sense::click()));
                        if name.on_hover_text(v.b.dir.display().to_string()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            act.push(Action::Tab(tab));
                        }
                        running_badge(ui, &v.running);
                    });
                    ui.horizontal(|ui| {
                        if let Some(t) = &v.installed {
                            ui.label(RichText::new(t).font(mono(12.5)).color(MUTED));
                        }
                        pill(ui, tone, &text);
                    });
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(16.0);
                    self.start_buttons(ui, act, &v.b, true);
                    match &offer {
                        Some(o) => self.offer_button(ui, act, i, v, o, true),
                        None => {
                            if ui.add(secondary("Open").min_size(vec2(72.0, 32.0))).clicked() {
                                act.push(Action::Tab(tab));
                            }
                        }
                    }
                });
            });
        });
    }

    /// Kerosene in each build, with its button, and one to update them all.
    fn kerosene_rows(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let newest = self.kerosene_newest();
        ui.horizontal(|ui| {
            ui.label(RichText::new(mods::NAME).font(semibold(16.0)).color(TEXT));
            ui.label(RichText::new(format!("newest {}", newest.map_or("-", |r| r.tag_name.as_str()))).font(mono(12.0)).color(MUTED));
        });
        ui.add_space(6.0);
        egui::Grid::new("kerosene").num_columns(4).min_col_width(90.0).spacing([24.0, 10.0]).show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for h in ["Build", "Installed", "State", ""] {
                ui.label(RichText::new(h).size(12.0).color(FAINT));
            }
            ui.end_row();
            for t in &self.kerosene_at {
                let Some(i) = self.builds.iter().position(|v| v.b == t.build) else { continue };
                ui.label(RichText::new(t.build.name()).font(medium(13.5)).color(TEXT)).on_hover_text(t.mods.display().to_string());
                ui.label(RichText::new(t.version.as_deref().unwrap_or("none")).font(mono(12.5)).color(TEXT));
                let (tone, text) = self.kerosene_state(t);
                pill(ui, tone, &text);
                match (&t.blocked, newest) {
                    (Some(why), _) => {
                        ui.label(RichText::new("Blocked").size(12.5).color(WARNING)).on_hover_text(why);
                    }
                    (None, Some(n)) if t.version.as_ref().is_none_or(|v| !builds::same_version(v, &n.tag_name)) => {
                        let b = if t.version.is_some() { primary("Update") } else { secondary("Install") };
                        if ui.add_enabled(self.busy.is_none(), b).clicked() {
                            act.push(Action::Ask(Some(Ask::Kerosene(vec![i]))));
                        }
                    }
                    _ => {
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
        let custom: Vec<&str> = self.builds.iter().filter(|v| v.b.kind == Kind::Custom).map(|v| v.b.name()).collect();
        if !custom.is_empty() {
            ui.label(RichText::new(format!("Not for {}: VI Tools does not know how builds added by link load mods.", custom.join(", "))).size(12.0).color(FAINT));
        }
        if self.builds.iter().any(|v| v.b.kind == Kind::Coroq) {
            ui.label(RichText::new("Coroq loads it once you turn ViceHook.dll on: the game's page in its launcher, Mods tab. Kerosene does not officially support Coroq.").size(12.0).color(FAINT));
        }
        let outdated = self.kerosene_outdated();
        if !outdated.is_empty() {
            ui.add_space(8.0);
            if wide(ui, self.busy.is_none(), attention(format!("Update {} in all builds ({})", mods::NAME, outdated.len()))).clicked() {
                act.push(Action::Ask(Some(Ask::Kerosene(outdated))));
            }
        }
    }

    fn mods_page(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        page_title(ui, mods::NAME, "The mod menu from github.com/ACDevkit/Kerosene, kept at one version in every build.");
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            self.kerosene_rows(ui, act);
            if let Some(Err(e)) = &self.kerosene {
                ui.colored_label(DANGER, format!("GitHub and git.kerosene.gg: {e}"));
            }
        });
        ui.label(
            RichText::new("Larp, Vodka and larp-more-better: the release's own install.bat puts Kerosene in place (loader, SDL3, second copies), and keeps what it replaces in Kerosene-backup. larp-more-better 0.9: VI Tools copies the mods folder itself, because the installer looks for bin\\larp.exe. Kelvaroq: its installer does not know it, so VI Tools copies the mods folder into %LOCALAPPDATA%\\Kelvaroq\\mods, where Kelvaroq loads ViceHook.dll. Darner loads it the same way from %LOCALAPPDATA%\\darner\\mods, and Coroq from %LOCALAPPDATA%\\Coroq\\mods once ViceHook.dll is on in its Mods tab. Your settings, outfits and bookmarks stay: the zip has none.")
                .size(12.0)
                .color(FAINT),
        );
        if let Some(n) = self.kerosene_newest() {
            ui.add_space(14.0);
            section(ui, &format!("Changes in {}", n.tag_name));
            notes(ui, n.body.as_deref().unwrap_or(""));
        }
    }

    /// The place in `saves` of the build with the latest progress.
    fn saves_newest(&self) -> Option<usize> {
        saves::latest(&self.saves)
    }

    fn saves_state(&self, s: &Saves) -> (Tone, &'static str) {
        let Some(n) = self.saves_newest().map(|i| &self.saves[i]) else { return (Tone::Quiet, "No saves") };
        let same = |s: &Saves| s.real == n.real && (s.real.is_some() || s.newest == n.newest);
        if !saves::further(n, std::slice::from_ref(s)).is_empty() {
            return (Tone::Warn, "Further in the story");
        }
        match s.newest {
            None => (Tone::Warn, "No saves"),
            _ if !saves::own(n, std::slice::from_ref(s)).is_empty() => (Tone::Warn, "Own progress"),
            _ if s.test && s.dir != n.dir => (if same(s) { Tone::Quiet } else { Tone::Warn }, "Short test"),
            _ if !same(s) => (Tone::Warn, "Older"),
            _ if self.saves.len() > 1 && self.saves.iter().all(same) => (Tone::Good, "In sync"),
            _ => (Tone::Good, "Newest"),
        }
    }

    fn saves_page(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        page_title(ui, "Saves", "Every build keeps its own saves. Carry the last played one over to the others.");
        let newest = self.saves_newest();
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("saves").num_columns(3).spacing([20.0, 10.0]).show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                for h in ["Build", "State", ""] {
                    ui.label(RichText::new(h).size(12.0).color(FAINT));
                }
                ui.end_row();
                for (i, s) in self.saves.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(s.build.name()).font(medium(13.5)).color(TEXT));
                        let when = s.newest.map_or("-".into(), ago);
                        ui.label(RichText::new(if s.mission.is_empty() { when } else { format!("{}, {when}", s.mission) }).size(12.0).color(FAINT));
                    })
                    .response
                    .on_hover_text(format!("{} containers in {}", s.containers, s.dir.display()));
                    let (tone, text) = self.saves_state(s);
                    ui.scope(|ui| pill(ui, tone, text)).response.on_hover_text(match text {
                        "Short test" => format!("The game saved {} time(s) by itself since the last copy: no save by hand, no new mission. That does not count as progress.", s.since),
                        "Own progress" => "Played since the last copy: copying other saves over these loses it".into(),
                        _ => format!("Last progress {}", s.real.map_or("-".into(), ago)),
                    });
                    ui.horizontal(|ui| {
                        if s.files > 0 && ui.add_enabled(self.busy.is_none() && self.saves.len() > 1, secondary("Use everywhere")).on_hover_text("Copies these saves to every other build").clicked() {
                            act.push(Action::Ask(Some(Ask::Saves(i))));
                        }
                        if let Some(b) = s.backups.first() {
                            let when = saves::backup_time(b).map_or("-".into(), ago);
                            if ui.add_enabled(self.busy.is_none(), ghost("Restore")).on_hover_text(format!("Puts back the saves VI Tools replaced {when}")).clicked() {
                                act.push(Action::Ask(Some(Ask::Restore(i))));
                            }
                        }
                        if ui.add(ghost("Open")).clicked() {
                            act.push(Action::OpenFolder(if s.dir.is_dir() { s.dir.clone() } else { s.build.dir.clone() }));
                        }
                    });
                    ui.end_row();
                }
            });
            if let Some(n) = newest.filter(|_| self.saves.iter().any(|s| self.saves_state(s).0 == Tone::Warn)) {
                ui.add_space(8.0);
                let last = &self.saves[n];
                if let Some(f) = saves::further(last, &self.saves).into_iter().max_by_key(|f| f.story) {
                    let text = format!("{} was saved last (after \"{}\"), but {} is further in the story (after \"{}\"). Pick the saves you want with Use everywhere.", last.build.name(), last.mission, f.build.name(), f.mission);
                    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(WARNING)).wrap());
                } else if let own @ [_, ..] = saves::own(last, &self.saves).as_slice() {
                    let names: Vec<&str> = own.iter().map(|s| s.build.name()).collect();
                    let text = format!("{} and {} each have progress the other does not. Pick the saves you want with Use everywhere: the ones it replaces go to a backup.", last.build.name(), names.join(", "));
                    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(WARNING)).wrap());
                } else if wide(ui, self.busy.is_none(), attention(format!("Copy the newest saves ({}) to all builds", self.saves[n].build.name()))).clicked() {
                    act.push(Action::Ask(Some(Ask::Saves(n))));
                }
            }
        });
        ui.label(
            RichText::new("Only the saves folder is copied: each build keeps its settings.ini and menu_style.ini. The saves a build had go to vi-tools-saves-<time> beside its saves folder; VI Tools keeps the last five, and Restore puts the newest back. Builds whose game is running are skipped. A build you only tried for a few minutes shows \"Short test\" and does not count as the newest.")
                .size(12.0)
                .color(FAINT),
        );
    }

    /// What the build takes on disk, and Clean up.
    fn uninstall_button(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, i: usize) {
        let idle = self.busy.is_none() && self.view(i).is_some_and(|v| v.running.is_none());
        if ui.add_enabled(idle, ghost("Uninstall")).on_hover_text("The build and what it left elsewhere, into the Recycle Bin").clicked() {
            act.push(Action::AskUninstall(i));
        }
    }

    fn lmb_addons(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, i: usize, d: &DlcStatus) {
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            let (tone, state) = if d.done() { (Tone::Good, "On") } else if d.any() { (Tone::Warn, "Incomplete") } else { (Tone::Quiet, "Off") };
            Self::card_head(ui, "Add-ons", tone, state);
            ui.label(RichText::new("larp-more-better's offline store reports every add-on as not owned. This plugin makes it report the game's add-ons as owned, without touching larp.exe.").color(MUTED));
            ui.add_space(6.0);
            rows(ui, "lmb_dlc", &[
                ("Plugin (mods\\xstore-durables.dll)", if d.plugin { "OK" } else { "missing or another version" }.into(), if d.plugin { SUCCESS } else { MUTED }),
                ("Add-ons", if d.ids { dlc::NAMES.join(", ") } else { "not listed".into() }, if d.ids { SUCCESS } else { MUTED }),
                ("Last game start", d.valid.map_or("no log yet".into(), |n| format!("{n} add-on checks answered as owned")), if d.valid.unwrap_or(0) > 0 { SUCCESS } else { MUTED }),
            ]);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let free = self.busy.is_none();
                if ui.add_enabled(free && !d.done(), primary("Set up")).clicked() {
                    act.push(Action::LmbDlcSetup(i));
                }
                if ui.add_enabled(free && d.any(), secondary("Remove")).clicked() {
                    act.push(Action::LmbDlcRemove(i));
                }
            });
            ui.label(RichText::new("Takes effect at the next game start. Only for add-ons you own.").size(12.0).color(FAINT));
        });
    }

    fn storage(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, i: usize) {
        let Some(v) = self.view(i) else { return };
        section(ui, "Storage");
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            let Some(d) = &v.disk else {
                ui.spinner();
                return;
            };
            let sum = |l: &[(PathBuf, u64)]| l.iter().map(|x| x.1).sum::<u64>();
            let free = sum(&d.removable());
            rows(
                ui,
                &format!("storage{i}"),
                &[
                    ("Folder", builds::size_text(d.total), TEXT),
                    ("Shader cache", builds::size_text(d.cache), TEXT),
                    ("Install backups", format!("{} ({}, the newest stays)", builds::size_text(sum(&d.backups)), d.backups.len()), TEXT),
                    ("Downloaded zips", builds::size_text(sum(&d.zips)), TEXT),
                    ("Old shader caches", builds::size_text(sum(&d.stale)), if d.stale.is_empty() { MUTED } else { WARNING }),
                    ("Old installs", format!("{} ({})", builds::size_text(sum(&d.olds)), d.olds.len()), if d.olds.is_empty() { MUTED } else { TEXT }),
                ],
            );
            ui.add_space(8.0);
            let b = ui.add_enabled(self.busy.is_none() && free > 0 && v.running.is_none(), secondary(format!("Clean up ({})", builds::size_text(free))));
            if b.on_hover_text("Older install backups, downloaded zips and shader caches the installed version no longer reads").clicked() {
                act.push(Action::Ask(Some(Ask::Clean(i))));
            }
            ui.label(RichText::new(format!("VI Tools keeps the last {} install backups on its own.", install::KEEP_BACKUPS)).size(12.0).color(FAINT));
        });
    }

    fn build_page(&self, ui: &mut egui::Ui, act: &mut Vec<Action>, i: usize) {
        let Some(v) = self.view(i) else { return };
        ui.horizontal_top(|ui| {
            if ui.available_width() > 640.0 {
                let (rect, _) = ui.allocate_exact_size(vec2(213.0, 120.0), egui::Sense::hover());
                self.cover(ui, &v.b, rect, true, CornerRadius::same(8));
                ui.add_space(12.0);
            }
            ui.vertical(|ui| {
                ui.add_space(6.0);
                page_title(ui, v.b.name(), &v.b.dir.display().to_string());
                ui.horizontal_wrapped(|ui| {
                    self.start_buttons(ui, act, &v.b, false);
                    if ui.add_enabled(self.busy.is_none(), ghost("Desktop shortcut")).on_hover_text(format!("GTA VI ({}).lnk on the desktop, starting it as Play does", v.b.name())).clicked() {
                        act.push(Action::BuildShortcut(i));
                    }
                    self.uninstall_button(ui, act, i);
                    running_badge(ui, &v.running);
                });
            });
        });
        ui.add_space(12.0);
        let (tone, text, offer) = self.build_standing(v);
        let host = match &v.releases {
            Some(Ok((h, _))) => h.clone(),
            _ => "-".into(),
        };
        card(ui, |ui| {
            ui.set_width(ui.available_width());
            Self::card_head(ui, "Version", tone, &text);
            ui.add_space(6.0);
            let installed = ("Installed", v.installed.clone().unwrap_or("none".into()), TEXT);
            if v.b.kind.discontinued() {
                rows(ui, "build_rows", &[installed]);
                ui.add_space(4.0);
                todo_note(ui, &format!("{} has been discontinued and will not receive updates. You can still play the installed version.", v.b.name()));
            } else {
                rows(ui, "build_rows", &[installed, ("Newest", self.newest_text(v), TEXT), ("Releases from", host, MUTED)]);
            }
            if let Some(Err(e)) = &v.releases {
                ui.colored_label(DANGER, e);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if let Some(o) = &offer {
                    self.offer_button(ui, act, i, v, o, false);
                }
                if let Some(r) = &v.rollback {
                    if ui.add_enabled(self.busy.is_none(), secondary(format!("Roll back to {}", r.from))).on_hover_text(format!("Takes the install of {} back", r.to)).clicked() {
                        act.push(Action::Ask(Some(Ask::RollBack(i))));
                    }
                }
                if let Some((_, version)) = &v.previous {
                    if ui.add_enabled(self.busy.is_none() && v.running.is_none(), secondary(format!("Switch back to {version}"))).on_hover_text("The install the fresh install replaced, from Old installs").clicked() {
                        act.push(Action::Ask(Some(Ask::SwitchBack(i))));
                    }
                }
                if ui.add(ghost("Open folder")).clicked() {
                    act.push(Action::OpenFolder(v.b.dir.clone()));
                }
            });
            ui.label(RichText::new(format!("Your settings, saves, cache and mods stay. Replaced files go to {}\\backup.", builds::STATE)).size(12.0).color(FAINT));
        });
        if let Some(d) = &v.dlc {
            ui.add_space(12.0);
            self.lmb_addons(ui, act, i, d);
        }
        ui.add_space(18.0);
        section(ui, "NVIDIA profile");
        self.nv_controls(ui, act, &v.b, &v.nv);
        ui.add_space(18.0);
        self.storage(ui, act, i);
        if v.b.kind.discontinued() {
            return;
        }
        ui.add_space(18.0);
        section(ui, "Releases");
        let Some(Ok((host, list))) = &v.releases else {
            ui.spinner();
            return;
        };
        let src = v.b.source();
        for r in list.iter().take(20) {
            let installed = v.installed.as_ref().is_some_and(|t| builds::same_version(t, &r.tag_name));
            let date = r.published_at.as_deref().map_or(String::new(), |d| d.get(..10).unwrap_or(d).to_string());
            let mut head = format!("{}   {date}", r.tag_name);
            if r.prerelease {
                head.push_str("   pre-release");
            }
            if r.unsigned {
                head.push_str("   not signed");
            }
            if installed {
                head.push_str("   installed");
            }
            egui::CollapsingHeader::new(RichText::new(head).font(medium(13.5)).color(if installed { SUCCESS } else { TEXT })).id_salt(("release", i, &r.tag_name)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let ok = v.b.asset(r).is_some();
                    let label = if ok { format!("Install {}", r.tag_name) } else { "No Windows package".into() };
                    let b = ui.add_enabled(self.busy.is_none() && ok && !installed, secondary(label));
                    let b = if installed { b.on_disabled_hover_text("Installed already") } else { b };
                    if b.clicked() {
                        act.push(Action::Ask(Some(Ask::Install(i, r.tag_name.clone()))));
                    }
                    if let Some(lack) = self.lacking(v.b.kind).filter(|_| ok) {
                        if ui.add_enabled(self.busy.is_none() && lack.is_empty(), secondary("Build here")).on_hover_text(BUILD_HOVER).on_disabled_hover_text(lacks(lack)).clicked() {
                            act.push(Action::AskBuild(i, r.tag_name.clone()));
                        }
                    }
                    ui.hyperlink_to(RichText::new("Release page").color(MUTED), src.page(host, &r.tag_name));
                });
                notes(ui, r.body.as_deref().unwrap_or(""));
            });
        }
    }

    /// The question of `self.ask`, with Install and Cancel.
    fn ask_dialog(&self, ctx: &egui::Context, act: &mut Vec<Action>) {
        let Some(ask) = &self.ask else { return };
        let frame = Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(10).inner_margin(Margin::same(22));
        let m = egui::Modal::new(egui::Id::unique("ask")).backdrop_color(Color32::from_black_alpha(170)).frame(frame).show(ctx, |ui| {
            ui.set_max_width(480.0);
            let (title, what, note, button) = match ask {
                Ask::Install(i, tag) => {
                    let Some(v) = self.view(*i) else { return };
                    let older = match &v.releases {
                        Some(Ok((_, l))) => {
                            let pos = |t: &str| l.iter().position(|r| builds::same_version(&r.tag_name, t));
                            matches!((pos(tag), v.installed.as_deref().and_then(pos)), (Some(a), Some(b)) if a > b)
                        }
                        _ => false,
                    };
                    let mut note = format!("Close the game first. Your settings, saves, cache and mods stay; replaced files go to {}\\backup and Roll back takes the install back.", builds::STATE);
                    if older {
                        note.push_str(" This is older than the version installed now.");
                    }
                    if self.unsigned(*i, tag) {
                        let warning = "The maintainer has not signed this release on Radicle, or not yet. VI Tools can only compare it with the SHA-256 on its release page, and whoever controls that page can change both. A new release is often signed later: waiting is safer.";
                        (format!("Install {} {tag} without a signature?", v.b.name()), vec![v.b.dir.display().to_string()], format!("{warning}\n\n{note}"), "Install unsigned")
                    } else {
                        (format!("Install {} {tag}?", v.b.name()), vec![v.b.dir.display().to_string()], note, "Install")
                    }
                }
                Ask::RollBack(i) => {
                    let Some(v) = self.view(*i) else { return };
                    let Some(r) = &v.rollback else { return };
                    (
                        format!("Roll {} back to {}?", v.b.name(), r.from),
                        vec![v.b.dir.display().to_string()],
                        format!("Puts back the files {} replaced and removes the files it added. Close the game first. {} is kept in {}\\backup.", r.to, r.to, builds::STATE),
                        "Roll back",
                    )
                }
                Ask::Kerosene(at) => {
                    let tag = self.kerosene_newest().map_or("", |r| r.tag_name.as_str());
                    let into = at.iter().filter_map(|&i| self.view(i)).filter_map(|v| self.kerosene_at.iter().find(|t| t.build == v.b)).map(|t| format!("{}: {}", t.build.name(), t.mods.display())).collect();
                    (format!("Install {} {tag}?", mods::NAME), into, "Close the game first. Your Kerosene settings, outfits and bookmarks stay; replaced files go to Kerosene-backup next to each mods folder.".to_string(), "Install")
                }
                Ask::Clean(i) => {
                    let Some(v) = self.view(*i) else { return };
                    let Some(d) = &v.disk else { return };
                    (
                        format!("Clean up {}?", v.b.name()),
                        d.removable().iter().map(|(p, s)| format!("{} ({})", p.display(), builds::size_text(*s))).collect(),
                        "Removes these files. The newest install backup stays, so Roll back still works; downloaded zips are fetched again when needed.".to_string(),
                        "Clean up",
                    )
                }
                Ask::SwitchBack(i) => {
                    let Some(v) = self.view(*i) else { return };
                    let Some((dir, version)) = &v.previous else { return };
                    (
                        format!("Switch {} back to {version}?", v.b.name()),
                        vec![dir.display().to_string()],
                        format!("Close the game first. That folder takes the place of {} again, with the shader caches; the current install goes to {}, so you can switch again.", v.b.dir.display(), builds::OLD_INSTALLS),
                        "Switch back",
                    )
                }
                Ask::Uninstall(b, l) => {
                    let mut note = "Close the game and its launcher first. Moves all of this to the Recycle Bin, with settings, mods and shader caches; you can restore it from there.".to_string();
                    if !l.keys.is_empty() {
                        note.push_str(" The registry keys are deleted for good.");
                    }
                    if let Some(s) = self.saves.iter().find(|s| s.build == *b && s.files > 0 && l.files.iter().any(|f| builds::within(&s.dir, f))) {
                        note.push_str(&format!(" Its saves (last saved {}) go too: to keep them, copy them to another build on the Saves page first.", s.newest.map_or("-".into(), ago)));
                    }
                    let what = l.files.iter().map(|p| p.display().to_string()).chain(l.keys.iter().map(|k| format!("HKCU\\{k}"))).collect();
                    (format!("Uninstall {}?", b.name()), what, note, "Uninstall")
                }
                Ask::UpdateAll => (
                    "Update everything?".to_string(),
                    self.update_all().into_iter().map(|(l, _)| l).collect(),
                    "Close the games first. One after the other; your settings, saves, cache and mods stay, replaced files go to each build's backup and Roll back takes an install back. Test builds are left out.".to_string(),
                    "Update all",
                ),
                Ask::Saves(i) => {
                    let Some(s) = self.saves.get(*i) else { return };
                    let into = self.saves.iter().filter(|t| t.dir != s.dir).map(|t| format!("{}: {}", t.build.name(), t.dir.display())).collect();
                    let mut note = "Close the games first. The saves each build has now go to vi-tools-saves-<time> beside its saves folder, and Restore puts them back. Settings stay.".to_string();
                    let further: Vec<String> = saves::further(s, &self.saves).iter().map(|f| format!("{} (after \"{}\")", f.build.name(), f.mission)).collect();
                    let own: Vec<String> = saves::own(s, &self.saves).iter().filter(|o| o.story <= s.story || s.story == 0).map(|o| format!("{} (last progress {})", o.build.name(), o.real.map_or("-".into(), ago))).collect();
                    if !own.is_empty() {
                        note = format!("Careful, these have progress of their own, which only their backups keep: {}.\n\n{note}", own.join(", "));
                    }
                    if !further.is_empty() {
                        note = format!("Careful, you would lose story progress: {} would go back to \"{}\".\n\n{note}", further.join(", "), s.mission);
                    }
                    (
                        format!("Copy {}'s saves (last saved {}) to all builds?", s.build.name(), s.newest.map_or("-".into(), ago)),
                        into,
                        note,
                        if further.is_empty() && own.is_empty() { "Copy" } else { "Replace anyway" },
                    )
                }
                Ask::Restore(i) => {
                    let Some(s) = self.saves.get(*i) else { return };
                    let Some(b) = s.backups.first() else { return };
                    (
                        format!("Restore {}'s saves from {}?", s.build.name(), saves::backup_time(b).map_or("-".into(), ago)),
                        vec![s.dir.display().to_string()],
                        "Close the game first. The saves there now become a backup too, so this can be undone.".to_string(),
                        "Restore",
                    )
                }
            };
            ui.label(RichText::new(title).font(semibold(16.0)).color(TEXT));
            ui.add_space(4.0);
            if matches!(ask, Ask::Install(..) | Ask::RollBack(_) | Ask::Kerosene(_) | Ask::Saves(_) | Ask::Restore(_)) {
                ui.label(RichText::new("into").color(MUTED));
            }
            for w in what {
                ui.label(RichText::new(w).font(mono(12.5)).color(TEXT));
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(note).size(12.0).color(FAINT)).wrap());
            let mut building = false;
            if let Ask::Install(i, tag) = ask {
                if self.view(*i).is_some_and(|v| v.b.kind == Kind::LarpMoreBetter) {
                    let mut f = self.fresh;
                    if ui.checkbox(&mut f, "Install into a fresh folder").on_hover_text("As larp-more-better asks for a new minor version: a new folder with your saves, settings and mods copied over and the shader caches moved over. The old folder goes to \"Old installs\" beside it, and Switch back puts it back.").changed() {
                        act.push(Action::SetFresh(f));
                    }
                }
                // Its source would have to be signed too.
                if let Some(lack) = self.view(*i).filter(|_| !self.unsigned(*i, tag)).and_then(|v| self.lacking(v.b.kind)) {
                    let mut on = self.build && lack.is_empty();
                    if ui.add_enabled(lack.is_empty(), egui::Checkbox::new(&mut on, "Build it on this PC from its source")).on_hover_text(BUILD_HOVER).on_disabled_hover_text(lacks(lack)).changed() {
                        act.push(Action::SetBuild(on));
                    }
                    if on {
                        building = true;
                        ui.add(egui::Label::new(RichText::new(BUILD_HOVER).size(12.0).color(FAINT)).wrap());
                    }
                }
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.add(primary(if building { "Build and install" } else { button })).clicked() {
                    act.push(Action::Confirmed);
                }
                if ui.add(secondary("Cancel")).clicked() {
                    act.push(Action::Ask(None));
                }
            });
        });
        if m.should_close() {
            act.push(Action::Ask(None));
        }
    }

    /// The bottom bar: progress or the last message, the full log when opened.
    fn status_bar(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            if let Some((label, done, total)) = &self.progress {
                let f = if *total > 0 { *done as f32 / *total as f32 } else { 0.0 };
                let text = if *total > 1_000_000 {
                    format!("{label}  {:.1} / {:.1} MB", *done as f64 / 1e6, *total as f64 / 1e6)
                } else {
                    format!("{label}  {done} / {total}")
                };
                ui.label(RichText::new(text).font(mono(12.0)).color(MUTED));
                ui.add(egui::ProgressBar::new(f).desired_height(4.0).desired_width((ui.available_width() - 200.0).max(120.0)).fill(SUCCESS).corner_radius(2));
            } else if let Some(b) = &self.busy {
                ui.spinner();
                ui.label(RichText::new(b).color(MUTED));
            } else if let Some((l, s)) = self.log.last() {
                // Cut to one line, clear of the Log button; the whole text on hover.
                ui.scope(|ui| {
                    ui.set_max_width((ui.available_width() - 80.0).max(80.0));
                    ui.add(egui::Label::new(RichText::new(s).color(level_color(*l))).truncate()).on_hover_text(s);
                });
            } else {
                ui.label(RichText::new("Ready").color(FAINT));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(ghost(if self.log_open { "Hide log" } else { "Log" })).clicked() {
                    act.push(Action::ToggleLog);
                }
                // A stalled download only notices it when its read times out.
                if self.busy.is_some() && self.w.cancelled() {
                    ui.label(RichText::new("Cancelling").color(FAINT));
                } else if self.busy.is_some() && self.w.downloading() && ui.add(secondary("Cancel")).on_hover_text("Stops the download. Nothing is installed from it.").clicked() {
                    act.push(Action::CancelDownload);
                }
            });
        });
        if self.log_open {
            ui.add_space(6.0);
            egui::ScrollArea::vertical().id_salt("log").stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                for (l, s) in &self.log {
                    ui.label(RichText::new(s).font(mono(11.5)).color(level_color(*l)));
                }
            });
        }
    }

    fn modals(&self, ctx: &egui::Context, act: &mut Vec<Action>) {
        let frame = Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(10).inner_margin(Margin::same(22));
        if let Some(q) = &self.question {
            egui::Modal::new(egui::Id::unique("question")).backdrop_color(Color32::from_black_alpha(170)).frame(frame).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.label(RichText::new("You both changed this file").font(semibold(16.0)).color(TEXT));
                ui.add_space(4.0);
                ui.label(RichText::new(&q.file).font(mono(12.5)).color(TEXT));
                ui.label(
                    RichText::new(if q.has_base {
                        "The new version changes it too and the two could not be merged."
                    } else {
                        "The new version changes it too, and there is no copy of the old version to compare."
                    })
                    .color(MUTED),
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Use the new version")).clicked() {
                        act.push(Action::Answer(true));
                    }
                    if ui.add(secondary("Keep mine")).clicked() {
                        act.push(Action::Answer(false));
                    }
                });
                ui.label(RichText::new("Your version goes to the backup either way.").size(12.0).color(FAINT));
            });
        } else if self.confirm {
            let tag = self.sel.clone().unwrap_or_default();
            let root = self.root.as_ref().map_or(String::new(), |r| r.display().to_string());
            let m = egui::Modal::new(egui::Id::unique("confirm")).backdrop_color(Color32::from_black_alpha(170)).frame(frame).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(RichText::new(format!("Install {tag}?")).font(semibold(16.0)).color(TEXT));
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{} package into", if self.full { "Full" } else { "Update" })).color(MUTED));
                ui.label(RichText::new(root).font(mono(12.5)).color(TEXT));
                ui.add_space(4.0);
                ui.label(RichText::new("Close the game first. Saves, cache, settings and user.ps1 stay; replaced files go to .larp-updater\\backup.").size(12.0).color(FAINT));
                let older = self.releases.as_ref().is_some_and(|rs| install::is_older(rs, &tag, self.installed.as_deref()));
                if older {
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new("This goes back to an older version. Files that newer versions added are removed (into the backup). If its launch.ps1 does not read user.ps1 yet, your LARP_ lines from user.ps1 are copied into launch.ps1.")
                                .size(12.0)
                                .color(WARNING),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Install")).clicked() {
                        act.push(Action::Install);
                    }
                    if ui.add(secondary("Cancel")).clicked() {
                        act.push(Action::CancelInstall);
                    }
                });
            });
            if m.should_close() {
                act.push(Action::CancelInstall);
            }
        } else if let (true, Some(r)) = (self.confirm_rollback, &self.rollback) {
            let m = egui::Modal::new(egui::Id::unique("rollback")).backdrop_color(Color32::from_black_alpha(170)).frame(frame).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(RichText::new(format!("Roll back to {}?", r.from)).font(semibold(16.0)).color(TEXT));
                ui.add_space(4.0);
                let what = if r.complete {
                    format!("Puts back the files {} replaced and removes the files it added.", r.to)
                } else {
                    format!("Puts back the files {} replaced. This backup is older than VI Tools 0.4 and does not list the files {} added, so those stay.", r.to, r.to)
                };
                ui.add(egui::Label::new(RichText::new(what).color(MUTED)).wrap());
                ui.add_space(4.0);
                ui.label(RichText::new(format!("Close the game first. {} is kept in .larp-updater\\backup.", r.to)).size(12.0).color(FAINT));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Roll back")).clicked() {
                        act.push(Action::RollBack);
                    }
                    if ui.add(secondary("Cancel")).clicked() {
                        act.push(Action::AskRollBack(false));
                    }
                });
            });
            if m.should_close() {
                act.push(Action::AskRollBack(false));
            }
        }
    }
}

impl App {
    /// VI Tools' version and update state in one pill; a click checks GitHub again.
    fn version_pill(&self, ui: &mut egui::Ui, act: &mut Vec<Action>) {
        let version = format!("v{}", update::CURRENT_VERSION);
        let (text, dot, hint) = match &self.self_check {
            SelfCheck::Unknown => (version, MUTED, "Check for updates".to_owned()),
            SelfCheck::Checking => ("Checking".to_owned(), MUTED, "Asking GitHub for the latest release".to_owned()),
            SelfCheck::Current => (version, SUCCESS, "Up to date. Click to check again.".to_owned()),
            SelfCheck::Available(v) => (format!("v{v}"), TEXT, format!("VI Tools {v} is available. Click to see what changed.")),
            SelfCheck::Failed(e) => (version, WARNING, format!("Update check failed: {e}\nClick to try again.")),
        };
        let available = matches!(self.self_check, SelfCheck::Available(_));
        let mut job = egui::text::LayoutJob::default();
        // The leading space leaves room for the dot.
        job.append(&text, 12.0, egui::text::TextFormat::simple(mono(11.0), if available { TEXT } else { MUTED }));
        let pill = egui::Button::new(job)
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, if available { BORDER_STRONG } else { BORDER }))
            .corner_radius(CornerRadius::same(255))
            .min_size(vec2(0.0, 24.0));
        let checking = matches!(self.self_check, SelfCheck::Checking);
        let resp = ui.add_enabled(!checking, pill).on_hover_text(hint);
        let dot_at = egui::pos2(resp.rect.left() + ui.spacing().button_padding.x + 4.0, resp.rect.center().y);
        if checking {
            egui::Spinner::new().size(9.0).color(MUTED).paint_at(ui, egui::Rect::from_center_size(dot_at, vec2(9.0, 9.0)));
        } else {
            ui.painter().circle_filled(dot_at, 3.0, dot);
        }
        if resp.clicked() {
            act.push(Action::About(true));
        }
    }

    /// What the version pill opens: the version and the update check.
    fn about_dialog(&self, ctx: &egui::Context, act: &mut Vec<Action>) {
        if !self.about || self.self_update.is_some() {
            return;
        }
        let frame = Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(10).inner_margin(Margin::same(22));
        let m = egui::Modal::new(egui::Id::unique("about")).backdrop_color(Color32::from_black_alpha(170)).frame(frame).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new(format!("VI Tools {}", update::CURRENT_VERSION)).font(semibold(16.0)).color(TEXT));
            let (tone, line) = match &self.self_check {
                SelfCheck::Unknown => (MUTED, "Not checked for updates yet.".to_owned()),
                SelfCheck::Checking => (MUTED, "Asking GitHub for the latest release ...".to_owned()),
                SelfCheck::Current => (SUCCESS, "Up to date.".to_owned()),
                SelfCheck::Available(v) => (TEXT, format!("Version {v} is available.")),
                SelfCheck::Failed(e) => (WARNING, format!("Update check failed: {e}")),
            };
            ui.label(RichText::new(line).color(tone));
            ui.label(RichText::new("Made with \u{2764} by Verix").color(MUTED));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let checking = matches!(self.self_check, SelfCheck::Checking);
                let label = match &self.self_check {
                    SelfCheck::Available(v) => format!("Update to {v}"),
                    _ => "Check for updates".to_owned(),
                };
                if ui.add_enabled(!checking, primary(label)).clicked() {
                    act.push(Action::CheckSelf);
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.hyperlink_to(RichText::new("View on GitHub").color(MUTED), format!("https://github.com/{}/releases", update::REPO));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(ghost("Close")).clicked() {
                        act.push(Action::About(false));
                    }
                });
            });
        });
        if m.should_close() {
            act.push(Action::About(false));
        }
    }

    /// The offer of a new VI Tools, as Unscene's.
    fn self_update_dialog(&self, ctx: &egui::Context, act: &mut Vec<Action>) {
        let Some((release, state)) = &self.self_update else { return };
        let downloading = matches!(state, SelfState::Downloading(_));
        let frame = Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(10).inner_margin(Margin::same(22));
        let m = egui::Modal::new(egui::Id::unique("self_update")).backdrop_color(Color32::from_black_alpha(170)).frame(frame).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Update available").font(semibold(16.0)).color(TEXT));
            ui.label(RichText::new(format!("VI Tools {} is out. You have {}.", release.version, update::CURRENT_VERSION)).color(MUTED));
            ui.add_space(12.0);
            ui.label(RichText::new("Changelog").font(medium(12.0)).color(MUTED));
            Frame::new().fill(BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(6).inner_margin(Margin::same(12)).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                    for l in release.notes.lines() {
                        let t = l.trim_end();
                        if let Some(h) = t.trim_start().strip_prefix('#') {
                            ui.label(RichText::new(h.trim_start_matches('#').trim()).font(semibold(13.0)).color(TEXT));
                        } else if !t.trim().is_empty() {
                            ui.add(egui::Label::new(RichText::new(t.replace("**", "").replace('`', "")).color(MUTED)).wrap());
                        }
                    }
                });
            });
            ui.add_space(12.0);
            match state {
                SelfState::Offered => {}
                SelfState::Downloading(p) => {
                    ui.add(egui::ProgressBar::new(*p).desired_height(4.0).fill(SUCCESS).corner_radius(2));
                    ui.label(RichText::new(format!("Downloading {:.0}%", p * 100.0)).font(mono(12.0)).color(MUTED));
                }
                SelfState::Failed(e) => {
                    ui.label(RichText::new(e).color(DANGER));
                }
            }
            ui.horizontal(|ui| {
                if ui.add(ghost("View on GitHub")).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(release.page.clone()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if matches!(state, SelfState::Failed(_)) { "Try again" } else { "Update now" };
                    let busy = self.busy.is_some();
                    let r = ui.add_enabled(!downloading && !busy, primary(label).min_size(vec2(110.0, 32.0))).on_disabled_hover_text("Available when the current task has finished");
                    if r.clicked() {
                        act.push(Action::SelfUpdateNow);
                    }
                    if ui.add_enabled(!downloading, ghost("Later")).clicked() {
                        act.push(Action::SelfLater);
                    }
                });
            });
        });
        if m.should_close() && !downloading {
            act.push(Action::SelfLater);
        }
    }
}

/// What the route for a generation is, in one line.
fn route_text(g: Gen) -> String {
    match g {
        Gen::Rtx50 => "RTX 50: DLSS frame generation 2x to 6x works as it is.".into(),
        Gen::Rtx40 => format!("RTX 40: DLSS frame generation 2x as it is; 3x to 6x with MFG Unlocker {} through NVIDIA Streamline.", framegen::MFG_VERSION),
        Gen::Rtx2030 => format!(
            "RTX 20/30: DLSS-G does not start on these cards. OptiScaler {} makes the frames with Intel's XeSS frame generation, MFG Unlocker {} raises it past 2x, and larp hands it over through NVIDIA Streamline.",
            framegen::OPTI_VERSION,
            framegen::MFG_VERSION
        ),
        Gen::OlderNvidia => "GTX: no DLSS frame generation. larp's MVFG (up to 6x) or FSR (2x) work on any card.".into(),
        Gen::Other | Gen::Unknown => "AMD and Intel: larp's MVFG (up to 6x) or FSR frame generation (2x), built in.".into(),
    }
}

fn setup_note(g: Gen) -> String {
    match g {
        Gen::Rtx2030 => format!(
            "Downloads OptiScaler {} (about 70 MB), MFG Unlocker {} (about 5 MB, unsigned) and NVIDIA Streamline {} (about 265 MB) from their GitHub releases, each checked against a pinned SHA-256. Replaced files are backed up; Remove takes it all away again. In the game, Insert opens OptiScaler's menu.",
            framegen::OPTI_VERSION,
            framegen::MFG_VERSION,
            fgfix::SDK_VERSION
        ),
        Gen::Rtx40 => format!(
            "Downloads MFG Unlocker {} (about 5 MB, unsigned) as bin\\winmm.dll and NVIDIA Streamline {} (about 265 MB), each checked against a pinned SHA-256, so that 3x to 6x can be switched on in the game, and sets LARP_MFG_UNLOCKER and LARP_FG_BACKEND. Also the F10 values: upscaler DLSS, frame generator DLSS, Reflex on. Remove takes it all away again. In the game, Backspace opens MFG Unlocker's menu.",
            framegen::MFG_VERSION,
            fgfix::SDK_VERSION
        ),
        Gen::Rtx50 => "Sets the F10 values: upscaler DLSS, frame generator DLSS, Reflex on. Nothing is downloaded.".into(),
        _ => "Sets the F10 values: upscaler FSR, frame generator MVFG. Nothing is downloaded.".into(),
    }
}

/// The button icon choices and the LARP_PROMPTS value each writes.
const PROMPTS: [(&str, &str); 4] = [("Auto", "auto"), ("Xbox", "xbox"), ("PlayStation", "playstation"), ("PC", "keys")];

/// Which of PROMPTS a LARP_PROMPTS value is, aliases included (as larp reads them).
fn prompts_index(v: &str) -> Option<usize> {
    match v {
        "auto" => Some(0),
        "xbox" => Some(1),
        "playstation" | "ps" | "dualsense" => Some(2),
        "keys" | "keycaps" | "keyboard" | "kb" => Some(3),
        _ => None,
    }
}

fn gsync_text(g: Gsync) -> &'static str {
    match g {
        Gsync::Off => "Off (in the profile)",
        Gsync::On => "On (forced in the profile)",
        Gsync::Driver => "On (driver setting)",
    }
}

/// The player's Vodka zip.
#[cfg(windows)]
fn pick_zip() -> Option<PathBuf> {
    rfd::FileDialog::new().add_filter("Vodka 0.9.2", &["zip"]).pick_file()
}

#[cfg(not(windows))]
fn pick_zip() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new().pick_folder()
}

#[cfg(not(windows))]
fn pick_folder() -> Option<PathBuf> {
    None
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        // Back in the window: the driver profile or the folder may have changed meanwhile.
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if focused && !self.focused && self.busy.is_none() {
            self.check_all();
        }
        self.focused = focused;
        if self.ticked.elapsed().as_secs() >= 2 {
            self.ticked = std::time::Instant::now();
            let procs = builds::running_programs();
            for v in &mut self.builds {
                v.running = v.b.running_in(&procs);
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        if self.releases_checked.elapsed().as_secs() >= 3600 && self.busy.is_none() {
            self.releases_checked = std::time::Instant::now();
            self.check_releases();
        }
        // New updates: the taskbar button flashes, the title counts them.
        let n = self.update_count();
        if n != self.announced {
            if n > self.announced {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(if n == 0 { "VI Tools".into() } else { format!("VI Tools ({n} update{})", if n == 1 { "" } else { "s" }) }));
            self.announced = n;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut act = Vec::new();
        egui::Panel::left("nav")
            .resizable(false)
            .exact_size(SIDEBAR)
            .show_separator_line(false)
            .frame(Frame::new().fill(BG).stroke(Stroke::new(1.0, BORDER)).inner_margin(Margin::same(14)))
            .show(ui, |ui| {
                egui::Panel::bottom("nav_bottom").resizable(false).show_separator_line(false).frame(Frame::new()).show(ui, |ui| self.sidebar_card(ui, &mut act));
                egui::ScrollArea::vertical().id_salt("nav").auto_shrink([false, false]).show(ui, |ui| self.sidebar(ui, &mut act));
            });
        egui::Panel::bottom("status")
            .resizable(false)
            .exact_size(if self.log_open { 220.0 } else { 44.0 })
            .frame(Frame::new().fill(BG).stroke(Stroke::new(1.0, BORDER)).inner_margin(Margin::symmetric(20, 10)))
            .show(ui, |ui| self.status_bar(ui, &mut act));
        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin { left: 30, right: 30, top: 24, bottom: 16 })).show(ui, |ui| {
            if self.builds.is_empty() || self.setup {
                egui::ScrollArea::vertical().id_salt("setup").auto_shrink([false, false]).show(ui, |ui| self.setup_page(ui, &mut act));
                return;
            }
            if self.tab == Tab::Releases {
                self.releases(ui, &mut act);
                return;
            }
            egui::ScrollArea::both().id_salt("main").auto_shrink([false, false]).show(ui, |ui| match self.tab {
                Tab::Overview => self.overview(ui, &mut act),
                Tab::Nvidia => self.nvidia(ui, &mut act),
                Tab::Framegen => self.framegen(ui, &mut act),
                Tab::Game => self.game_tab(ui, &mut act),
                Tab::Library => self.library(ui, &mut act),
                Tab::Build(i) => self.build_page(ui, &mut act, i),
                Tab::Mods => self.mods_page(ui, &mut act),
                Tab::Saves => self.saves_page(ui, &mut act),
                Tab::Releases => {}
            });
        });
        self.modals(&ctx, &mut act);
        if self.question.is_none() && !self.confirm {
            self.ask_dialog(&ctx, &mut act);
        }
        if self.question.is_none() && !self.confirm && self.ask.is_none() {
            self.add_dialog(&ctx, &mut act);
        }
        if self.question.is_none() && !self.confirm && self.ask.is_none() && self.add.is_none() {
            self.self_update_dialog(&ctx, &mut act);
            self.about_dialog(&ctx, &mut act);
        }
        for a in act {
            self.run(a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::plain_md;

    #[test]
    fn reads_markdown_as_text() {
        let p = |t: &str| plain_md(t).unwrap();
        assert_eq!(p("| [Setup.exe](https://a/b.exe) | 332 MB |"), "Setup.exe   332 MB");
        assert_eq!(plain_md("| --- | :-: |"), None);
        assert_eq!(p("- **New:** `x.dll` [a] and [b](c), ![pic](d)"), "- New: x.dll [a] and b, pic");
    }
}
