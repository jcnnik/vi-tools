<p align="center"><img src="assets/icon.png" width="96" alt="VI Tools icon"></p>

# VI Tools

VI Tools keeps several GTA VI builds side by side up to date: [LarpCity](https://github.com/larpcity/larp), [Vodka](https://github.com/skuza-oss/vodka), [Tequila](https://github.com/recompdev/tequila), [Kelvaroq](https://github.com/fablinoo/kelvaroq) and [larp-more-better](https://github.com/larp-more-better/larp-more-better). It also keeps the [Kerosene](https://github.com/ACDevkit/Kerosene) mod menu at one version in all of them, sets the NVIDIA driver profile of each build and carries your saves from one build to the others. For LarpCity it also installs releases for your graphics card and sets up DLSS frame generation.

It is a single Windows executable with nothing else to install. VI Tools is not part of any of these projects and contains no game files.

![VI Tools with the Releases page open](assets/screenshot.png)

## Folder layout

VI Tools looks for builds in its own folder, in the folder above it, in a `Builds` folder inside either, and one level below those. A layout that works:

```
GTA-VI\
  GTA6.Xbox.v1.0.2.1\     the game
  Builds\
    Larp\                 LarpCity (BUILD.txt "LarpCity ...", bin\larp.exe)
    Vodka\                vodka.exe
    Tequila\              tequila.exe
    Kelvaroq\             Kelvaroq.exe, kelvaroq-files.json
    larp-more-better\     BUILD.txt "larp-more-better ..."
  vi-tools.exe
```

Vodka installed with `VODKA-Setup.exe` is found too, in the folder the installer noted in `HKCU\Software\VODKA` (by default `%LOCALAPPDATA%\VODKA`). It shows as "Vodka (Setup)" and is updated like the portable one.

## Library, builds and mods

- **Setup.** Without a build, VI Tools opens Setup. It looks for the game files (`game_scarlett_master.exe`) beside itself and one folder below, and asks for the folder when it finds none. Then it installs Tequila or larp-more-better into `Builds\<name>` beside the game files, fills in the game folder for the build's launcher and adds Kerosene if you tick the box. Vodka can only be installed from a zip of 0.9.2 you already have, which is checked against its SHA-256. VI Tools remembers the game folder in `%LOCALAPPDATA%\vi-tools\game-dir.txt`. It does not download the game. "+ Add" opens the same page later.
- **Library.** One card for every build found, with the installed version, its state, and a button for the update. Its cover is a part of `xbs_splash.png` from your game folder; without that file the card shows the first letter of the build. Below it, Kerosene in each build.
- **Play and Launcher.** Each build has a Play button that starts the game with the launcher's settings, and a Launcher button where the build has one: Vodka's Quick Play (`vodka-launcher.exe --play`), `kelvaroq-cli.exe launch 1` for the first game of Kelvaroq's library, larp-more-better's `bin\launch.ps1` with the preset saved in its launcher, and LarpCity's `series-x.cmd` or `series-s.cmd` (LarpCity has no launcher). Tequila has only the Launcher button, because its launcher cannot start the game by itself.
- **Update all.** One button below the Library installs every stable update of the builds, one after the other, and then Kerosene wherever it is behind. Test builds stay a click of their own.
- **Fresh folder for larp-more-better.** larp-more-better asks for a new folder when its minor version changes (0.6 to 0.7). The Install dialog then has "Install into a fresh folder" ticked: VI Tools unpacks the release into a new folder, copies your saves, settings (including `lmb.toml`) and mods over, moves the shader caches over and puts the old folder into `Old installs` beside your builds. The new folder takes the old one's name, so shortcuts and the NVIDIA profile stay as they are. "Switch back" on the build's page swaps the two folders again, and Clean up removes older installs that Switch back no longer uses.
- **Running, shortcuts and storage.** A build whose game or launcher runs shows "Running", and its Play and Update buttons wait until it ends. "Desktop shortcut" on a build's page puts "GTA VI (<build>).lnk" on the desktop. The Storage card shows what the folder takes: shader cache, install backups, downloaded zips and shader caches the installed version no longer reads (larp-more-better's `cache-w5-experimental` and `cache-v06` once 0.7 runs). "Clean up" removes all of that except the newest install backup; VI Tools keeps the last three install backups on its own.
- **Uninstall.** Every build's page has an "Uninstall" button. It moves the build's folder to the Recycle Bin together with what the build left elsewhere: its folders in `Old installs`, its shortcuts on the desktop and in the Start menu and its own folders in `%LOCALAPPDATA%` and `%APPDATA%`. For Vodka installed with `VODKA-Setup.exe`, the installer's registry keys are deleted too. The dialog lists everything first. Folders another build still uses stay, for example `%LOCALAPPDATA%\larp`, and so do the NVIDIA driver profile and the notes Kerosene keeps in `%LOCALAPPDATA%\Kerosene`. Saves in the listed folders go to the Recycle Bin too, so copy them to another build on the Saves page if you want to keep them. Nothing is removed while the build runs or when the game itself is in one of the folders.
- **Update reminders.** VI Tools checks for updates at start and every hour while it is open. When there are new ones, its taskbar button flashes and the window title counts them.
- **Vodka is discontinued.** Its repository is blocked on GitHub and its mirror is gone, so it will not receive updates. VI Tools says so on its card and its page and no longer looks for releases. Play, saves, Kerosene, the NVIDIA profile and Uninstall still work.
- **Updates for every build.** Releases come from the project's GitHub repo, else from its mirror (`git.gtahub.st` for Vodka and larp-more-better, `git.kerosene.gg` for Kerosene). A mirror that splits a large zip into `.zip.001`, `.002` and so on (git.gtahub.st does) works too: VI Tools checks each part, joins them and checks the whole zip against the release's `SHA256SUMS.txt`. Only files from the project's own release pages are downloaded, and each is checked against the SHA-256 GitHub lists for it, or the release's `SHA256SUMS.txt` on a mirror. Without a checksum nothing is installed. The installed version is read from the build itself: `BUILD.txt` for both larps, the top of Vodka's `CHANGELOG.md`, and Kelvaroq's `RELEASE_NOTES.md`.
- **Your files stay.** An update of Vodka, Tequila, Kelvaroq or larp-more-better keeps the player's files (saves, cache, logs, mods, settings such as `launcher-config.json`, `options.ini` or `game-dir.txt`). Every file it replaces goes to `.vi-tools\backup` in the build's folder, and "Roll back" takes the last install back. Old replacement shaders in Vodka's `shader-replace` folder are removed, into the backup.
- **NVIDIA profile per build.** Shader heap and G-SYNC for `larp.exe`, `vodka.exe`, `tequila.exe`, `kelvaroq-engine.exe` and larp-more-better's `larp.exe` and `larp-znver5.exe`. The driver tells programs apart by file name only, so LarpCity and larp-more-better share one profile, which the page says. Kelvaroq's launcher sets its own heap, so VI Tools only sets G-SYNC there.
- **Add your own builds.** "+ Add" next to "Builds" in the sidebar, then "Other build by link", takes the link of a repository on GitHub, or on a Gitea or Forgejo server, and a name. VI Tools downloads the newest release that has a Windows zip into `Builds\<name>` and writes `.vi-tools\source.json` there, so the build is found and updated like the others, with its own NVIDIA profile for the programs in its folder and `bin` folder. Without a SHA-256 for the zip (GitHub's digest or a `SHA256SUMS.txt`) nothing is installed. Settings files (`.ini`, `.cfg`, `.env`) and the usual player folders (`data`, `cache`, `logs`, `mods`, `saves`, `screenshots`) are kept on updates. "Uninstall" on its page removes it again.
- **Kerosene in every build at once.** "Update Kerosene in all builds" installs the newest release wherever Kerosene is installed, and each build has its own Install button. For LarpCity, Vodka, Tequila (from Kerosene 0.15.0 on) and larp-more-better the release's own `install.bat` does the work, as Kerosene's `update.bat` does. Kerosene's installer does not know Kelvaroq, so there VI Tools copies the release's `mods` folder into `%LOCALAPPDATA%\Kelvaroq\mods` and keeps replaced files in `Kerosene-backup`. Kerosene and LarpCity's add-on loader both need `bin\xinput1_4.dll`, so VI Tools does not put one over the other. Builds added by link are left out, because VI Tools does not know how they load mods.
- **Saves.** Each build keeps its own saves in `<data>\7952987A\saves`: the `data` folder inside the build, else `%LOCALAPPDATA%\larp\data` (larp, its forks and Vodka's setup install), `%LOCALAPPDATA%\Kelvaroq\data` or `%APPDATA%\app.tequila.launcher\data`. The Saves page shows when each build was last saved and marks the newest. "Copy the newest saves to all builds" carries that build's saves over to the others, and "Use everywhere" does the same from any build you pick. Only the `saves` folder is copied, so each build keeps its `settings.ini` and `menu_style.ini`. The saves a build had go to `vi-tools-saves-<time>` beside its saves folder; VI Tools keeps the last five, and "Restore" puts the newest of them back. Builds whose game is running are skipped.

## LarpCity

- **Releases.** Lists the LarpCity releases for your card (NVIDIA, AMD, Intel Arc), shows which one is installed and installs the update or full package. Saves, cache, settings and `user.ps1` are never touched. Every replaced file goes to `.larp-updater\backup`, and scripts you edited are merged with the new version. The list and the downloads come from LarpCity's GitHub repo, [github.com/larpcity/larp](https://github.com/larpcity/larp/releases), which the team uses again. If GitHub cannot be reached, VI Tools takes them from LarpCity's own server, [git.larpcity.xyz](https://git.larpcity.xyz/larpcity/larp/releases), and says so above the list. Files from anywhere else are not downloaded. Each download is checked against the SHA-256 GitHub publishes, or on git.larpcity.xyz against the release's `SHA256SUMS.txt`.
- **NVIDIA profile.** Reads and sets the driver's shader heap for `larp.exe` (setting `0x001ABC0F`, 1024 or 2048 MiB), which prevents the `0x887A0005` crash. It works the same way as `larp.exe nv-profile`, in the profile `Larp (shader heap)`. G-SYNC for `larp.exe` can be turned off and back on. Writing needs administrator rights, and Windows asks once per change.
- **Frame generation for your card.** Detects the card and sets up what LarpCity's `FRAME-GENERATION.md` describes for it:
  - RTX 50: DLSS frame generation 2x to 6x as it is.
  - RTX 40: after checking that `bin\dlss` has DLSS-G 310.7 or newer, downloads [MFG Unlocker](https://github.com/dashdogy/MFG-Unlocker) 1.7.3 as `bin\winmm.dll` and NVIDIA Streamline 2.14.16 into `bin\streamline`, each checked against a pinned SHA-256, and sets `LARP_MFG_UNLOCKER` and `LARP_FG_BACKEND`. larp's built-in unlocker left RTX 40 cards at 2x. This is installed whatever multiplier is picked, so 3x to 6x can be switched on in the game at any time, and the app asks for it as long as a file is missing.
  - After a game start, the list also shows what larp itself reported about the MFG Unlocker in `logs\play.log`, for example "Ada ngx_mfg_gate patched" or "holding Ada at 2x". A switch that is on but does not take effect shows up there.
  - RTX 20/30: downloads [OptiScaler](https://github.com/optiscaler/OptiScaler) 0.9.5, [MFG Unlocker](https://github.com/dashdogy/MFG-Unlocker) 1.7.3 and NVIDIA Streamline 2.14.16 from their GitHub releases, each checked against a pinned SHA-256, installs only the files larp needs (OptiScaler as `dxgi.dll`, MFG Unlocker as `winmm.dll`), sets OptiScaler.ini to DLSS-G in and XeFG out, and sets `LARP_MFG_UNLOCKER` and `LARP_FG_BACKEND`. Replaced files are backed up, and Remove takes it all away again.
  - GTX, AMD and Intel: larp's MVFG or FSR frame generation.
  - In every case the F10 values (upscaler, frame generator, multiplier, Reflex) are written to larp's `settings.ini`, so the game starts set up.
- **Pacing backend.** On RTX 40 and 50, switches DLSS frame generation between larp's own NGX path and NVIDIA Streamline (see [larpcity/larp#3757](https://git.larpcity.xyz/larpcity/larp/issues/3757)) and shows where the setting comes from (`user.ps1`, `user.env`, `bin\launch.ps1` or the F10 menu).
- **Button icons.** On the Game page you choose which buttons the game shows: Auto (by the controller connected), Xbox, PlayStation or PC (keyboard keys). VI Tools writes the choice as `LARP_PROMPTS` to `user.ps1`.
- **Add-ons.** larp's offline store reports every add-on as not owned. On the Game page, "Set up" downloads [larp-mod-loader](https://github.com/Koscheiles/larp-mod-loader) 1.0.1 from its GitHub release, checked against a pinned SHA-256, and installs `bin\xinput1_4.dll` and `mods\xstore-durables.dll`. It writes the game's add-on Store IDs (`9PN4LLBR8RCH` Ultimate Edition Upgrade, `9PLVSSH8849X` Vintage Vice City Pack) to `mods\durables.txt` and keeps any IDs already there. The IDs go into that file because `bin\launch.ps1` clears every `LARP_*` variable, including `LARP_DURABLES`. After a game start, the page shows how many add-on checks the plugin answered as owned (from `mods\xstore-durables.log`). Remove deletes both DLLs. `larp.exe` is not changed.
- **What still needs doing.** Everything that waits for a click is orange: the buttons, the status pills, the sidebar and the recommended shader heap. Pills and the sidebar also show a warning sign. Green means done.
- **Old and new layout.** From LarpCity v1.3.1 on, your own launch lines belong in `Larp\user.ps1`. When you update from an older version, VI Tools moves your own `LARP_*` lines from `bin\launch.ps1` into `user.ps1`.
- **Checks itself.** Everything is read again at start, after each action and when you come back to the window.
- **Rollback.** "Roll back to vX" in the sidebar takes the last install back: the files it replaced come back from the backup and the files it added are removed. The version you leave is kept in `.larp-updater\backup`. Installing an older release always takes its full package, removes files that newer versions added and, when that version's `launch.ps1` does not read `user.ps1` yet, copies your `LARP_*` lines from `user.ps1` back into `launch.ps1`.
- **Updates itself.** On start, VI Tools asks the GitHub API for its own latest release and offers to install it, with the changelog. The download is verified against GitHub's SHA-256 before it replaces the running program. Click the version pill to check for updates by hand.

## Usage

1. Put `vi-tools.exe` in the folder that holds your builds (see the folder layout above). If it finds none, it opens Setup.
2. Start it. The Library shows every build and mod, the installed version and what needs attention.

Windows SmartScreen may warn on the first start because the program is not signed: click "More info", then "Run anyway".

VI Tools downloads the releases of LarpCity, Vodka, Tequila, Kelvaroq, larp-more-better and Kerosene from GitHub (from their mirrors `git.larpcity.xyz`, `git.gtahub.st` and `git.kerosene.gg` when GitHub is unreachable), and its own updates, the frame generation tools (NVIDIA Streamline, OptiScaler and MFG Unlocker) and larp-mod-loader from GitHub. No other data is sent. OptiScaler, MFG Unlocker, larp-mod-loader and Kerosene are third-party tools under their own licences, and Kerosene's `install.bat` runs from its verified release zip; the DLLs of MFG Unlocker and larp-mod-loader are not signed.

## Building

You need a Rust toolchain on Windows.

```sh
cargo build --release
```

The executable is written to `target/release/vi-tools.exe`. For a release, upload it under the name `vi-tools.exe`: the in-app updater looks for that asset and only offers releases whose asset has a SHA-256 digest.

## License

GPL-3.0-or-later, see `LICENSE`. The NVIDIA profile code is ported from LarpCity's `nvprofile.rs` (GPL-3.0-or-later). The Geist and Geist Mono fonts are under the SIL Open Font License 1.1, see `assets/fonts/OFL.txt`.
