#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SPEC_FILE="$REPO_ROOT/packaging/fedora-harness.spec"

if ! command -v rpmbuild >/dev/null 2>&1; then
  echo "error: rpmbuild not found. On Fedora, install with: sudo dnf install -y rpm-build" >&2
  exit 1
fi

VERSION="$(awk '/^Version:/ { print $2; exit }' "$SPEC_FILE")"
NAME="$(awk '/^Name:/ { print $2; exit }' "$SPEC_FILE")"
TARBALL_NAME="${NAME}-${VERSION}.tar.gz"
RPMBUILD_DIR="${HOME}/rpmbuild"

mkdir -p "$RPMBUILD_DIR/SOURCES" "$RPMBUILD_DIR/SRPMS" "$RPMBUILD_DIR/SPECS"

echo "==> Archiving HEAD to $RPMBUILD_DIR/SOURCES/$TARBALL_NAME..."
git -C "$REPO_ROOT" archive --format=tar.gz --prefix="${NAME}-${VERSION}/" \
  -o "$RPMBUILD_DIR/SOURCES/$TARBALL_NAME" HEAD

cp "$SPEC_FILE" "$RPMBUILD_DIR/SPECS/${NAME}.spec"

echo "==> Building SRPM..."
rpmbuild -bs "$RPMBUILD_DIR/SPECS/${NAME}.spec"
echo "==> Done. SRPM written under $RPMBUILD_DIR/SRPMS/"
