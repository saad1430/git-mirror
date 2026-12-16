# Git-Mirror by Saad1430

Git-Mirror copies the releases of a repository (files, notes, tags, code, and optionally issues and
pull requests) from GitHub, Codeberg or another Forgejo/Gitea server into a repository of your own,
and keeps it up to date.

Runs on **Windows**, **Linux**, **macOS** and **Android**. It does not need Git to be installed.

## Install

| System  | Download | Notes |
|---------|----------|-------|
| Windows | `Git-Mirror-<version>-windows-x64.exe` | No installer: download and run. SmartScreen may warn about an unsigned app: "More info", then "Run anyway". |
| Linux   | `git-mirror_<version>_amd64.deb` or `...linux-x64.tar.gz` | `sudo apt install ./git-mirror_*.deb`. The tarball holds the plain binary, a menu entry and the icon. |
| macOS   | `Git-Mirror-<version>-macos-arm64.dmg` (Apple Silicon) or `...macos-x86_64.dmg` (Intel) | Drag to Applications. The app is not notarized, so the first time: right-click, Open. |
| Android | `Git-Mirror-<version>-android-arm64.apk` | Android 8.0 or newer, 64-bit. Open the file and allow installing from that source. |

First run: press **Sign in with GitHub**, enter the code shown on the GitHub page that opens, then add a mirror on
the **Mirrors** tab. If you prefer, you can paste a personal access token instead (with the `repo` and `workflow`
scopes); the app links to a pre-filled GitHub page for that.

**Tip: use the narrowest token you can.** Both "Sign in with GitHub" and a classic token with `repo` can write to *every*
repository you own, private ones included. A fine-grained personal access token limited to just your mirror
repositories (Contents and Workflows: read and write; add Issues and Pull requests if you mirror those) can only touch those
repositories. Create the destination repositories first, because a fine-grained token may not be allowed to create
them for you. Every release also publishes `SHA256SUMS.txt` to check
your download.

**Updates:** every version looks for a newer release on start and once a day (Settings, "Updates"; it can be turned
off). It shows what is new and opens the right download for your system; nothing is installed without you. Tick
"Include pre-releases" to also be offered release candidates (such as `0.7.0-rc1`).

### What each system needs

- **Windows:** 10 or newer.
- **macOS:** 11 or newer. The token is remembered in the Keychain.
- **Linux:** a desktop with OpenGL and X11 or Wayland. For the backup dialogs, `xdg-desktop-portal` (present on
  GNOME and KDE). To remember the token, a Secret Service keyring (GNOME Keyring or KWallet).
- **Android:** 8.0+. Android may ask to show notifications: allow it, because mirroring in the background
  needs the small "Git-Mirror is running" notification.

### Feature differences

| Feature                       | Windows | Linux | macOS | Android |
|-------------------------------|:-------:|:-----:|:-----:|:-------:|
| Tray icon and tray menu       | yes     | no (Minimize) | no (Minimize) | no |
| Remember the token            | Credential Manager | Secret Service | Keychain | app-private storage |
| Metered-connection detection  | yes     | yes (NetworkManager) | no | yes (mobile data, metered Wi-Fi) |
| Backup export / import        | file dialogs | file dialogs (portal) | file dialogs | JSON file, share sheet or paste |
| Log file                      | logs folder | logs folder | logs folder | kept in the app; Save or Share it from Settings |
| "Keep files" for a mirror     | yes     | yes   | yes   | no (no folder you could reach) |
| Runs in the background        | tray    | window open | window open | foreground service |

### Android notes

- **Background:** while the app is installed and started, a notification shows that Git-Mirror is running. That
  is what lets Android keep checking on schedule with the screen off. Leaving the app with Back or Home keeps
  mirroring going.
- **Quitting:** **Quit Git-Mirror** (in the notification, the top-right menu, or at the bottom of Settings) stops any
  running check, ends the background service, removes the notification and closes the app. Opening the app again
  starts it again.
