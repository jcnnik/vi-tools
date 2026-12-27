<p align="center"><img src="assets/icon.png" width="96" alt="VI Tools icon"></p>

# VI Tools

VI Tools is a small Windows app that keeps several builds of a game in one place. It installs them, keeps them up to date, starts them and carries your saves from one to the next.

![VI Tools with demo builds](assets/screenshot.png)

*Demo builds with placeholder names and pictures.*

## What it does

- **Play:** every build is a tile. Pick one and press Play.
- **Updates:** shows when a build has a new release and installs it, one at a time or all together.
- **Launcher:** if a build has a separate launcher, VI Tools installs it with the build and keeps it up to date, too.
- **Roll back:** VI Tools backs up what an install replaces, so you can go back to the version before it.
- **Saves:** shows which build has your newest progress and copies it to the others. The saves it replaces are backed up.
- **Mods:** keeps the mod menu at the same version in every build that supports it.
- **Graphics:** sets the shader heap and G-SYNC of each build in the NVIDIA driver.
- **Storage:** shows how much space a build takes and removes what is no longer needed.
- **Add build:** installs another build from the list, or from the link of a repository on GitHub, Gitea or Forgejo.

VI Tools contains no game files. You need your own copy of the game.

## How to use it

1. Download `vi-tools.exe` from the [latest release](https://github.com/jcnnik/vi-tools/releases/latest).
2. Put it in the folder that holds your builds, or in an empty one, and start it. There is nothing to install.
3. If it finds no build, choose your game folder and pick a build to install.

```
Games\
  vi-tools.exe
  Game\        your game files
  Builds\
    Build A\
    Build B\
```

Orange marks what still needs a click. VI Tools updates itself and asks first.

Windows may warn at the first start because the program is not signed: click "More info", then "Run anyway".

## Good to know

- Downloads are checked against the SHA-256 of their release. Without one, a build added by link is not installed.
- Only add builds you trust: their programs run with your rights.
- VI Tools sends no data about you. It only asks the release pages for new versions and downloads from them.
- For builds added by link, updates, Play and the graphics settings work. Mods need a build VI Tools knows, and saves are only found in a `data` folder inside the build.

## Build it yourself

You need Rust and the Visual Studio C++ build tools on Windows.

```sh
cargo build --release
```

The program is then in `target/release/vi-tools.exe`.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). Code from other projects is credited in the source files that contain it. The Geist fonts are under the SIL Open Font License 1.1, see [OFL.txt](assets/fonts/OFL.txt).
