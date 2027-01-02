<h1 align="center">Git Mirror</h1>

<p align="center">
  <b>Keep your own copy of any GitHub or Codeberg project, always up to date.</b>
</p>

<p align="center">
  <img alt="Latest stable release" src="https://img.shields.io/github/v/release/saad1430/git-mirror?label=stable"> 
  <img alt="Windows" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20and%20test%20%28windows-x64%29&label=Windows"> 
  <img alt="Linux" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20and%20test%20%28linux-x64%29&label=Linux"> 
  <img alt="macOS" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20and%20test%20%28macos-arm64%29&label=macOS"> 
  <img alt="macOS Intel" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20and%20test%20%28macos-x64%29&label=macOS%20Intel"> 
  <img alt="Android" src="https://img.shields.io/github/check-runs/saad1430/git-mirror/main?nameFilter=Build%20Android%20app&label=Android">
</p>

<p align="center">
  <a href="https://github.com/saad1430/git-mirror/releases/latest"><b>Download</b></a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#questions-and-problems">Questions and problems</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="#contribute">Contribute</a>
</p>

Projects get deleted, renamed or taken down. Git-Mirror copies the ones you care about into **your own GitHub
repositories** and checks regularly for anything new. You pick a project once; the rest happens by itself.

**What it copies**

- The code (the default branch) and all tags
- Every release, with its files and notes
- Issues and pull requests, if you want them

**Where from**

