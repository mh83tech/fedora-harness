%global debug_package %{nil}

Name:           fedora-harness
Version:        0.6.0
Release:        1%{?dist}
Summary:        Native GNOME desktop coding agent for Fedora Linux

License:        MIT
URL:            https://github.com/mh83tech/fedora-harness
Source0:        %{url}/archive/v%{version}/%{name}-%{version}.tar.gz
Source1:        %{name}-%{version}-vendor.tar.xz

BuildRequires:  cargo
BuildRequires:  rust >= 1.92
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  desktop-file-utils
BuildRequires:  libappstream-glib
BuildRequires:  pkgconfig(gtk4) >= 4.14
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
BuildRequires:  pkgconfig(gtksourceview-5) >= 5.12
BuildRequires:  pkgconfig(vte-2.91-gtk4) >= 0.76
BuildRequires:  pkgconfig(libsecret-1) >= 0.21
BuildRequires:  pkgconfig(openssl)
BuildRequires:  pkgconfig(sqlite3)

Requires:       gtk4 >= 4.14
Requires:       libadwaita >= 1.5
Requires:       gtksourceview5 >= 5.12
Requires:       vte291-gtk4 >= 0.76
Requires:       libsecret >= 0.21
Requires:       hicolor-icon-theme
Requires:       git
Recommends:     podman

%description
Fedora Harness is a native GTK4/libadwaita desktop coding agent for Fedora
Linux. It isolates each coding task in a Git worktree, streams responses from
OpenAI-compatible LLM endpoints (defaulting to Fireworks AI DeepSeek V4.1
Flash 1214 Flex), stores API keys in GNOME Keyring via libsecret, and runs
commands either directly on the host or inside rootless Podman containers.

%prep
%autosetup
tar -xf %{SOURCE1}
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF

%build
cargo build --release --locked --offline -p harness-ui

%install
install -Dm755 target/release/fedora-harness %{buildroot}%{_bindir}/fedora-harness
install -Dm644 data/io.github.fedora_harness.FedoraHarness.desktop \
  %{buildroot}%{_datadir}/applications/io.github.fedora_harness.FedoraHarness.desktop
install -Dm644 data/io.github.fedora_harness.FedoraHarness.metainfo.xml \
  %{buildroot}%{_datadir}/metainfo/io.github.fedora_harness.FedoraHarness.metainfo.xml
install -Dm644 data/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg \
  %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg

%check
cargo test --workspace --locked --offline
desktop-file-validate %{buildroot}%{_datadir}/applications/io.github.fedora_harness.FedoraHarness.desktop
appstream-util validate-relax --nonet %{buildroot}%{_datadir}/metainfo/io.github.fedora_harness.FedoraHarness.metainfo.xml

%files
%license LICENSE
%doc README.md AGENTS.md
%{_bindir}/fedora-harness
%{_datadir}/applications/io.github.fedora_harness.FedoraHarness.desktop
%{_datadir}/metainfo/io.github.fedora_harness.FedoraHarness.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg

%changelog
* Sat Dec 26 2026 Fedora Harness Contributors <dev@fedoraproject.org> - 0.6.0-1
- Phase 6: offline COPR-ready vendored RPM build, hunk-level patch approval,
  worktree merge and GitHub PR creation, Pango Markdown with GtkSourceView 5
  code cards, in-thread and global search, and Markdown conversation export
* Sat Dec 26 2026 Fedora Harness Contributors <dev@fedoraproject.org> - 0.5.0-1
- Phase 5: live streaming tool output, multi-line TextView composer with history,
  local slash commands (/help, /status, /diff, /clear), task rename, live model
  picker popover, Node 24 CI actions, and Fedora 42 SRPM verification
* Sat Dec 26 2026 Fedora Harness Contributors <dev@fedoraproject.org> - 0.4.0-1
- Phase 4: AGENTS.md/CLAUDE.md context injection, token usage telemetry, branch
  ahead-commit count and .patch export, command timeouts, sidebar search and
  repo untrack, layout persistence, Agent Limits preferences, and Fedora 41+42 CI
* Sat Dec 26 2026 Fedora Harness Contributors <dev@fedoraproject.org> - 0.3.0-1
- Phase 3: list_dir tool, per-file diff filter and revert, code-block cards,
  About dialog, SRPM build script, and Fedora 41 CI workflow
* Sat Dec 26 2026 Fedora Harness Maintainers <maintainers@example.com> - 0.2.0-1
- Phase 2: reasoning view, stream cancellation, diff pills, worktree commit,
  endpoint connection test, keyboard shortcuts, and desktop integration assets
* Fri Dec 25 2026 Fedora Harness Maintainers <maintainers@example.com> - 0.1.0-1
- Initial Phase 1 RPM/COPR spec skeleton