- **Battery savers:** some phone makers kill background apps aggressively. If checks stop, exclude Git-Mirror
  from battery optimization in the system settings (see https://dontkillmyapp.com for your brand).
- **Metered:** turn on "Skip scheduled checks on a metered connection" in Settings to avoid using mobile data.
- **The token** is kept in the app's private storage, which other apps cannot read. Android cloud backup is
  switched off for the app so the token is never copied off the phone.
- **Updating:** install a newer APK over the old one. This only works if both were signed with the same key
  (see "Signing the Android app").

## Where your data lives

| System  | Folder |
|---------|--------|
| Windows | `%LOCALAPPDATA%\Git-Mirror\` |
| Linux   | `~/.local/share/Git-Mirror/` |
| macOS   | `~/Library/Application Support/Git-Mirror/` |
| Android | the app's private folder (removed when the app is uninstalled) |

It holds `git-mirror.db` (mirrors, settings, history), `cache/` (local git copies), `stats/`, `logs/` (only if you
turn on "Keep logs") and `downloads/` (only for mirrors set to keep files). On desktop, a `git-mirror.db` placed next
to the program switches Git-Mirror to portable mode; Settings can move your data there for you.

## Build from source

You need [Rust](https://rustup.rs) (stable). Nothing else on Windows and macOS. On Linux you also need a C compiler,
`make` and `perl` (OpenSSL is built in).

```sh
cargo run                 # debug build
cargo build --release     # optimized build, in target/release
cargo test                # tests
```

The project is a library (`src/lib.rs`) shared by the desktop program (`src/main.rs`) and the Android app.
On Android the screens are native Material 3 (Java, `android/app`); they talk to the Rust engine
(`android/native`, `src/controller.rs`) through two JNI calls with JSON requests and answers.

"Sign in with GitHub" uses GitHub's device flow and needs the Client ID of a GitHub OAuth App with **Enable Device
Flow** ticked (no client secret is used). It is set in `src/account.rs`, or at build time with the
`GIT_MIRROR_GITHUB_CLIENT_ID` environment variable. Without one, the apps only offer the token option.

### Build the Android app yourself

You need the Android SDK and NDK (Android Studio installs both), Java 17, Gradle 8.11+, and:

```sh
rustup target add aarch64-linux-android
cargo install cargo-ndk
export ANDROID_NDK_HOME=/path/to/sdk/ndk/27.2.12479018
cargo ndk --platform 26 -t arm64-v8a -o android/app/src/main/jniLibs build --release -p git-mirror-android
cd android && gradle assembleRelease      # the APK appears in app/build/outputs/apk/release/
```

Without a signing key the APK is signed with Android's debug key, which is fine for your own phone.

## Make a release (all systems)

1. Raise `version` in `Cargo.toml` (the Android app takes its version from there too).
2. For a stable release, commit on `main`, then tag and push: `git tag v0.6.1 && git push --tags`.
   The tag must be `v` plus the version in `Cargo.toml`.
3. For a pre-release, push the `test` or `dev` branch. The workflow publishes the next pre-release for that
   version (`v0.6.1-rc1`, then `v0.6.1-rc2`, and so on) and marks it as a pre-release, so it does not replace
   the latest stable release. A pre-release tag pushed by hand is accepted only when that commit is on `test` or
   `dev` and not on `main`.
4. `.github/workflows/ci.yml` builds and tests Windows, Linux, macOS (Apple Silicon and Intel) and Android, and
   attaches everything, plus checksums, to the GitHub release. It also runs on every push to `main` and on pull
   requests, without publishing anything.

### Signing the Android app

Android only updates an app in place when the new APK is signed with the same key as the old one. Without a key in
the repository, every build gets a different throwaway key. To get a stable one:

```sh
keytool -genkeypair -v -keystore git-mirror.jks -alias git-mirror -keyalg RSA -keysize 4096 -validity 36500
base64 -w0 git-mirror.jks        # on macOS: base64 -i git-mirror.jks
```

Keep `git-mirror.jks` and its passwords somewhere safe (losing them means users must uninstall first). Then add
these four **repository secrets** (Settings, Secrets and variables, Actions) and the next build uses them:

| Secret | Value |
|--------|-------|
| `ANDROID_KEYSTORE_BASE64` | the base64 text from the command above |
| `ANDROID_KEYSTORE_PASSWORD` | the keystore password |
| `ANDROID_KEY_ALIAS` | `git-mirror` |
| `ANDROID_KEY_PASSWORD` | the key password |

Other packages can also be made by hand: `.deb` with `cargo install cargo-deb && cargo deb -p git-mirror`, and the
macOS app with `packaging/macos/bundle.sh target/release/git-mirror <version>` (on a Mac).
