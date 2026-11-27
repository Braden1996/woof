#!/usr/bin/env sh
# Install the latest verified `woof` binary on Linux or macOS.
set -eu

REPO="${WOOF_REPO:-Braden1996/woof}"
INSTALL_DIR="${WOOF_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS-$ARCH" in
  Linux-x86_64) TARGET="x86_64-unknown-linux-musl" ;;
  Linux-aarch64 | Linux-arm64) TARGET="aarch64-unknown-linux-musl" ;;
  Darwin-arm64) TARGET="aarch64-apple-darwin" ;;
  Darwin-x86_64) TARGET="x86_64-apple-darwin" ;;
  *)
    echo "woof install: unsupported platform $OS-$ARCH" >&2
    exit 1
    ;;
esac

BASE_URL="${WOOF_BASE_URL:-https://github.com/$REPO/releases/latest/download}"
ARCHIVE="woof-$TARGET.tar.gz"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

curl --fail --silent --show-error --location -o "$TMP_DIR/$ARCHIVE" "$BASE_URL/$ARCHIVE"
curl --fail --silent --show-error --location -o "$TMP_DIR/$ARCHIVE.sha256" "$BASE_URL/$ARCHIVE.sha256"

if command -v sha256sum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && sha256sum -c "$ARCHIVE.sha256")
else
  (cd "$TMP_DIR" && shasum -a 256 -c "$ARCHIVE.sha256")
fi

mkdir -p "$INSTALL_DIR"
tar -xzf "$TMP_DIR/$ARCHIVE" -C "$INSTALL_DIR"
chmod +x "$INSTALL_DIR/woof"
echo "Installed woof to $INSTALL_DIR/woof"
