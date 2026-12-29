<h1 align="center">Git Mirror</h1>

<p align="center">
  <img alt="Latest stable release" src="https://img.shields.io/github/v/release/saad1430/git-mirror?label=stable"> 
  <img alt="Windows" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20and%20test%20%28windows-x64%29&label=Windows"> 
  <img alt="Linux" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20and%20test%20%28linux-x64%29&label=Linux"> 
  <img alt="macOS" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20and%20test%20%28macos-arm64%29&label=macOS"> 
  <img alt="macOS Intel" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20and%20test%20%28macos-x64%29&label=macOS%20Intel"> 
  <img alt="Android" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20Android%20app&label=Android">
</p>

Git-Mirror copies the releases of a repository (files, notes, tags, code, and optionally issues and
pull requests) from GitHub, Codeberg or another Forgejo/Gitea server into a repository of your own,
and keeps it up to date. Repositories on [Radicle](https://radicle.xyz) can be mirrored too (code and tags).

Runs on **Windows**, **Linux**, **macOS** and **Android**.

## Install

| System  | Download | Notes |
|---------|----------|-------|
| Windows | `Git-Mirror-<version>-windows-x64.exe` | No installer: download and run. SmartScreen may warn about an unsigned app: "More info", then "Run anyway". |
| Linux   | `git-mirror_<version>_amd64.deb` or `...linux-x64.tar.gz` | `sudo apt install ./git-mirror_*.deb`. The tarball holds the plain binary, a menu entry and the icon. |
| macOS   | `Git-Mirror-<version>-macos-arm64.dmg` (Apple Silicon) or `...macos-x86_64.dmg` (Intel) | Drag to Applications. The app is not notarized, so the first time: right-click, Open. |
| Android | `Git-Mirror-<version>-android-arm64.apk` | Android 8.0 or newer, 64-bit. Open the file and allow installing from that source. |

First run: press **Sign in with GitHub**, enter the code shown on the GitHub page that opens, then add a mirror on
the **Mirrors** tab. Sign-in, and a classic personal access token, uses the `repo` and `workflow` scopes. Copying
issues and pull requests needs `repo`. On a fine-grained token that is **Issues** and **Pull requests**, both set to
read and write. Mirrored workflow files need `workflow` (fine-grained: **Workflows**, read and write). Without those
permissions the mirror still copies code and releases, and issues and pull requests are skipped. If you prefer a
token, the app links to a pre-filled GitHub page for a classic one.

**Tip: use the narrowest token you can.** Both "Sign in with GitHub" and a classic token with `repo` can write to *every*
repository you own, private ones included. A fine-grained personal access token limited to just your mirror
repositories (Contents and Workflows: read and write; Issues and Pull requests: read and write if you mirror those)
can only touch those repositories. Create the destination repositories first, because a fine-grained token may not be
allowed to create them for you.

Every release also publishes `SHA256SUMS.txt` so you can check your download.

**Updates:** every version looks for a newer release on start and every 24 hours while running (you can change that), with a system notification for each new version (Settings, "Updates"; it can be turned
off). It shows what is new; nothing is installed until you press **Update**. On Windows and for the Linux `.tar.gz`
the desktop app then downloads the new version, replaces itself and restarts, with your mirrors and settings kept
(the folder it runs from has to be writable; otherwise the error says so). For the Linux `.deb` and the macOS `.dmg`
it downloads the file and opens it with the system's installer. Android downloads the APK and asks Android to
install it. Tick "Include pre-releases" to also be offered release candidates (such as `0.7.0-rc1`).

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
| Tray icon and tray menu       | <abbr title="yes">✅</abbr> | <abbr title="no">❌</abbr> (Minimize) | <abbr title="no">❌</abbr> (Minimize) | <abbr title="no">❌</abbr> |
| Remember the token            | Credential Manager | Secret Service | Keychain | app-private storage |
| Metered-connection detection  | <abbr title="yes">✅</abbr> | <abbr title="yes">✅</abbr> (NetworkManager) | <abbr title="no">❌</abbr> | <abbr title="yes">✅</abbr> (mobile data, metered Wi-Fi) |
| Battery-saver detection       | <abbr title="yes">✅</abbr> | <abbr title="yes">✅</abbr> (power-profiles-daemon) | <abbr title="yes">✅</abbr> (Low Power Mode) | <abbr title="yes">✅</abbr> |
| Backup export / import        | file dialogs | file dialogs (portal) | file dialogs | JSON file, share sheet or paste |
| Log file                      | logs folder | logs folder | logs folder | kept in the app; Save or Share it from Settings |
| "Keep files" for a mirror     | <abbr title="yes">✅</abbr> | <abbr title="yes">✅</abbr> | <abbr title="yes">✅</abbr> | <abbr title="no">❌</abbr> (no folder you could reach) |
| Runs in the background        | tray    | window open | window open | foreground service |

### Mirroring from Radicle

Paste the repository's link from radicle.network as the source, for example
`https://radicle.network/nodes/iris.radicle.network/rad%3Az2K8fticzSEZb5PF9YDFk2GHY3V3b`. The seed node in the link is
the one Git-Mirror fetches from. The seed node's own address works as well:
`https://iris.radicle.network/z2K8fticzSEZb5PF9YDFk2GHY3V3b.git`. A bare `rad:` id is not enough, because it doesn't say
which seed node has the repository.

Radicle has no releases, so a Radicle mirror copies the code (the default branch) and all tags. Issues and patches are
not copied.

### Quit after the next check

Settings, "This session" (desktop) or "This session" (Android) has **Quit after the next check**. It is for this run only:
it is off every time Git-Mirror starts. Once a check has finished (or, when none is running, the next one), a countdown
of 60 seconds starts. Cancel it from the message on screen (Android: or the notification) and Git-Mirror stays open and
the switch goes back to off. If you do nothing, Git-Mirror closes without asking anything. A check you stop yourself
does not start the countdown, and a new check starting during it pauses it until that check is over too.

### Managing mirrors

- **Remove several at once:** desktop, press **Select**, tick the mirrors, then **Remove selected**. Android: top-right menu, **Select mirrors to remove** (or "Select several to remove" in a mirror's menu).
- **Clear the cache:** Settings has a **Clear cache** button (desktop: "Kept files and data"; Android: Troubleshooting). It deletes the local git copies; every mirror downloads its code again on its next check. It is refused while a check is running.
- **Issues and pull requests** are copied after the code and releases of every mirror have been checked. They never hold up the schedule: when the next scheduled check is due, or you press "Check now" on a mirror, copying steps aside, keeps what it already copied, and carries on afterwards.
- **Android:** tap a mirror to open or copy its source or destination link, or delete it. Press and hold a mirror, then move it, to change the order mirrors are checked in. A switched-off mirror is shown as a short card in portrait.
- **Android, swipe actions:** swipe a mirror's card right or left to run an action on it. Settings, "Mirror list" sets what each direction does: check now (right, by default), turn on or off (left, by default), open either repo, turn issue copying on or off, start selecting several, or remove (which always asks first), or nothing.

### Android notes

- **Background:** while the app is installed and started, a notification shows that Git-Mirror is running. That
  is what lets Android keep checking on schedule with the screen off. Leaving the app with Back or Home keeps
  mirroring going.
- **Shutting down:** **Shutdown** (in the notification, the top-right menu, or at the bottom of Settings) stops any
  running check, ends the background service, removes the notification and closes the app. Opening the app again
  starts it again.
- **The notification** shows what Git-Mirror is doing right now (the mirror, the step and a progress bar) and
  has **Check now**, which checks every enabled mirror, next to **Shutdown**. When the connection is metered or battery
  saver is on, and you asked Git-Mirror to hold back for that, **Check now** in the notification says so instead
  of checking; the button in the app asks first.
- **Pull to check:** pull the Mirrors page down from the top to check every mirror.
- **Battery savers:** some phone makers kill background apps aggressively. If checks stop, exclude Git-Mirror
  from battery optimization in the system settings (see https://dontkillmyapp.com for your brand). A sleeping phone
  is woken for the next scheduled check and kept awake while a check runs. In Doze, Android can still hold back
  the network until a maintenance window unless Git-Mirror is set to "Unrestricted" for battery use.
- **Battery saver and metered:** Settings has "Skip scheduled checks while battery saver is on" (desktop too) and
  "Skip scheduled checks on mobile data and metered Wi-Fi". Both are off until you turn them on.
- **Start-up check:** turn on "Don't check when the app starts" (desktop too) to open Git-Mirror without running a
  check. The first check then happens on schedule, or when you press Check now. Off by default.
- **Play Protect asks to scan, or warns, on every install and update:** Git-Mirror comes as an APK, not from Google
  Play, and Play Protect treats each new APK as an app it has not seen. Keeping the same signing key for every
  release (see "Build the Android app yourself") is needed for updates, but it does not make Play Protect stop
  asking. Pick one:
  - Tap **More details**, then **Install anyway** each time.
  - Turn the prompt off for the phone, once: Google Play, your profile picture, **Play Protect**, the gear icon,
    switch off **Scan apps with Play Protect**. (Turn it back on later if you like; installed apps stay.)
  - Install from a computer instead, which skips the on-phone prompt: enable USB debugging, run
    `adb shell settings put global verifier_verify_adb_installs 0` once, then
    `adb install -r Git-Mirror-VERSION-android-arm64.apk` for each update.
  Google is also starting to require sideloaded apps to come from a verified developer. Registering the package name
  and signing key through a free hobbyist account for limited distribution is the way to avoid that warning for your
  own builds.
- **The token** is kept in the app's private storage, which other apps cannot read. Android cloud backup is
  switched off for the app so the token is never copied off the phone.
- **Updating:** install a newer APK over the old one. This only works if both were signed with the same key
  (see "Build the Android app yourself").

## Two devices on one network

Sync the mirror list between, say, a PC and a phone, and control one from the other.

1. On one device, open **Devices** and turn on **Share this device**. It shows a code and a QR code.
2. On the other one, leave it off. Its Devices page lists the shared devices on the network: press **Connect** and
   enter the code. On Android you can scan the QR code instead.

A shared device never connects to another one itself. Both must run the same version of Git-Mirror: if they don't,
nothing is synced and both say which one to update.

The connecting device chooses what to sync: mirrors, settings, stats and history, and the GitHub sign-in (off by
default, and the sharing device must allow it). Caches are not copied: each device downloads its own. Sharing uses
TCP and UDP port 47615. Traffic is encrypted with the pairing code; while a
device is shared, others on the network can see its name and version without the code. Give one device a long check interval, so both
don't push to the same repo at once.

## Where your data lives

| System  | Folder |
|---------|--------|
| Windows | `%LOCALAPPDATA%\Git-Mirror\` |
| Linux   | `~/.local/share/Git-Mirror/` |
| macOS   | `~/Library/Application Support/Git-Mirror/` |
| Android | the app's private folder (removed when the app is uninstalled) |

It holds `git-mirror.db` (mirrors, settings, history), `cache/` (local git copies; Settings has a **Clear cache** button), `stats/`, `logs/` (only if you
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

A `.deb` can be built with `cargo install cargo-deb && cargo deb -p git-mirror`. On a Mac,
`packaging/macos/bundle.sh target/release/git-mirror <version>` builds the app.

The project is a library (`src/lib.rs`) shared by the desktop program (`src/main.rs`) and the Android app.
On Android the screens are native Material 3 (Java, `android/app`); they talk to the Rust engine
(`android/native`, `src/controller.rs`) through two JNI calls with JSON requests and answers.

"Sign in with GitHub" uses GitHub's device flow and needs the Client ID of a GitHub OAuth App with **Enable Device
Flow** ticked (no client secret is used). It is set in `src/account.rs`, or at build time with the
`GIT_MIRROR_GITHUB_CLIENT_ID` environment variable. Without one, the apps only offer the token option.

### Build the Android app yourself

You need the Android SDK and NDK (Android Studio installs both), Java 17, and Gradle 9.9.4.

```sh
rustup target add aarch64-linux-android
cargo install cargo-ndk
```

#### Without a keystore (warning: this APK cannot be updated; uninstall and reinstall for every new build)

Leave the signing variables unset. The APK is signed with Android's debug key and installs once. A later build
cannot replace it. Uninstall Git-Mirror, then install the new APK.

On macOS and Linux:

```sh
export ANDROID_NDK_HOME=/path/to/sdk/ndk/27.2.12479018
cargo ndk --platform 26 -t arm64-v8a -o android/app/src/main/jniLibs build --release -p git-mirror-android
gradle -p android assembleRelease -PversionName=0.8.0 -PversionCode=1
```

On Windows PowerShell:

```powershell
$env:ANDROID_NDK_HOME = "C:\path\to\sdk\ndk\27.2.12479018"
cargo ndk --platform 26 -t arm64-v8a -o android/app/src/main/jniLibs build --release -p git-mirror-android
gradle -p android assembleRelease -PversionName=0.8.0 -PversionCode=1
```

`-PversionName` should match `version` in `Cargo.toml`. The APK is written to
`android/app/build/outputs/apk/release/`.

#### With a keystore, so a later APK can update the installed app

Android installs an update over the copy already on the phone only when the new APK is signed with the same key.
Create one keystore and reuse it for every build you want to install as an update. `keytool` comes with Java and
asks for your name, a keystore password, and a key password:

```sh
keytool -genkeypair -v -keystore git-mirror.jks -alias git-mirror -keyalg RSA -keysize 4096 -validity 36500
```

Keep `git-mirror.jks` and both passwords somewhere safe. The file is ignored by git. If you lose it, Android will
not accept a later APK as an update, and the phone will ask you to uninstall first.

In the same terminal, point the build at that keystore. Use the full path. On macOS and Linux:

```sh
export ANDROID_KEYSTORE_FILE="/full/path/git-mirror.jks"
export ANDROID_KEYSTORE_PASSWORD="the keystore password"
export ANDROID_KEY_ALIAS="git-mirror"
export ANDROID_KEY_PASSWORD="the key password"
export ANDROID_NDK_HOME=/path/to/sdk/ndk/27.2.12479018

cargo ndk --platform 26 -t arm64-v8a -o android/app/src/main/jniLibs build --release -p git-mirror-android
gradle -p android assembleRelease -PversionName=0.8.0 -PversionCode=1
```

On Windows PowerShell, set the same names before those two build commands:

```powershell
$env:ANDROID_KEYSTORE_FILE = "C:\full\path\git-mirror.jks"
$env:ANDROID_KEYSTORE_PASSWORD = "the keystore password"
$env:ANDROID_KEY_ALIAS = "git-mirror"
$env:ANDROID_KEY_PASSWORD = "the key password"
$env:ANDROID_NDK_HOME = "C:\path\to\sdk\ndk\27.2.12479018"
```

`-PversionName` should match `version` in `Cargo.toml`. Each APK you install over an older one needs a higher
`-PversionCode` than the build already on the phone, and the same keystore. The APK is written to
`android/app/build/outputs/apk/release/`.
