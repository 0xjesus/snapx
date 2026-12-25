#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET="${SNAPX_TARGET:-x86_64-unknown-linux-musl}"
PREFIX="${PREFIX:-$HOME/.local}"

BIN_DIR="$PREFIX/bin"
APPS_DIR="$PREFIX/share/applications"
META_DIR="$PREFIX/share/metainfo"
MAN_DIR="$PREFIX/share/man/man1"

if rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
  echo "Building static release binary ($TARGET)..."
  (cd "$ROOT_DIR" && cargo build --release --target "$TARGET" --bin snapx)
  BUILT_BIN="$ROOT_DIR/target/$TARGET/release/snapx"
else
  echo "Target $TARGET not installed; building native host release binary..."
  (cd "$ROOT_DIR" && cargo build --release --bin snapx)
  BUILT_BIN="$ROOT_DIR/target/release/snapx"
fi

mkdir -p "$BIN_DIR" "$APPS_DIR" "$META_DIR" "$MAN_DIR"
install -m 0755 "$BUILT_BIN" "$BIN_DIR/snapx"
install -m 0644 "$ROOT_DIR/packaging/io.github._0xjesus.snapx.desktop" "$APPS_DIR/io.github._0xjesus.snapx.desktop"
install -m 0644 "$ROOT_DIR/packaging/io.github._0xjesus.snapx.metainfo.xml" "$META_DIR/io.github._0xjesus.snapx.metainfo.xml"
install -m 0644 "$ROOT_DIR/packaging/snapx.1" "$MAN_DIR/snapx.1"

# Ensure Exec points to installed binary path
sed -i "s|^Exec=.*|Exec=$BIN_DIR/snapx|" "$APPS_DIR/io.github._0xjesus.snapx.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" 2>/dev/null || true
fi

echo "Installed SnapX:"
ls -lh "$BIN_DIR/snapx"
echo "  Desktop:  $APPS_DIR/io.github._0xjesus.snapx.desktop"
echo "  Metainfo: $META_DIR/io.github._0xjesus.snapx.metainfo.xml"
echo "  Man page: $MAN_DIR/snapx.1"
