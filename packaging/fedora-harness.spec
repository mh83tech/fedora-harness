Name:           fedora-harness
Version:        0.2.0
Release:        1%{?dist}
Summary:        Native GNOME desktop coding agent for Fedora Linux

License:        MIT
URL:            https://github.com/example/fedora-harness
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust >= 1.80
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

%build
cargo build --release --locked -p harness-ui

%install
install -Dm755 target/release/fedora-harness %{buildroot}%{_bindir}/fedora-harness
install -Dm644 data/io.github.fedora_harness.FedoraHarness.desktop \
  %{buildroot}%{_datadir}/applications/io.github.fedora_harness.FedoraHarness.desktop
install -Dm644 data/io.github.fedora_harness.FedoraHarness.metainfo.xml \
  %{buildroot}%{_datadir}/metainfo/io.github.fedora_harness.FedoraHarness.metainfo.xml
install -Dm644 data/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg \
  %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg

%check
cargo test --workspace --locked
desktop-file-validate %{buildroot}%{_datadir}/applications/io.github.fedora_harness.FedoraHarness.desktop
appstream-util validate-relax --nonet %{buildroot}%{_datadir}/metainfo/io.github.fedora_harness.FedoraHarness.metainfo.xml

%files
%doc AGENTS.md
%{_bindir}/fedora-harness
%{_datadir}/applications/io.github.fedora_harness.FedoraHarness.desktop
%{_datadir}/metainfo/io.github.fedora_harness.FedoraHarness.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg

%changelog
* Sat Dec 26 2026 Fedora Harness Maintainers <maintainers@example.com> - 0.2.0-1
- Phase 2: reasoning view, stream cancellation, diff pills, worktree commit,
  endpoint connection test, keyboard shortcuts, and desktop integration assets
* Fri Dec 25 2026 Fedora Harness Maintainers <maintainers@example.com> - 0.1.0-1
- Initial Phase 1 RPM/COPR spec skeleton
