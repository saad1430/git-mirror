# Git-Mirror by Saad1430

[![release](https://img.shields.io/github/v/release/saad1430/git-mirror?label=release&color=2ea44f)](https://github.com/saad1430/git-mirror/releases/latest)
[![Windows](https://img.shields.io/github/actions/workflow/status/saad1430/git-mirror/windows.yml?logo=windows&logoColor=white&label=Windows)](https://github.com/saad1430/git-mirror/actions/workflows/windows.yml)
[![Linux](https://img.shields.io/github/actions/workflow/status/saad1430/git-mirror/linux.yml?logo=linux&logoColor=white&label=Linux)](https://github.com/saad1430/git-mirror/actions/workflows/linux.yml)
[![macOS](https://img.shields.io/github/actions/workflow/status/saad1430/git-mirror/macos.yml?logo=apple&logoColor=white&label=macOS)](https://github.com/saad1430/git-mirror/actions/workflows/macos.yml)
[![Android](https://img.shields.io/github/actions/workflow/status/saad1430/git-mirror/android.yml?logo=android&logoColor=white&label=Android)](https://github.com/saad1430/git-mirror/actions/workflows/android.yml)

Git-Mirror copies the releases of a repository (files, notes, tags, code, and optionally issues and
pull requests) from GitHub, Codeberg or another Forgejo/Gitea server into a repository of your own,
and keeps it up to date.

Runs on **Windows**, **Linux**, **macOS** and **Android** (arm64, Android 8 or newer). It does not need Git to be installed.
The badges above show whether the latest build for that system is passing or failing. The macOS badge tracks the
Apple Silicon build. Tagged releases also include an Intel package.

## Install

| System  | Download                                              | Notes |
|---------|-------------------------------------------------------|-------|
| Windows | `Git-Mirror-<version>-windows-x64.zip`                | Unzip and run `git-mirror.exe`. SmartScreen may warn about an unsigned app: "More info", then "Run anyway". |
| Linux   | `git-mirror_<version>_amd64.deb` or `...linux-x64.tar.gz` | `sudo apt install ./git-mirror_*.deb`. The tarball holds the plain binary, a menu entry and the icon. |
| macOS   | `Git-Mirror-<version>-macos-arm64.dmg` (Apple Silicon) or `...macos-x86_64.dmg` (Intel) | Drag to Applications. The app is not notarized, so the first time: right-click, Open. |
| Android | `Git-Mirror-<version>-android-arm64.apk`              | Open the file and allow install from your browser. Updates from this repo install over the previous one. Allow the notification so checks keep running after you leave the app. |

First run: open **Settings**, follow the steps under **GitHub connection** to create a token, then add a
mirror on the **Mirrors** tab.

### What each system needs

- **Linux:** a desktop with OpenGL and X11 or Wayland. For the backup dialogs, `xdg-desktop-portal` (present on
  GNOME and KDE). To remember the token between runs, a Secret Service keyring (GNOME Keyring or KWallet).
  Metered-connection detection uses NetworkManager.
- **macOS:** 11 or newer. The token is remembered in the Keychain. Metered-connection detection is not available.
- **Windows:** 10 or newer.
- **Android:** 8 or newer, arm64. The token is a file in the app's private storage. Backup and restore use
  `git-mirror-backup.json` in that same folder. The window wraps its controls so a phone can reach them.
  A notification stays up so scheduled checks continue after you leave the app and after a reboot. Android may
  pause them while the phone sleeps, and a battery restriction stops them until you open Git-Mirror again.

### Feature differences

| Feature                       | Windows | Linux           | macOS | Android |
|-------------------------------|:-------:|:---------------:|:-----:|:-------:|
| Tray icon and tray menu       | yes     | no (Minimize)   | no (Minimize) | no (Minimize) |
| Remember token                | Credential Manager | Secret Service | Keychain | app private storage |
| Metered-connection detection  | yes     | yes (NetworkManager) | no | no |
| Native file dialogs           | yes     | via xdg-desktop-portal | yes | no |
| Checks after the window closes | while it is in the tray | no | no | yes, with a notification |

## Where your data lives

| System  | Folder |
|---------|--------|
| Windows | `%LOCALAPPDATA%\Git-Mirror\` |
| Linux   | `~/.local/share/Git-Mirror/` |
| macOS   | `~/Library/Application Support/Git-Mirror/` |
| Android | the app's private storage |

It holds `git-mirror.db` (mirrors, settings, history), `cache/` (local git copies), `stats/`, `logs/` (only if you
turn on "Keep logs") and `downloads/` (only for mirrors set to keep files). A `git-mirror.db` placed next to the
program switches Git-Mirror to portable mode; Settings can move your data there for you. Portable mode is a desktop
feature. On Android the database always stays in the app's private storage.

## Build from source

You need [Rust](https://rustup.rs) (stable). Nothing else on Windows and macOS. On Linux you also need a C compiler,
`make` and `perl` (OpenSSL is built in).

```sh
cargo run                 # debug build
cargo build --release     # optimized build, in target/release
cargo test                # tests
```

### Android

You also need a JDK 17 or newer, the Android SDK (platform 35 and build-tools 35), NDK r27, and cargo-apk:

```sh
rustup target add aarch64-linux-android
cargo install cargo-apk --version 0.10.0 --locked
export ANDROID_HOME=... ANDROID_NDK_ROOT=...
bash packaging/android/build-apk.sh
```

That script compiles the background service into the APK, signs it with the keystore in `packaging/android/`,
and stops if the package is missing the service or the native library. The APK is
`dist/Git-Mirror-<version>-android-arm64.apk`. The key is in the repository so a build from these sources can
update an install from a GitHub release.

Tagged releases run the same script. The release is published only after that APK is attached and the same
checks pass. Install APKs from the releases page.
