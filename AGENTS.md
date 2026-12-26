# AGENTS.md — Fedora Harness

Native GNOME desktop coding agent for **Fedora Linux**, built with **Rust**, **GTK4**, **libadwaita**, **GtkSourceView 5**, **VTE4**, and **libsecret** (GNOME Keyring).

> **No web wrappers:** Do NOT introduce Electron, Tauri, WebKitGTK, or HTML/CSS runtimes.

## Workspace Layout

```text
fedora-harness/
├── Cargo.toml                     # Workspace root with pinned gtk-rs versions
├── AGENTS.md                      # This guide
├── scripts/
│   └── setup-fedora.sh            # Installs Fedora dnf deps & checks pkg-config
├── packaging/
│   └── fedora-harness.spec        # Native RPM / COPR packaging spec skeleton
└── crates/
    ├── harness-core/              # Headless async Tokio library (ZERO GTK deps)
    │   └── src/
    │       ├── config.rs          # Provider presets (default: Fireworks AI DeepSeek V4.1 Flash 1214 Flex)
    │       ├── events.rs          # Typed HarnessEvent & UiCommand protocol
    │       ├── storage.rs         # SQLite persistence under XDG data dir
    │       ├── worktree.rs        # GitWorktreeManager (add/list/remove/diff_unified)
    │       ├── llm/               # LlmProvider trait, OpenAI-compatible SSE client, MockProvider
    │       ├── tools/             # ApprovalGate, HostRunner/PodmanRunner, apply_patch, ToolExecutor
    │       └── runtime.rs         # HarnessRuntime running on a dedicated Tokio thread
    └── harness-ui/                # Native GTK4 + libadwaita frontend (bin: fedora-harness)
        └── src/
            ├── main.rs            # adw::Application + background HarnessRuntime launch
            ├── secrets.rs         # GNOME Keyring / Secret Service via libsecret
            ├── window.rs          # 3-pane layout (AdwNavigationSplitView + AdwOverlaySplitView)
            └── widgets/
                ├── sidebar.rs     # Repo picker (GtkFileDialog), Backend pill, worktree/task list
                ├── chat_view.rs   # Streaming chat, Pango markdown, GtkSourceView code cards, in-thread search
                ├── markdown.rs    # Pure-GTK4 Markdown-to-Pango converter (escaped XML, safe schemes)
                ├── tool_card.rs   # Collapsible ToolCallRequested cards with hunk checkboxes & Accept / Reject
                ├── diff_pane.rs   # GtkSourceView 5 diff viewer + Branch Actions popover (Merge / PR / Patch)
                ├── terminal_drawer.rs # Collapsible bottom VTE4 terminal in active worktree
                └── preferences.rs # AdwPreferencesDialog (providers, keyring, Podman toggle)
```

## Defaults & Security Rules

- **Default LLM provider:** Fireworks AI (`https://api.fireworks.ai/inference/v1`)
- **Default model ID:** `accounts/fireworks/routers/deepseek-v4p1-flash-1214-flex`
- **Additional presets:** OpenAI, OpenRouter, local Ollama (`http://localhost:11434/v1`), local `llama.cpp` (`http://localhost:8080/v1`), Custom OpenAI-compatible, and **Offline Mock (Demo)** (`MockProvider`).
- **Execution backend:** Per-workspace toggle — **Host direct** by default, optional **rootless Podman** (`podman run --rm -v <worktree>:/workspace:Z -w /workspace <image> sh -lc <cmd>`, preserving Fedora SELinux `:Z` relabeling). Default image: `registry.fedoraproject.org/fedora:41`.
- **No plaintext secrets:** Never store API keys or tokens in `~/.config/fedora-harness/config.toml`, SQLite, or `.env`. All API keys go exclusively through `crates/harness-ui/src/secrets.rs` (`libsecret` / GNOME Keyring).
- **Git worktree isolation:** Every task creates a dedicated worktree under `~/.local/share/fedora-harness/worktrees/<repo>/<slug>-<id>` on a `harness/...` branch so the user's main checkout is never mutated.

## Fedora Dependencies

Run `./scripts/setup-fedora.sh` on Fedora Linux, or install directly:

```bash
sudo dnf install -y \
  git gcc pkgconf-pkg-config podman \
  gtk4-devel libadwaita-devel gtksourceview5-devel \
  vte291-gtk4-devel libsecret-devel openssl-devel sqlite-devel
```

Verify development headers before building:

```bash
pkg-config --modversion gtk4 libadwaita-1 gtksourceview-5 vte-2.91-gtk4 libsecret-1
```

### Pinned Crate Features

Keep gtk-rs features capped at `gtk4` `v4_14`, `libadwaita` `v1_5`, `sourceview5` `v5_12`, `vte4` `v0_76`, and `libsecret` `v0_21` so the workspace builds cleanly on Fedora 40+ (and older LTS toolchains).

## GTK4 / Tokio Threading Rules

1. **Zero blocking work on the GTK main thread:** Never run HTTP requests, SQLite queries, Git commands, file searches, patches, or shell commands inside GTK callbacks.
2. **Async bridge:** `HarnessRuntime::spawn()` starts a dedicated `harness-tokio` OS thread running a Tokio multi-thread runtime. UI sends `UiCommand` via `async_channel::Sender`; UI consumes `HarnessEvent` inside `glib::MainContext::default().spawn_local(...)`.
3. **VTE4 terminal:** Always spawn shells with `terminal.spawn_async(...)` pointing at the selected task's worktree path.
4. **Decoupled core:** `crates/harness-core` must never depend on `gtk4`, `libadwaita`, `glib`, `gio`, `sourceview5`, `vte4`, or `libsecret`.