- GitHub, Codeberg and other Forgejo or Gitea servers
- [Radicle](https://radicle.xyz) (code and tags only, because Radicle has no releases)

It runs on **Windows, Linux, macOS and Android**. You don't need to have Git installed.

**On this page:** [Install](#install) · [Get started](#get-started) · [Everyday use](#everyday-use) ·
[Use two devices together](#use-two-devices-together) · [Android tips](#android-tips) ·
[Your data and privacy](#your-data-and-privacy) · [Questions and problems](#questions-and-problems)

## Install

Download the file for your system from the [latest release](https://github.com/saad1430/git-mirror/releases/latest).

| System | File | How to install |
|--------|------|----------------|
| **Windows** 10 or newer | `Git-Mirror-…-windows-x64.exe` | Nothing to install: open the file. |
| **Android** 8.0 or newer | `Git-Mirror-…-android-arm64.apk` | Open the file and allow installing from that source. |
| **macOS** 11 or newer | `Git-Mirror-…-macos-arm64.dmg` (Apple Silicon)<br>`Git-Mirror-…-macos-x86_64.dmg` (Intel) | Drag it to Applications. |
| **Debian, Ubuntu** | `git-mirror_…_amd64.deb` | `sudo apt install ./git-mirror_*.deb` |
| **Other Linux** | `Git-Mirror-…-linux-x64.tar.gz` | Unpack it and start `git-mirror`. |

**Your system may warn you the first time**, because the apps are not signed with a paid certificate:

- **Windows:** choose **More info**, then **Run anyway**.
- **macOS:** right-click the app and choose **Open**. On macOS 15 or newer, try to open it once, then press **Open Anyway**
  in System Settings, "Privacy & Security".
- **Android:** choose **More details**, then **Install anyway**.

To check that a download is intact, compare it with `SHA256SUMS.txt` from the same release.

## Get started

**1. Connect your GitHub account.** Press **Sign in with GitHub** (desktop: under **Settings**) and enter the code on
the GitHub page that opens. You can also use [an access token](#which-permissions-does-it-need) instead.

**2. Add a mirror.** On the **Mirrors** page press **Add a mirror** and fill in:

- **Copy from:** the project you want, as `owner/repo` for GitHub or as a full link for any other server.
- **Into:** your own repository that receives the copy. Leave **Create the repo for me** ticked if it doesn't exist yet.

**3. That's it.** Git-Mirror starts copying. The first time takes longest; after that, only what is new is copied.

By default it checks every 30 minutes while it is running. You can change this in **Settings**,
"Checking", to any time from 1 minute to 24 hours (Android: pick a time from the list, or **Other…** to type one).

> **Good to know:** don't make changes of your own in the repository a mirror copies into. Git-Mirror never overwrites
> them, so the copy would fail from then on.

## Everyday use

### See what is happening

- **Mirrors** shows the status of each mirror: queued, being checked, up to date or failed.
- **Console** (Android: **Activity**) shows every step.
- **Stats** shows how much was copied and downloaded.

### Check right now

Press **Check now** for all mirrors, or use the button next to a single one. The arrow or the menu beside it lets you
check only the source code or only the releases. **Stop** ends a running check safely.

### Manage your mirrors

| To do this | Desktop | Android |
|------------|---------|---------|
| Pause a mirror | Untick **On** | Swipe left, or use its switch |
| Change what it copies from | The pencil | Its menu, **Change source** |
| Change the order | **Change order** | Press and hold a mirror, then move it |
| Remove one | The bin | Its menu, **Remove this mirror** |
| Remove several | **Select** | Top-right menu, **Select** |

Removing a mirror only stops the copying. Your repository on GitHub stays.

### Copy issues and pull requests

Tick **Issues & PRs** for a mirror. GitHub limits how fast this can be done, so large projects take several checks. Each
check carries on where the last one stopped, and new code and releases always go first. Pull requests are copied as
issues, and each item says who wrote the original.

### Keep the downloaded files (desktop)

Release files are deleted after they are uploaded. Tick **Keep files** for a mirror to also keep them on your computer.

### Save data and battery

In **Settings**, "Checking", you can hold back scheduled checks on mobile data or another metered connection, and while
battery saver is on. You can also stop it from checking as soon as it starts. All of these are off at first.

### Quit when it is done

Turn on **Quit after the next check** in **Settings**, "This session". After the check you have 60 seconds to cancel,
then Git-Mirror closes. This is never saved: the next time you start it, it is off again.

### Back up or move to another device

**Settings** can save your mirrors and settings to a file and load them again, on any system. Your GitHub sign-in is not
part of it.

### Update Git-Mirror

Git-Mirror tells you when there is a new version. Nothing is installed until you press **Update**. You can turn this off,
or also be offered early versions, in **Settings**, "Updates".

| System | What **Update** does |
|--------|----------------------|
| Windows, Linux `.tar.gz` | Replaces the program and restarts it |
| Linux `.deb`, macOS | Downloads the new version and opens it for you to install |
| Android | Downloads the new version and asks Android to install it |

### Mirror from Radicle

Copy the project's link from radicle.network and paste it as the source, for example
`https://radicle.network/nodes/iris.radicle.network/rad%3Az2K8fticzSEZb5PF9YDFk2GHY3V3b`. The address of a seed node
works too: `https://iris.radicle.network/z2K8fticzSEZb5PF9YDFk2GHY3V3b.git`. An id that starts with `rad:` is not
enough, because it doesn't say where the project can be found.

## Use two devices together

Connect, say, your PC and your phone when both are on the same network. They then share one list of mirrors, and you can
follow and control both from either one.

**Connect them once:**

1. On one device, open **Devices** and turn on **Share this device**.
2. On the other one, open **Devices** and press **Connect** next to its name.
3. Type the 6-digit code that the shared device shows. A phone can also scan its QR code instead.

From then on they stay connected in the background. While they are connected:

- **Both show the same thing live:** the status of each mirror, the progress and the console.
- **Check now asks where to run.** The device you pick does the work. **Stop** works from both.
- **The mirror list stays the same on both.** On the device that connected you can also choose to share settings,
  statistics and the GitHub sign-in. The sign-in also has to be allowed on the shared device.

**Disconnect** ends it. The shared device can also remove a paired device from its list.

Good to know:

- Both devices need the **same version** of Git-Mirror. If they differ, the app says which one to update.
- Each device keeps its own schedule, but they don't check at the same time. If the other device is already checking the
  same mirrors when a check is due, this one skips that round. If it is checking something else, this one waits until
  that is done. A check you start while the other device is checking runs there too, or doesn't start.
- **Git-Mirror doesn't search the network all the time.** On a computer it scans when you open **Devices**. On
  Android it scans when you press **Scan devices** or pull the page down. **Stop scanning** or leaving the page ends
  it. When a connection is lost it also looks for about a minute. Later it only tries the other device's last address,
  when a check runs or you open the app. If they don't find each other again, scan in **Devices**.
- While nobody looks at either device they talk about once a minute, to save battery.
- If a device doesn't show up, let Git-Mirror through the computer's firewall (TCP and UDP port 47615).
- The connection is encrypted. While a device is shared, others on the network can see its name and version, but can't
  connect without the code.

## Android tips

- **Running in the background:** a small notification shows that Git-Mirror is running. Android needs it to keep checking
  while the screen is off. Leaving the app with Back or Home doesn't stop it.
- **Checks stop after a while?** Some phones close background apps to save battery. In **Settings**, "Background", press
  **Allow running in the background**. For your brand, see [dontkillmyapp.com](https://dontkillmyapp.com).
- **To use less battery,** choose a longer time between checks. In between, the app sleeps.
- **To stop it completely,** press **Shutdown** in the notification, in the top-right menu or in Settings.
- **Pull the Mirrors page down** to check everything.
- **Swipe a mirror** right to check it, or left to turn it on or off. You can change both in **Settings**, "Mirror list".
- **Choose where files go** in **Settings**, "Data".

## Your data and privacy

- Git-Mirror has no server of its own and collects nothing about you. It talks to GitHub, to the servers you copy from,
  and to your own devices if you connect them.
- Your sign-in is kept by the system's own secure storage: Credential Manager on Windows, Keychain on macOS, GNOME Keyring
  or KWallet on Linux, and the app's private storage on Android. It is only ever sent to GitHub, or to a device of yours
  if you allow that.

Everything else is in one folder:

| System | Folder |
|--------|--------|
| Windows | `%LOCALAPPDATA%\Git-Mirror\` |
| Linux | `~/.local/share/Git-Mirror/` |
| macOS | `~/Library/Application Support/Git-Mirror/` |
| Android | The app's private folder, or the one you chose. The private one is removed with the app. |

**Portable use:** on desktop, **Settings**, "Files and data" can keep the data next to the program instead, for example on
a USB stick.

### Which permissions does it need?

**Sign in with GitHub** asks for the `repo` and `workflow` permissions. They let Git-Mirror write to your repositories,
including files of GitHub Actions. They cover *all* your repositories, private ones too.

**To allow less,** use a fine-grained access token instead, limited to the repositories you mirror into:

| Permission | Set to | Needed for |
|------------|--------|------------|
| Contents | Read and write | Code and releases |
| Workflows | Read and write | Projects that use GitHub Actions |
| Issues, Pull requests | Read and write | Copying issues and pull requests |

Create those repositories first, because such a token may not be allowed to create them for you.

## Questions and problems

**A mirror says "Failed". What now?**
Open the **Console** (Android: **Activity**). It says what went wrong and usually what to do. The other mirrors carry on,
and the failed one is tried again at the next check.

**It worked for a long time and now the code is refused.**
Either the copy was changed by hand, or the original project rewrote its history. Git-Mirror doesn't overwrite your copy in
that case. It asks what to do, and **Resolve** next to the mirror asks again later:

- **Copy into a new repo.** Git-Mirror creates it, and the old one stays as it is.
- **Replace what is there.** The old code, branches, tags and releases are deleted, which can't be undone. Issues, pull
  requests, stars and settings stay.
- **Turn the mirror off.**

**It says a file is too large for GitHub.**
GitHub allows at most 100 MB per file, also in old commits, and refuses the whole repository otherwise. Git-Mirror looks
for such files before it downloads (where the source's server lists file sizes) and always before it uploads. Such a
repository can't be mirrored to GitHub, so remove the mirror, unless the source deletes the file from its history.

**Why does it only copy the default branch?**
A mirror keeps a project and its releases safe, not every branch that someone is working on. All tags are copied.

**It takes up a lot of space.**
Git-Mirror keeps a local copy of the code so that it only has to download what changed. You can delete these copies in
**Settings** (desktop: "Files and data", Android: "Data"): all of them, only those of removed mirrors, or only those of
mirrors that are turned off. Nothing is lost: a mirror downloads its code again on its next check. Files you chose to keep
are not deleted.

**Android warns every time I install an update.**
Play Protect does this for apps that don't come from Google Play. Choose **More details**, then **Install anyway**.

**Android says the update can't be installed.**
The installed app was signed with another key, for example because you built it yourself. Save a backup, uninstall it, then
install the new one.

**Linux forgets my sign-in.**
It needs a running keyring, such as GNOME Keyring or KWallet. The windows for choosing files need `xdg-desktop-portal`.

**What is different between the systems?**

| | Windows | Linux | macOS | Android |
|---|:---:|:---:|:---:|:---:|
| Keeps running in the background | In the tray | Minimized | Minimized | Yes |
| Notices metered connections | Yes | With NetworkManager | No | Yes |
| Notices battery saver | Yes | With power-profiles-daemon | Yes | Yes |
| Keep files | Yes | Yes | Yes | No |

**Something else?** [Open an issue](https://github.com/saad1430/git-mirror/issues). What to include is described in
[Reporting a bug](docs/CONTRIBUTING.md#reporting-a-bug).

---

## Build from source

You need [Rust](https://rustup.rs). Linux also needs a C compiler, `make` and `perl`.

```sh
git clone https://github.com/saad1430/git-mirror.git
cd git-mirror
cargo build --release
```

The program is then in `target/release/`.

**[Building from source](docs/building.md)** has the full steps, also for the Android app, signing and packages.

## Contribute

Bug reports, ideas and code are welcome. In short: fork the repository, make a branch, run `cargo test`, and open a pull
request against `main`.

**[Contributing](docs/CONTRIBUTING.md)** explains how to report a bug, how the code is organized and what a pull request
should contain.

## License

[MIT](LICENSE)
