#!/usr/bin/env bash
# Build DarkField.app + DMG + zip for beta distribution (ad-hoc signed, NOT notarised).
# Usage: packaging/macos/build.sh
#   env: DIST=<out dir, default ./dist>  BUNDLE_ID=<reverse-DNS>  SKIP_BUILD=1  UNIVERSAL=0  PROFILE=dist|release  CARGO_TARGET_DIR=...
# Outputs: $DIST/DarkField.app, $DIST/DarkField-<ver>-macos.dmg, $DIST/DarkField-<ver>-macos.zip
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DIST="${DIST:-$ROOT/dist}"
BUNDLE_ID="${BUNDLE_ID:-app.darkfield.DarkField}"   # change if you own a domain (needed before notarising)
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
BIN=darkfield
PROFILE="${PROFILE:-dist}"   # see [profile.dist] in Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
mkdir -p "$DIST"
DIST="$(cd "$DIST" && pwd)"

# 1. Binary: universal (lipo) if both targets are installed, else host arch.
TARGETS="$(rustup target list --installed 2>/dev/null || true)"
if [[ "${UNIVERSAL:-1}" == 1 ]] && grep -q aarch64-apple-darwin <<<"$TARGETS" && grep -q x86_64-apple-darwin <<<"$TARGETS"; then
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    [[ -n "${SKIP_BUILD:-}" ]] || cargo build --profile "$PROFILE" --manifest-path "$ROOT/Cargo.toml" --target "$t"
  done
  lipo -create -output "$DIST/$BIN" \
    "$CARGO_TARGET_DIR/aarch64-apple-darwin/$PROFILE/$BIN" "$CARGO_TARGET_DIR/x86_64-apple-darwin/$PROFILE/$BIN"
else
  [[ -n "${SKIP_BUILD:-}" ]] || cargo build --profile "$PROFILE" --manifest-path "$ROOT/Cargo.toml"
  cp "$CARGO_TARGET_DIR/$PROFILE/$BIN" "$DIST/$BIN"
fi

# 2. Bundle.
APP="$DIST/DarkField.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
mv "$DIST/$BIN" "$APP/Contents/MacOS/$BIN"
ICON_KEY=""
ICNS="$ROOT/assets/brand/icon.icns"
if [[ -f "$ICNS" ]]; then
  cp "$ICNS" "$APP/Contents/Resources/AppIcon.icns"
  ICON_KEY="<key>CFBundleIconFile</key><string>AppIcon</string>"
else
  echo "note: $ICNS missing; app will use the generic icon" >&2
fi
doctype() { # name role ext...
  local name="$1" role="$2"; shift 2
  printf '<dict><key>CFBundleTypeName</key><string>%s</string><key>CFBundleTypeRole</key><string>%s</string><key>LSHandlerRank</key><string>Alternate</string><key>CFBundleTypeExtensions</key><array>' "$name" "$role"
  for e in "$@"; do printf '<string>%s</string>' "$e"; done
  printf '</array></dict>\n'
}
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>DarkField</string>
<key>CFBundleDisplayName</key><string>DarkField</string>
<key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
<key>CFBundleExecutable</key><string>$BIN</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>${VERSION%%-*}</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.photography</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSSupportsAutomaticGraphicsSwitching</key><true/>
$ICON_KEY
<key>CFBundleDocumentTypes</key><array>
$(doctype "XISF Image" Editor xisf)
$(doctype "FITS Image" Editor fits fit fts)
$(doctype "Canon RAW" Viewer cr2)
$(doctype "Image" Viewer tif tiff png jpg jpeg)
</array>
</dict></plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" >/dev/null

# 3. Ad-hoc signature: runs on Apple Silicon, but Gatekeeper still blocks a downloaded copy (see packaging/README.md).
# TODO(notarise): needs an Apple Developer ID (paid Apple Developer Program). Then replace the line below with:
#   codesign --force --options runtime --timestamp -s "Developer ID Application: NAME (TEAMID)" "$APP"
#   ...build the DMG, then:
#   xcrun notarytool submit "$DMG" --apple-id ID --team-id TEAMID --password APP_SPECIFIC_PW --wait
#   xcrun stapler staple "$DMG"
xattr -cr "$APP"
codesign --force -s - "$APP"
codesign --verify --strict "$APP"

# 4. DMG (with /Applications symlink) and zip.
DMG="$DIST/DarkField-$VERSION-macos.dmg"
ZIP="$DIST/DarkField-$VERSION-macos.zip"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
cp "$ROOT/packaging/README-BETA.txt" "$STAGE/"
GUIDE="$ROOT/docs/guide/DarkField-User-Guide.pdf"; [[ -f "$GUIDE" ]] && cp "$GUIDE" "$STAGE/" && cp "$GUIDE" "$DIST/"
rm -f "$DMG" "$ZIP"
hdiutil create -volname "DarkField $VERSION" -srcfolder "$STAGE" -fs HFS+ -format UDZO -ov "$DMG" >/dev/null
cp "$ROOT/packaging/README-BETA.txt" "$DIST/README-BETA.txt"
(cd "$DIST" && rm -f "$ZIP" && ditto -c -k --norsrc --noextattr --keepParent DarkField.app "$ZIP" && zip -q "$ZIP" README-BETA.txt; [[ -f DarkField-User-Guide.pdf ]] && zip -q "$ZIP" DarkField-User-Guide.pdf || true)
echo "built: $APP"
echo "       $DMG"
echo "       $ZIP"
