Name:           fedora-harness
Version:        0.1.0
Release:        1%{?dist}
Summary:        Native GNOME desktop coding agent for Fedora Linux

License:        MIT
URL:            https://github.com/example/fedora-harness
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust >= 1.80
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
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

%check
cargo test --workspace --locked

%files
%license LICENSE
%{_bindir}/fedora-harness

%changelog
* Fri Dec 25 2026 Fedora Harness Maintainers <maintainers@example.com> - 0.1.0-1
- Initial Phase 1 RPM/COPR spec skeleton
