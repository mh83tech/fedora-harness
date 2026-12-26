# Fedora Harness

A native **GNOME** desktop coding agent for **Fedora Linux**, built with **Rust**, **GTK4**, **libadwaita**, **GtkSourceView 5**, **VTE4**, and **libsecret** (GNOME Keyring).

No Electron, Tauri, WebKitGTK, or HTML/CSS web wrappers.

## Features

- **3-pane native GNOME layout:** `AdwNavigationSplitView` sidebar (repos & isolated Git worktrees), center streaming chat with collapsible **Thinking** view and copyable code-block cards, and collapsible right `GtkSourceView 5` unified diff pane.
- **Embedded `VTE4` terminal drawer:** Spawns your shell asynchronously inside the active task's worktree directory.
- **Fireworks AI default:** Preconfigured for `https://api.fireworks.ai/inference/v1` and **`accounts/fireworks/routers/deepseek-v4p1-flash-1214-flex`** (DeepSeek V4.1 Flash 1214 Flex), plus presets for OpenAI, OpenRouter, local Ollama, local `llama.cpp`, Custom OpenAI-compatible endpoints, and an **Offline Mock (Demo)** provider.
- **Keyring-backed secrets:** API keys are stored exclusively in **GNOME Keyring / Secret Service** via `libsecret` — never in plaintext config files, SQLite, or `.env`.
- **Isolated Git worktrees:** Every task runs on its own `harness/<slug>-<id>` branch under `~/.local/share/fedora-harness/worktrees` without mutating your main checkout. Filter diffs per file, copy diffs, revert individual files, or commit directly from the diff pane.
- **Host or rootless Podman:** Toggle shell command execution per workspace between Host direct (default) and rootless Podman (`--rm -v <worktree>:/workspace:Z`, Fedora SELinux-ready).
- **Explicit approval policy:** `Read-Only`, `Require Approval` (default, with **Accept / Reject** cards and live diff previews), and `Auto-Approve` for `list_dir`, `read_file`, `search_files`, `apply_patch`, and `run_command`.

## Quick Start on Fedora Linux

1. Install Fedora development libraries and check `pkg-config`:

   ```bash
   ./scripts/setup-fedora.sh
   ```

   > **Note:** `libsecret 0.9.0` requires **Rust >= 1.92**. If Fedora's packaged Rust is older, install via [`rustup`](https://rustup.rs):
   > ```bash
   > curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   > ```

2. Run tests and launch Fedora Harness:

   ```bash
   cargo test --workspace
   cargo run -p harness-ui
   ```

3. Open a local Git repository with `Ctrl+O`. To explore streaming, collapsible Thinking, and Accept/Reject diff cards without an API key, select **Offline Mock (Demo)** in **Preferences** (`Ctrl+,`).

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` | Open Git repository |
| `Ctrl+N` | New isolated worktree task |
| `Ctrl+F` | Find in active thread |
| `Ctrl+Shift+F` | Search across all threads |
| `Ctrl+Shift+E` | Export conversation as Markdown (`.md`) |
| `Ctrl+D` | Toggle unified diff pane |
| `Ctrl+J` / `F12` | Toggle embedded `VTE4` terminal drawer |
| `Ctrl+,` | Open Preferences |
| `Esc` | Close search bar or cancel active stream / pending approval |
| `Enter` / `Shift+Enter` | Send prompt / insert newline in multi-line composer |
| `Alt+Up` / `Alt+Down` | Cycle sent prompt history |

### Local Slash Commands

- `/help` — Show slash commands and keyboard shortcuts
- `/status` — Show active repo, task, branch, ahead commits, backend, model, instructions file, and session token usage
- `/diff` — Refresh the diff pane and summarize changed files
- `/export` — Export the active conversation thread as Markdown (`.md`)
- `/clear` — Clear conversation & tool history (keeps the Git worktree intact)

## Installing to Your GNOME App Grid (Local User Prefix)

```bash
./scripts/install-local.sh
```

This builds the release binary and installs the executable, `.desktop` file, AppStream metadata, and SVG icon under `~/.local/`.

## Building Offline SRPM / Binary RPM (Fedora & COPR)

```bash
sudo dnf install -y rpm-build xz
./scripts/build-srpm.sh           # builds vendored SRPM for COPR
./scripts/build-srpm.sh --binary  # also builds offline x86_64 RPM
```

This archives the source tree and runs `cargo vendor --locked` to produce `fedora-harness-<version>-vendor.tar.xz` in `~/rpmbuild/SOURCES/` so [packaging/fedora-harness.spec](packaging/fedora-harness.spec) builds completely offline inside Mock/COPR.

## Architecture

See [AGENTS.md](AGENTS.md) for the workspace layout, GTK4/Tokio threading rules, and development commands.

## License

MIT — see [LICENSE](LICENSE).
