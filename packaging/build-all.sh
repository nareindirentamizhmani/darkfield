#!/usr/bin/env bash
# Build both beta packages on this Mac (private project: no CI, no hosting).
# Usage: packaging/build-all.sh            -> ./dist/DarkField-<ver>-macos.{dmg,zip} and -windows-x64.zip
#   env: DIST=<out dir>  BUNDLE_ID=<reverse-DNS>  SKIP_WIN=1  SKIP_MAC=1
# Windows is cross-compiled with cargo-xwin (MSVC target, static CRT). The exe has NO icon from this path
# (no rc compiler on macOS); the icon is only embedded when packaging/windows/build.ps1 runs on Windows.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="${DIST:-$ROOT/dist}"; mkdir -p "$DIST"; DIST="$(cd "$DIST" && pwd)"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"

[[ -n "${SKIP_MAC:-}" ]] || DIST="$DIST" "$ROOT/packaging/macos/build.sh"

if [[ -z "${SKIP_WIN:-}" ]]; then
  command -v cargo-xwin >/dev/null || { echo "install once: cargo install cargo-xwin"; exit 1; }
  export XWIN_ACCEPT_LICENSE=1 RUSTFLAGS="-C target-feature=+crt-static"   # accepts Microsoft's CRT/SDK licence terms
  TD="${CARGO_TARGET_DIR:-$ROOT/target}"
  cargo xwin build --profile dist --target x86_64-pc-windows-msvc --manifest-path "$ROOT/Cargo.toml"
  STAGE="$DIST/DarkField-$VERSION-windows-x64"
  mkdir -p "$STAGE"
  cp "$TD/x86_64-pc-windows-msvc/dist/darkfield.exe" "$STAGE/DarkField.exe"
  cp "$ROOT/packaging/README-BETA.txt" "$STAGE/"
  [[ -f "$ROOT/docs/guide/DarkField-User-Guide.pdf" ]] && cp "$ROOT/docs/guide/DarkField-User-Guide.pdf" "$STAGE/"
  (cd "$DIST" && rm -f "$STAGE.zip" && zip -qr "$(basename "$STAGE").zip" "$(basename "$STAGE")")
  file "$STAGE/DarkField.exe"
fi
ls -la "$DIST" | grep -E "DarkField-$VERSION"
