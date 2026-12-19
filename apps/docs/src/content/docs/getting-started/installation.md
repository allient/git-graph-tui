---
title: Installation
description: Install git-graph-tui on macOS, Linux or Windows.
---

Prebuilt binaries for macOS (Apple Silicon and Intel), Linux (x86_64 and arm64) and Windows are attached to every [GitHub Release](https://github.com/allient/git-graph-tui/releases). git-graph-tui needs `git` on your `PATH`.

## Homebrew (macOS, Linux)

```sh
brew install allient/tap/git-graph-tui
```

## Shell installer (macOS, Linux)

The installer puts the binary in `~/.cargo/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/allient/git-graph-tui/releases/latest/download/git-graph-tui-installer.sh | sh
```

## PowerShell (Windows)

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/allient/git-graph-tui/releases/latest/download/git-graph-tui-installer.ps1 | iex"
```

## Manual download

Download the archive for your platform from the [release page](https://github.com/allient/git-graph-tui/releases/latest), check it against its `.sha256` file, and put `ggt` on your `PATH`.

## From source

You need Rust (the toolchain is pinned in `rust-toolchain.toml`; `rustup` installs it automatically) and `git`:

```sh
git clone https://github.com/allient/git-graph-tui.git
cd git-graph-tui
cargo install --path crates/app
```

## Updating

When a new stable release is out, a notice appears in the status bar. Select it, or press `U`, to open the update panel. It knows how ggt was installed and offers:

- **Upgrade now** (`u`): runs the upgrade in your terminal (`brew upgrade allient/tap/git-graph-tui` for Homebrew, or the install script again), then waits for `Enter`. If the upgrade succeeded, `Enter` restarts ggt into the new version, in the same terminal and repository.
- **Copy command** (`c`): copies the upgrade command, for you to run where you like.
- **Release notes** (`o`) and **Skip this version** (`d`).

On Windows the panel only offers the copy button: quit ggt first, since a running `ggt.exe` can't be replaced. For a build from source or a manual download, it points to the release page. Nothing is installed unless you press Upgrade. Turn the checks off with `[updates] check = false` in the [config file](/reference/configuration/).

## Check it works

```sh
ggt --version
```

The command is `ggt`. Before 0.3.0 it was called `git-graph-tui`.

## Recommended: a Nerd Font

For the best look, install a [Nerd Font](https://www.nerdfonts.com/) and select it in your terminal; without one, git-graph-tui draws plain Unicode symbols. See [Icons](/reference/configuration/#icons).
