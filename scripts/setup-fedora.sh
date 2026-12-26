#!/usr/bin/env bash
set -euo pipefail

echo "==> Installing Fedora Harness build & runtime dependencies via dnf..."
if ! command -v dnf >/dev/null 2>&1; then
  echo "error: dnf not found. This script targets Fedora Linux." >&2
  exit 1
fi

sudo dnf install -y \
  git \
  gcc \
  pkgconf-pkg-config \
  podman \
  gtk4-devel \
  libadwaita-devel \
  gtksourceview5-devel \
  vte291-gtk4-devel \
  libsecret-devel \
  openssl-devel \
  sqlite-devel

echo "==> Checking Rust toolchain..."
if ! command -v rustc >/dev/null 2>&1 || ! command -v cargo >/dev/null 2>&1; then
  echo "Rust toolchain not found."
  echo "Install via rustup (recommended): curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
  echo "Or via Fedora packages:         sudo dnf install -y rust cargo"
  exit 1
fi

rustc --version
cargo --version

echo "==> Verifying pkg-config libraries..."
LIBS=(gtk4 libadwaita-1 gtksourceview-5 vte-2.91-gtk4 libsecret-1)
pkg-config --modversion "${LIBS[@]}" | paste -d' ' <(printf '%s\n' "${LIBS[@]}") -

echo "==> Checking Podman..."
podman --version

echo "==> Fedora Harness prerequisites verified. Build with: cargo build --workspace"