## Build, Test & Verification Commands

```bash
# Type-check workspace
cargo check --workspace

# Lint workspace
cargo clippy --workspace --all-targets

# Run unit & integration tests (event protocol, approval gate, patch safety,
# multi-hunk diff filtering, Podman args, HostRunner, real-repo Git worktree lifecycle/merge,
# SQLite search & Markdown export, local fake-SSE HTTP server, Pango markdown escaping)
cargo test --workspace

# Build binary
cargo build --workspace

# Headless GUI smoke test (must stay alive with zero GTK/Adwaita criticals)
xvfb-run -a env GSK_RENDERER=cairo G_DEBUG=fatal-criticals RUST_LOG=info timeout 5s ./target/debug/fedora-harness
```

## Keyboard Shortcuts

- `Ctrl+O` — Open Git repository
- `Ctrl+N` — New isolated worktree task (with name prompt)
- `Ctrl+F` — Find in active thread (`GtkSearchBar`)
- `Ctrl+Shift+F` — Search across all threads (`AdwDialog`)
- `Ctrl+Shift+E` — Export conversation as Markdown (`.md`)
- `Ctrl+D` — Toggle `GtkSourceView 5` unified diff pane
- `Ctrl+J` / `F12` — Toggle embedded `VTE4` terminal drawer
- `Ctrl+,` — Open Preferences (provider presets, keyring API key, Test Connection, Podman toggle)
- `Esc` — Close search bar or cancel active LLM stream / pending approval waiter

## Desktop, Packaging & CI Assets

- `.github/workflows/ci.yml` — Real `registry.fedoraproject.org/fedora:41` + `fedora:42` matrix CI with `actions/checkout@v7`, `actions/cache@v6`, `dnf`, `pkg-config`, `desktop-file-validate`, `appstream-util`, `clippy`, `test`, `build`, Fedora 42 offline vendored SRPM + `x86_64` RPM verification (`scripts/build-srpm.sh --binary`), and `xvfb-run` smoke check
- `.github/workflows/release.yml` — Tag-triggered Fedora 42 publisher uploading `.src.rpm`, `.x86_64.rpm`, release tarball, and `SHA256SUMS.txt`
- `data/io.github.fedora_harness.FedoraHarness.desktop`
- `data/io.github.fedora_harness.FedoraHarness.metainfo.xml` (`0.6.0`)
- `data/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg`
- `packaging/fedora-harness.spec` (`0.6.0`, Rust >= 1.92, offline vendored build)
- `scripts/install-local.sh` — Builds release binary and installs into `~/.local/`
- `scripts/build-srpm.sh` — Generates source + `cargo vendor` tarballs and builds SRPM (or `--binary` offline RPM)
- `LICENSE` (MIT) & `README.md`

## Phase 3–6 Core/UI Additions

- Read-only `list_dir` tool (safe worktree containment, capped at 200 entries)
- Automatic `AGENTS.md` (preferred) / `CLAUDE.md` injection (16 KiB cap) + composer context badge
- Live SSE `usage` parsing + `UsageUpdated` telemetry pill
- Configurable `AppConfig::max_tool_rounds` (default `8`) & `command_timeout_secs` (default `120`, enforced with `kill_on_drop(true)`)
- Live streaming `run_command` output (`ToolOutputDelta`, 4 KiB chunks, 256 KiB buffer cap, 32 KiB UI preview cap)
- Multi-line `GtkTextView` composer (`Enter` send, `Shift+Enter` newline, `Alt+Up/Down` prompt history)
- Exact local slash commands: `/help`, `/status`, `/diff`, `/export`, `/clear`
- Task rename (`AdwAlertDialog` -> `UiCommand::RenameTask`) and live model picker popover (`UiCommand::FetchModels` / `HarnessEvent::ModelsLoaded`)
- Persistent window geometry, diff-pane visibility, and `last_task_id`
- `GitWorktreeManager::revert_file`, `extract_file_diff`, `branch_status`, `export_branch_patch`, `merge_to_base` (dirty-checkout guard + clean conflict abort), and `create_github_pr` (via `gh pr create`)
- Multi-hunk LCS unified diff generation, `parse_unified_diff_hunks`, `filter_unified_diff_hunks`, and per-hunk approval checkboxes on `apply_patch` `ToolCard`s
- Pure-GTK4 Markdown-to-Pango rendering (`markdown.rs`) and `GtkSourceView 5` syntax-highlighted code cards (weak ref dark-mode sync)
- In-thread search (`Ctrl+F`), global SQLite search dialog (`Ctrl+Shift+F`, wildcard-escaped `LIKE`), and Markdown thread export (`Ctrl+Shift+E` / `/export`)
- Sidebar `GtkSearchEntry` live filter & `RemoveRepo` (untracks without deleting files)
- Primary menu with **Search All Threads…**, **Export Conversation (.md)**, **Preferences** (including **Agent Limits** `AdwSpinRow`s), **Keyboard Shortcuts**, and `AdwAboutDialog`
