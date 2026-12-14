# Git-Mirror by Saad1430

[![release](https://img.shields.io/github/v/release/saad1430/git-mirror?label=release&color=2ea44f)](https://github.com/saad1430/git-mirror/releases/latest)
[![Windows](https://img.shields.io/badge/Windows-supported-0078D4?logo=windows&logoColor=white)](#install)
[![Linux](https://img.shields.io/badge/Linux-supported-E95420?logo=linux&logoColor=white)](#install)
[![macOS](https://img.shields.io/badge/macOS-supported-555555?logo=apple&logoColor=white)](#install)

Git-Mirror copies the releases of a repository (files, notes, tags, code, and optionally issues and
pull requests) from GitHub, Codeberg or another Forgejo/Gitea server into a repository of your own,
and keeps it up to date.

Runs on **Windows**, **Linux** and **macOS**. It does not need Git to be installed.

## Install

| System  | Download                                              | Notes |
|---------|-------------------------------------------------------|-------|
| Windows | `Git-Mirror-<version>-windows-x64.zip`                | Unzip and run `git-mirror.exe`. SmartScreen may warn about an unsigned app: "More info", then "Run anyway". |
| Linux   | `git-mirror_<version>_amd64.deb` or `...linux-x64.tar.gz` | `sudo apt install ./git-mirror_*.deb`. The tarball holds the plain binary, a menu entry and the icon. |
| macOS   | `Git-Mirror-<version>-macos-arm64.dmg` (Apple Silicon) or `...macos-x86_64.dmg` (Intel) | Drag to Applications. The app is not notarized, so the first time: right-click, Open. |

First run: open **Settings**, follow the steps under **GitHub connection** to create a token, then add a
mirror on the **Mirrors** tab.

### What each system needs

- **Linux:** a desktop with OpenGL and X11 or Wayland. For the backup dialogs, `xdg-desktop-portal` (present on
  GNOME and KDE). To remember the token between runs, a Secret Service keyring (GNOME Keyring or KWallet).
  Metered-connection detection uses NetworkManager.
- **macOS:** 11 or newer. The token is remembered in the Keychain. Metered-connection detection is not available.
- **Windows:** 10 or newer.

### Feature differences

| Feature                       | Windows | Linux           | macOS |
|-------------------------------|:-------:|:---------------:|:-----:|
| Tray icon and tray menu       | yes     | no (Minimize)   | no (Minimize) |
| Remember token                | Credential Manager | Secret Service | Keychain |
| Metered-connection detection  | yes     | yes (NetworkManager) | no |
| Native file dialogs           | yes     | via xdg-desktop-portal | yes |

## Where your data lives

| System  | Folder |
|---------|--------|
| Windows | `%LOCALAPPDATA%\Git-Mirror\` |
| Linux   | `~/.local/share/Git-Mirror/` |
| macOS   | `~/Library/Application Support/Git-Mirror/` |

It holds `git-mirror.db` (mirrors, settings, history), `cache/` (local git copies), `stats/`, `logs/` (only if you
turn on "Keep logs") and `downloads/` (only for mirrors set to keep files). A `git-mirror.db` placed next to the
program switches Git-Mirror to portable mode; Settings can move your data there for you.

## Build from source

You need [Rust](https://rustup.rs) (stable). Nothing else on Windows and macOS. On Linux you also need a C compiler,
`make` and `perl` (OpenSSL is built in).

```sh
cargo run                 # debug build
cargo build --release     # optimized build, in target/release
cargo test                # tests
```

## Make a release (all systems)

1. Raise `version` in `Cargo.toml`.
2. Commit, then tag and push: `git tag v0.x.x && git push --tags`.
3. The workflow in `.github/workflows/release.yml` builds Windows, Linux and macOS (Apple Silicon and Intel)
   packages and attaches them to a GitHub release.

Packages can also be made by hand: `.deb` with `cargo install cargo-deb && cargo deb`, and the macOS app with
`packaging/macos/bundle.sh target/release/git-mirror <version>` (on a Mac).

## Android

Not included. See the notes in the project description: Git-Mirror's engine no longer needs a `git` program, which
removes the biggest obstacle, but an Android app also needs a touch-friendly interface, a background service and
Android storage and token handling.
