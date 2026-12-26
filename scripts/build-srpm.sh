#!/usr/bin/env bash
set -euo pipefail

BUILD_BINARY=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    -b|--binary)
      BUILD_BINARY=1
      shift
      ;;
    -h|--help)
      echo "Usage: $0 [--binary|-b]"
      echo "  Builds vendored SRPM into ~/rpmbuild/SRPMS/."
      echo "  With --binary, also builds the offline binary RPM into ~/rpmbuild/RPMS/."
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SPEC_FILE="$REPO_ROOT/packaging/fedora-harness.spec"

if ! command -v rpmbuild >/dev/null 2>&1; then
  echo "error: rpmbuild not found. On Fedora, install with: sudo dnf install -y rpm-build" >&2
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo not found. Install Rust >= 1.92 via rustup or dnf." >&2
  exit 1
fi

VERSION="$(awk '/^Version:/ { print $2; exit }' "$SPEC_FILE")"
NAME="$(awk '/^Name:/ { print $2; exit }' "$SPEC_FILE")"
TARBALL_NAME="${NAME}-${VERSION}.tar.gz"
VENDOR_TARBALL="${NAME}-${VERSION}-vendor.tar.xz"
RPMBUILD_DIR="${HOME}/rpmbuild"

mkdir -p "$RPMBUILD_DIR/SOURCES" "$RPMBUILD_DIR/SRPMS" "$RPMBUILD_DIR/RPMS" "$RPMBUILD_DIR/SPECS"

if git -C "$REPO_ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  echo "==> Archiving HEAD via git archive to $RPMBUILD_DIR/SOURCES/$TARBALL_NAME..."
  git -C "$REPO_ROOT" archive --format=tar.gz --prefix="${NAME}-${VERSION}/" \
    -o "$RPMBUILD_DIR/SOURCES/$TARBALL_NAME" HEAD
else
  echo "==> No .git directory found; archiving working tree via tar to $RPMBUILD_DIR/SOURCES/$TARBALL_NAME..."
  tar -C "$REPO_ROOT" \
    --exclude='./target' \
    --exclude='./.git' \
    --exclude='./.env' \
    --exclude='./vendor' \
    --transform="s,^\.,${NAME}-${VERSION}," \
    -czf "$RPMBUILD_DIR/SOURCES/$TARBALL_NAME" .
fi

VENDOR_TMP="$(mktemp -d)"
trap 'rm -rf "$VENDOR_TMP"' EXIT

echo "==> Vendoring Cargo dependencies (--locked)..."
cargo vendor --locked --manifest-path "$REPO_ROOT/Cargo.toml" "$VENDOR_TMP/vendor" >/dev/null
tar -C "$VENDOR_TMP" -cJf "$RPMBUILD_DIR/SOURCES/$VENDOR_TARBALL" vendor
echo "==> Wrote $RPMBUILD_DIR/SOURCES/$VENDOR_TARBALL"

cp "$SPEC_FILE" "$RPMBUILD_DIR/SPECS/${NAME}.spec"

echo "==> Building SRPM..."
rpmbuild -bs "$RPMBUILD_DIR/SPECS/${NAME}.spec"
echo "==> SRPM written under $RPMBUILD_DIR/SRPMS/"

if [[ "$BUILD_BINARY" -eq 1 ]]; then
  echo "==> Building offline binary RPM..."
  # shellcheck disable=SC2086
  rpmbuild -bb ${RPMBUILD_OPTS:-} "$RPMBUILD_DIR/SPECS/${NAME}.spec"
  echo "==> Binary RPM written under $RPMBUILD_DIR/RPMS/"
fi
