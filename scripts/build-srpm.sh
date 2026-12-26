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
    --transform="s,^\.,${NAME}-${VERSION}," \
    -czf "$RPMBUILD_DIR/SOURCES/$TARBALL_NAME" .
fi

cp "$SPEC_FILE" "$RPMBUILD_DIR/SPECS/${NAME}.spec"

echo "==> Building SRPM..."
rpmbuild -bs "$RPMBUILD_DIR/SPECS/${NAME}.spec"
echo "==> Done. SRPM written under $RPMBUILD_DIR/SRPMS/"
