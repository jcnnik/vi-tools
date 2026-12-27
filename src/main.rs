//! VI Tools: keeps the GTA VI builds next to it (LarpCity, Vodka, Vodka Continued, Tequila, Kelvaroq, larp-more-better, Coroq,
//! Darner, Suspect) and the Kerosene mod menu in them up to date, sets the NVIDIA driver profile (shader heap, G-SYNC) of each
//! build, sets up LarpCity's frame generation, and keeps itself up to date from its own GitHub releases.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#![cfg_attr(not(windows), allow(dead_code))]

mod builds;
mod covers;
mod dlc;
mod fgfix;
mod framegen;
mod gpu;
mod gui;
mod install;
mod launcher;
mod mods;
mod nv;
mod saves;
mod setup;
mod source;
mod task;
mod update;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The elevated half of a change to the NVIDIA profile (started by the window through UAC).
    if args.first().map(String::as_str) == Some(nv::ELEVATED_ARG) {
        std::process::exit(nv::run_elevated(&args[1..]));
    }
    gui::run(builds::bases(&args))
}
