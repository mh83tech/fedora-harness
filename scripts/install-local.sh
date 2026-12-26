#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${XDG_DATA_HOME:-$HOME/.local/share}"
BIN_DIR="${HOME}/.local/bin"

echo "==> Building fedora-harness (release)..."
cargo build --release --manifest-path "$REPO_ROOT/Cargo.toml" -p harness-ui

echo "==> Installing binary and desktop assets to ~/.local ..."
install -Dm755 "$REPO_ROOT/target/release/fedora-harness" \
  "$BIN_DIR/fedora-harness"
install -Dm644 "$REPO_ROOT/data/io.github.fedora_harness.FedoraHarness.desktop" \
  "$PREFIX/applications/io.github.fedora_harness.FedoraHarness.desktop"
install -Dm644 "$REPO_ROOT/data/io.github.fedora_harness.FedoraHarness.metainfo.xml" \
  "$PREFIX/metainfo/io.github.fedora_harness.FedoraHarness.metainfo.xml"
install -Dm644 "$REPO_ROOT/data/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg" \
  "$PREFIX/icons/hicolor/scalable/apps/io.github.fedora_harness.FedoraHarness.svg"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$PREFIX/applications" || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "$PREFIX/icons/hicolor" || true
fi

echo "==> Installed! Launch Fedora Harness from your GNOME app grid or run:"
echo "    $BIN_DIR/fedora-harness"
