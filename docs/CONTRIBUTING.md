# Contributing to Git-Mirror

[Back to the README](../README.md) · [Building from source](building.md)

Bug reports, ideas and code are all welcome.

- [Reporting a bug](#reporting-a-bug)
- [Suggesting something](#suggesting-something)
- [Changing the code](#changing-the-code)
- [How the project is put together](#how-the-project-is-put-together)
- [Conventions](#conventions)
- [How a release is made](#how-a-release-is-made) (maintainers)

## Reporting a bug

[Open an issue](https://github.com/saad1430/git-mirror/issues) and include:

1. The Git-Mirror version (Settings, "Updates") and your system.
2. What you did, what you expected and what happened instead.
3. The lines around the problem from the **Console** tab (Android: **Activity**). For a longer problem, turn on
   **Keep a log file** under Settings, "Troubleshooting", and attach the file.

Logs contain repository names and errors, never your token. Check them before posting if your mirrors are private.

**Is it a security problem?** Don't describe it in a public issue. Open one that only asks for a private way to get in
touch.

## Suggesting something

Open an issue that says what you want to be able to do and why. For a larger change, please wait for an answer before
writing the code, so that no work is wasted.

## Changing the code

1. **Fork** the repository and clone your fork.
2. **Make a branch** from `main`, such as `fix/short-description` or `feat/short-description`.
3. **Get it running:** see [Building from source](building.md).
4. **Make the change.** Add a test when it can be tested without a network or a window.
5. **Check it:**

   ```sh
   cargo test
   cargo clippy --all-targets
   ```

   `cargo clippy` should not report more than before your change. Two tests need the internet and are skipped; run
   them with `cargo test -- --ignored` if you touch what they cover.
6. **Try it in the app**, on the system it affects. Say in the pull request what you tried and what you could not.
7. **Open a pull request** against `main` that says what changes for the user and why.

CI then builds and tests it on Windows, Linux and macOS, and builds the Android app. The finished files are attached to
the run, so the Android app can be tried even without an Android setup of your own.

Did you change something that users see? Then update the [README](../README.md) in the same pull request.

## How the project is put together

One Rust library does the work. The desktop program and the Android app are two sets of screens on top of it.

```
src/            the library, with the desktop screens
android/native  passes requests from Java to the library (JNI)
android/app     the Android screens (Java, Material 3)
packaging       the Linux menu entry, the macOS bundle, and the version script for CI
assets          icons
docs            these pages
```

On Android the screens call the engine through a single function with a method name and JSON arguments, and get JSON
back. `src/controller.rs` lists every request.

### Where to look in `src/`

| Topic | Files |
|-------|-------|
| **Mirroring** | `sync.rs` (the engine: schedule, code, releases), `gitops.rs` (git, through libgit2), `cache.rs` (the local copies), `issues.rs` (issues and pull requests) |
| **Data** | `store.rs` (SQLite: mirrors, settings, what was copied), `config.rs` (reading source links, keeping the token), `stats.rs` |
| **Screens** | `app.rs` and `desktop.rs` (desktop), `controller.rs` and `android.rs` (Android) |
| **Desktop window** | `tray.rs`, `window.rs` (position), `single.rs` (one copy at a time), `notify.rs` |
| **Several devices** | `lan.rs` (finding, connecting, syncing), `pair.rs` (the 6-digit code), `live.rs` (console and status on both) |
| **GitHub account** | `account.rs` |
| **Updates** | `update.rs` |
| **System state** | `metered.rs`, `battery.rs`, `platform.rs`, `timefmt.rs`, `selfquit.rs`, `bell.rs` (waiting without polling) |
| **Error messages** | `errors.rs` |

Each file starts with a comment that explains what it is for and why it works the way it does.

## Conventions

- **Words on screen** are plain and short. An error says what to do about it. `errors.rs` turns technical errors into
  such sentences.
- **Desktop and Android** should offer the same, unless the system makes that impossible. If a change only covers one of
  them, say so in the pull request.
- **Comments** explain why, not what.
- **The token** never goes into a log, a backup, or to any server other than GitHub. Between devices it moves only when
  the user allowed it on both.
- **GitHub's limits:** everything that writes in bulk has to be slow on purpose. See the top of `issues.rs`.
- **Dependencies:** add one only when it saves real work. Commit `Cargo.lock` with it, as CI builds with `--locked`.

## How a release is made

For maintainers. CI (`.github/workflows/ci.yml`) builds, packages and publishes everything.

| Push | Result |
|------|--------|
| A branch in a pull request, or `main` | Builds and tests only |
| `test` or `dev` | Also publishes the next pre-release, such as `v0.10.5-rc1` |
| A tag such as `v0.10.5` | Also publishes the release |

**To publish a version:**

1. Raise `version` in `Cargo.toml`, and run `cargo check` so that `Cargo.lock` follows.
2. Merge it into `main` and wait until CI has passed.
3. Tag that commit and push the tag. It has to match the version in `Cargo.toml`:

   ```sh
   git tag v0.10.5
   git push origin v0.10.5
   ```

If a macOS job is cancelled because GitHub had no machine free, use **Re-run failed jobs** on the run.

**Signing the Android app:** published builds need these repository secrets, or CI stops. The keystore is made as
described in [Create a keystore](building.md#create-a-keystore-once).

| Secret | Value |
|--------|-------|
| `ANDROID_KEYSTORE_BASE64` | The keystore file, encoded with base64 |
| `ANDROID_KEYSTORE_PASSWORD` | The keystore password |
| `ANDROID_KEY_ALIAS` | The alias, such as `git-mirror` |
| `ANDROID_KEY_PASSWORD` | The key password |

The same keystore has to be used for every release: with another one, nobody can update the app they have installed.
