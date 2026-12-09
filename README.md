<p align="center"><img src="assets/icon.png" width="96" alt="VI Tools icon"></p>

# VI Tools

VI Tools keeps a [LarpCity](https://github.com/larpcity/larp) folder up to date and set up. It installs LarpCity releases for your graphics card, sets the NVIDIA driver profile of `larp.exe` and switches DLSS frame generation between larp's own NGX path and NVIDIA Streamline.

It is a single Windows executable with nothing else to install. VI Tools is not part of LarpCity and contains no game files.

![VI Tools with the Releases page open](assets/screenshot.png)

## Features

- **Releases.** Lists the LarpCity releases for your card (NVIDIA, AMD, Intel Arc), shows which one is installed and installs the update or full package. Saves, cache, settings and `user.ps1` are never touched. Every replaced file goes to `.larp-updater\backup`, and scripts you edited are merged with the new version. Downloads are checked against the SHA-256 GitHub publishes.
- **NVIDIA profile.** Reads and sets the driver's shader heap for `larp.exe` (setting `0x001ABC0F`, 1024 or 2048 MiB), which prevents the `0x887A0005` crash. It works the same way as `larp.exe nv-profile`, in the profile `Larp (shader heap)`. G-SYNC for `larp.exe` can be turned off and back on. Writing needs administrator rights, and Windows asks once per change.
- **Frame generation.** Shows which backend larp will use and where that comes from (`user.ps1`, `user.env`, `bin\launch.ps1` or the F10 menu). Switching to Streamline downloads NVIDIA's Streamline SDK 2.14.16 if needed, checks it against a pinned SHA-256 and copies only the five `sl.*` DLLs into `bin\streamline` (see [larpcity/larp#3757](https://github.com/larpcity/larp/issues/3757)).
- **Old and new layout.** From LarpCity v1.3.1 on, your own launch lines belong in `Larp\user.ps1`. When you update from an older version, VI Tools moves your own `LARP_*` lines from `bin\launch.ps1` into `user.ps1`.
- **Checks itself.** Everything is read again at start, after each action and when you come back to the window.
- **Updates itself.** On start, VI Tools asks the GitHub API for its own latest release and offers to install it, with the changelog. The download is verified against GitHub's SHA-256 before it replaces the running program.

## Usage

1. Put `vi-tools.exe` in your Larp folder, next to the `bin` folder. Anywhere else, it asks for the folder.
2. Start it. The overview shows what is installed and what needs attention.

Windows SmartScreen may warn on the first start because the program is not signed: click "More info", then "Run anyway".

VI Tools talks to `api.github.com` and downloads release files from GitHub. No other data is sent.

## Building

You need a Rust toolchain on Windows.

```sh
cargo build --release
```

The executable is written to `target/release/vi-tools.exe`. For a release, upload it under the name `vi-tools.exe`: the in-app updater looks for that asset and only offers releases whose asset has a SHA-256 digest.

## License

GPL-3.0-or-later, see `LICENSE`. The NVIDIA profile code is ported from LarpCity's `nvprofile.rs` (GPL-3.0-or-later). The Geist and Geist Mono fonts are under the SIL Open Font License 1.1, see `assets/fonts/OFL.txt`.
