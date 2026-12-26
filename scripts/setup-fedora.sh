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
  desktop-file-utils \
  libappstream-glib \
  gtk4-devel \
  libadwaita-devel \
  gtksourceview5-devel \
  vte291-gtk4-devel \
  libsecret-devel \
  openssl-devel \
  sqlite-devel

echo "==> Checking Rust toolchain (requires rustc >= 1.92 for libsecret 0.9)..."
if ! command -v rustc >/dev/null 2>&1 || ! command -v cargo >/dev/null 2>&1; then
  echo "Rust toolchain not found."
  echo "Install via rustup (recommended): curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
  exit 1
fi

RUST_VER="$(rustc --version | awk '{print $2}')"
echo "Found rustc $RUST_VER"
cargo --version

if python3 -c "import sys; v = tuple(int(x) for x in '$RUST_VER'.split('.')[:2]); sys.exit(0 if v >= (1, 92) else 1)" 2>/dev/null; then
  echo "Rust version meets MSRV >= 1.92."
else
  echo "warning: rustc $RUST_VER is older than MSRV 1.92 required by libsecret 0.9." >&2
  echo "Upgrade with: rustup update stable (or install rustup from https://rustup.rs)" >&2
fi

echo "==> Verifying pkg-config libraries..."
LIBS=(gtk4 libadwaita-1 gtksourceview-5 vte-2.91-gtk4 libsecret-1)
pkg-config --modversion "${LIBS[@]}" | paste -d' ' <(printf '%s\n' "${LIBS[@]}") -

echo "==> Checking Podman..."
podman --version

echo "==> Fedora Harness prerequisites verified. Build with: cargo build --workspace"
