# Git-Mirror

Git-Mirror is a Windows desktop app that keeps a copy of someone else's repository inside a GitHub repository you own. It watches the source on a timer and copies new commits, tags, and release files across. You can also copy issues and pull requests.

Written by Saad1430 (with help of [Claude](https://claude.ai/))

## What it copies

For each mirror, a check does three things, in order:

1. **Code.** It clones the source once (a bare clone, kept on disk), then fetches updates and pushes the **default branch** and **all tags** into the destination. Other branches stay in the local cache and are not pushed.
2. **Releases.** It copies every published release, oldest first, so the newest one ends up marked Latest. Drafts are skipped. Each release keeps its name, notes, and pre-release flag, and every attached file is downloaded and uploaded. A release is remembered only after it finishes, so an interrupted upload is finished on the next check. A file that is already on the destination with the same name and size is skipped.
3. **Issues and pull requests** (optional, GitHub sources only). Issues are copied as issues. Pull requests become issues titled `[PR #n] ...`, because a pull request cannot be recreated without its branches. Each item and comment starts with a line naming the original author and linking back to the source. `@mentions` are broken up so people are not pinged from the mirror. GitHub limits how fast new content can be created, so this runs at about one item per second. A large repository can take hours. You can stop and continue later; progress is saved.

The destination is always a GitHub repository. The source can be:

| Source | How to write it |
| --- | --- |
| GitHub | `owner/name` |
| Forgejo or Gitea (Codeberg and similar) | a full link, such as `https://codeberg.org/owner/name` |

Your GitHub token is sent only to GitHub. A Forgejo or Gitea source is read without it, and issue copying is skipped for those sources.

## Requirements

- Windows
- [Git](https://git-scm.com/) installed and available on `PATH`
- A GitHub account, and permission to create or write to the destination repository
- A [classic personal access token](https://github.com/settings/tokens/new?scopes=repo,workflow&description=git-mirror) with the **repo** and **workflow** scopes

A fine-grained token also works if it can read and write **Contents** and **Workflows** on the destination repositories. The app cannot check those scopes itself, so it asks you to confirm them.

To build from source you also need a recent Rust toolchain (edition 2021).

## Build

```powershell
cargo build --release
```

The program is `target\release\git-mirror.exe`. Release builds open as a normal window, with no console.

## Use

1. Open **Settings** and press **Open GitHub to create my token**. The form already has the right boxes ticked. Generate the token, copy it (it starts with `ghp_` and GitHub shows it only once), paste it, and press **Use this token**.
2. Tick **Remember it on this PC** to store it in Windows Credential Manager. The token is never written to the database, the log, or a backup file. Setting the `GITHUB_TOKEN` environment variable before launch uses that value instead of the saved one.
3. On the **Mirrors** tab, fill in **Copy from** and **Into** (`your-account/new-repo-name`).
   - **Create the repo and add** makes an empty GitHub repository (yours, or an organisation you can create repositories in) and starts mirroring into it. Tick **make it private** if that new repository should be private.
   - **Add (repo already exists)** uses a repository you already created. An empty repository works best, especially if you also copy issues, because issue numbers only line up with the source while the destination starts empty.
4. Leave the app running. It checks every 30 minutes. Change that under **Settings → General** (1 minute to 24 hours). **Check now** runs every enabled mirror immediately. **Check now** on a single row checks just that one, and jumps the queue if a check is already running.
5. Watch progress on the row, in the bar at the bottom, and on the **Activity** tab. **Stop** finishes the file it is on and then halts. The next check picks up where it left off.

Each destination repository belongs to one mirror. Mirrors run from top to bottom; **Up** and **Down** change that order. Untick **On** to skip a mirror without deleting it.

**Keep files** leaves the downloaded release files on this PC after they are uploaded, under one folder per mirror and tag (plus a `release-notes.md`). By default that folder is `downloads` inside the data folder. Set another path under **Settings → Kept files and data**.

**Remove** takes a mirror off the list. It does not delete the repository or its releases on GitHub. You can also forget the local record of what was already copied, so adding the same mirror again checks everything from the start.

## Data

By default everything lives in `%LOCALAPPDATA%\Git-Mirror`:

| File | What it is |
| --- | --- |
| `git-mirror.db` | Mirrors, settings, and the record of what has already been copied |
| `cache\` | Bare clones of the sources |
| `downloads\` | Release files kept when **Keep files** is on |
| `git-mirror.log` | Written only when **Keep a log file for debugging** is on. It rotates after 5 MB and keeps one previous file. It lists repository names and errors, never the token. |

If `git-mirror.db` sits next to the program, that folder is used instead. That is the portable layout, useful on a USB stick. **Settings → Kept files and data** can move the database between the two places. Restart once after moving.

**Settings → Backup and move to another PC** saves mirrors and settings to a JSON file, or loads them back. The token is not included. Import can add the file's mirrors to your list, or replace the list.

## What it does not do

- It does not push branches other than the default branch.
- It does not turn copied pull requests back into real pull requests.
- It does not copy issues from Forgejo or Gitea.
- It does not delete anything on GitHub when you remove a mirror or turn one off.
- It does not store the token anywhere except Windows Credential Manager (or the `GITHUB_TOKEN` environment variable you set yourself).
