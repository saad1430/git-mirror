# Building Git-Mirror from source

[Back to the README](../README.md) · [Contributing](CONTRIBUTING.md)

- [Desktop: Windows, Linux, macOS](#desktop-windows-linux-macos)
- [Android](#android)
- [Build options](#build-options)

First get the source:

```sh
git clone https://github.com/saad1430/git-mirror.git
cd git-mirror
```

## Desktop: Windows, Linux, macOS

### What you need

| System  | Needed |
|---------|--------|
| Windows | [Rust](https://rustup.rs) (stable). Its installer offers the Microsoft C++ build tools if they are missing. |
| macOS   | [Rust](https://rustup.rs) (stable) and Apple's command line tools (`xcode-select --install`). |
| Linux   | [Rust](https://rustup.rs) (stable), a C compiler, `make` and `perl`. OpenSSL is built along with the program. |

### Build and run

```sh
cargo run                 # debug build, started right away
cargo build --release     # optimized build: target/release/git-mirror
cargo test                # tests
```

Two things to know when you also use an installed Git-Mirror:

- **Only one copy runs at a time.** If one is running, `cargo run` brings that one to the front and quits. Close the
  installed one first.
- **Both use the same data.** To keep your own mirrors out of it, put an empty file named `git-mirror.db` next to the
  built program (`target/debug/`). It then keeps its data in that folder.

### Make a package

**Linux, `.deb`:**

```sh
cargo install cargo-deb
cargo deb -p git-mirror
```

**macOS, app and `.dmg`** (on a Mac):

```sh
cargo build --release
packaging/macos/bundle.sh target/release/git-mirror 0.10.4
```

The result is in `dist/`. The second value is the version.

**Windows** needs no package: `target/release/git-mirror.exe` is the whole program.

## Android

The app has two parts that are built one after the other: the Rust engine, then the Java app around it.

### What you need

- The Android SDK and NDK. Android Studio installs both. The project is built with platform `android-37.0`, build tools
  `36.0.0` and NDK `27.2.12479018`.
- Java 17
- Gradle 9.9.4
- The Rust target and `cargo-ndk`:

```sh
rustup target add aarch64-linux-android
cargo install cargo-ndk
```

### Choose how to sign it

Android only installs an update over an app that was signed with the **same key**.

| | Good for | Updating later |
|---|---|---|
| **No keystore** | Trying it once | Uninstall the app first, then install the new build |
| **Your own keystore** | A build you want to keep using | Install the new APK over the old one |

Your own build can't replace the published app, or the other way round: the keys differ. Uninstall one before
installing the other. That removes its data, so save a backup first (Settings, "Data").

#### Create a keystore (once)

Skip this if you build without one. `keytool` comes with Java and asks for your name and the passwords:

```sh
keytool -genkeypair -v -keystore git-mirror.jks -alias git-mirror -keyalg RSA -keysize 4096 -validity 36500
```

Keep `git-mirror.jks` and both passwords somewhere safe. Git ignores the file. If you lose it, later builds can't update
the installed app.

### Build it on macOS and Linux

Only with a keystore, in the same terminal and with the full path:

```sh
export ANDROID_KEYSTORE_FILE="/full/path/git-mirror.jks"
export ANDROID_KEYSTORE_PASSWORD="the keystore password"
export ANDROID_KEY_ALIAS="git-mirror"
export ANDROID_KEY_PASSWORD="the key password"
```

Then, in any case:

```sh
export ANDROID_NDK_HOME=/path/to/sdk/ndk/27.2.12479018
cargo ndk --platform 26 -t arm64-v8a -o android/app/src/main/jniLibs build --release -p git-mirror-android
gradle -p android assembleRelease -PversionName=0.10.4 -PversionCode=1
```

### Build it on Windows (PowerShell)

Only with a keystore, in the same window and with the full path:

```powershell
$env:ANDROID_KEYSTORE_FILE = "C:\full\path\git-mirror.jks"
$env:ANDROID_KEYSTORE_PASSWORD = "the keystore password"
$env:ANDROID_KEY_ALIAS = "git-mirror"
$env:ANDROID_KEY_PASSWORD = "the key password"
```

Then, in any case:

```powershell
$env:ANDROID_NDK_HOME = "C:\path\to\sdk\ndk\27.2.12479018"
cargo ndk --platform 26 -t arm64-v8a -o android/app/src/main/jniLibs build --release -p git-mirror-android
gradle -p android assembleRelease -PversionName=0.10.4 -PversionCode=1
```

### The version numbers

- `-PversionName` should match `version` in `Cargo.toml`.
- `-PversionCode` has to be higher than that of the build already on the phone.

### Install it

The APK is in `android/app/build/outputs/apk/release/`. Copy it to the phone and open it, or, with USB debugging on:

```sh
adb install -r android/app/build/outputs/apk/release/app-release.apk
```

## Build options

Set these as environment variables while building:

| Variable | What it does |
|----------|--------------|
| `GIT_MIRROR_GITHUB_CLIENT_ID` | The Client ID of your own GitHub OAuth App for "Sign in with GitHub". The OAuth App needs **Enable Device Flow** ticked; no client secret is used. The default is in `src/account.rs`. Without any, the apps only offer the token option. |
| `GIT_MIRROR_VERSION` | The version the program reports. Without it, local builds call themselves `<version>-dev`. |

Two devices only sync when they report the same version, so a local build does not pair up with a published one.
