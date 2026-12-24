#!/bin/bash
# Build RoughCut.app and RoughCut-<version>.dmg into dist/.
#
#   scripts/package-macos.sh
#
# Optional environment:
#   FFMPEG_DIR=/path     Folder holding the ffmpeg and ffprobe to ship inside the app. Without it
#                        the ffmpeg on your PATH is used. Either way the libraries it needs are
#                        copied in with it.
#   BUNDLE_FFMPEG=0      Leave FFmpeg out; the app then needs it installed where it runs.
#   SIGN_IDENTITY="Developer ID Application: Name (TEAMID)"
#                        Sign for distribution with the hardened runtime. Without it the app is
#                        ad-hoc signed, which runs on this Mac but is blocked by Gatekeeper elsewhere.
#   BUNDLE_ID=com.example.roughcut   Bundle identifier (default: com.roughcut.app).
set -euo pipefail
cd "$(dirname "$0")/.."

NAME=RoughCut
BIN=roughcut
BUNDLE_ID="${BUNDLE_ID:-com.roughcut.app}"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP="dist/$NAME.app"
DMG="dist/$NAME-$VERSION.dmg"

echo "==> Building $NAME $VERSION"
cargo build --release

echo "==> Assembling $APP"
rm -rf "$APP" "$DMG"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "target/release/$BIN" "$APP/Contents/MacOS/$BIN"

# Icon: every size macOS asks for, from the 1024px source.
ICONSET=$(mktemp -d)/icon.iconset
mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
    sips -z $size $size assets/icon.png --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) assets/icon.png --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/icon.icns"
rm -rf "$(dirname "$ICONSET")"

cat >"$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>$NAME</string>
    <key>CFBundleDisplayName</key><string>$NAME</string>
    <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
    <key>CFBundleExecutable</key><string>$BIN</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleVersion</key><string>$VERSION</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key><string>RoughCut Project</string>
            <key>CFBundleTypeRole</key><string>Editor</string>
            <key>CFBundleTypeIconFile</key><string>icon</string>
            <key>LSHandlerRank</key><string>Owner</string>
            <key>LSItemContentTypes</key><array><string>$BUNDLE_ID.project</string></array>
        </dict>
    </array>
    <key>UTExportedTypeDeclarations</key>
    <array>
        <dict>
            <key>UTTypeIdentifier</key><string>$BUNDLE_ID.project</string>
            <key>UTTypeDescription</key><string>RoughCut Project</string>
            <key>UTTypeConformsTo</key><array><string>public.json</string></array>
            <key>UTTypeTagSpecification</key>
            <dict>
                <key>public.filename-extension</key><array><string>roughcut</string></array>
            </dict>
        </dict>
    </array>
</dict>
</plist>
EOF

# FFmpeg: RoughCut looks beside its own executable first. It is copied in together with every
# library it loads, so the app runs on a Mac with no FFmpeg installed.
FFMPEG_BIN=""
if [ "${BUNDLE_FFMPEG:-1}" != "0" ]; then
    if [ -n "${FFMPEG_DIR:-}" ]; then
        FFMPEG_BIN="$FFMPEG_DIR/ffmpeg"
    else
        FFMPEG_BIN=$(command -v ffmpeg || true)
    fi
fi
if [ -n "$FFMPEG_BIN" ]; then
    FFPROBE_BIN="$(dirname "$FFMPEG_BIN")/ffprobe"
    for tool in "$FFMPEG_BIN" "$FFPROBE_BIN"; do
        if [ ! -x "$tool" ]; then
            echo "error: $tool not found" >&2
            exit 1
        fi
    done
    echo "==> Bundling FFmpeg from $(dirname "$FFMPEG_BIN"): $(python3 scripts/bundle-ffmpeg.py "$APP" "$FFMPEG_BIN" "$FFPROBE_BIN")"
    if "$FFMPEG_BIN" -version | grep -q -- "--enable-gpl"; then
        FFMPEG_GPL=1
    fi
else
    echo "==> FFmpeg not bundled; the app will use the FFmpeg installed on the machine it runs on"
fi

echo "==> Signing"
# Inside out: libraries, then executables, then the app.
SIGN_ARGS=(--force --sign -)
if [ -n "${SIGN_IDENTITY:-}" ]; then
    SIGN_ARGS=(--force --options runtime --timestamp --sign "$SIGN_IDENTITY")
fi
for f in "$APP"/Contents/Frameworks/*.dylib "$APP"/Contents/MacOS/*; do
    if [ -f "$f" ]; then
        codesign "${SIGN_ARGS[@]}" "$f" 2>/dev/null
    fi
done
codesign "${SIGN_ARGS[@]}" "$APP"
codesign --verify --strict --deep "$APP"

echo "==> Creating $DMG"
STAGE=$(mktemp -d)
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname "$NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
rm -rf "$STAGE"
if [ -n "${SIGN_IDENTITY:-}" ]; then
    codesign --force --timestamp --sign "$SIGN_IDENTITY" "$DMG"
fi

echo
echo "Done:"
echo "  $APP"
echo "  $DMG ($(du -h "$DMG" | cut -f1 | tr -d ' '))"
if [ -n "${FFMPEG_GPL:-}" ]; then
    echo "The bundled FFmpeg is a GPL build (it includes x264/x265). Sharing this app means meeting"
    echo "the GPL's terms for FFmpeg; point FFMPEG_DIR at an LGPL build to avoid that."
fi
if [ -z "${SIGN_IDENTITY:-}" ]; then
    echo "Ad-hoc signed: fine on this Mac. To share it, set SIGN_IDENTITY and notarize the .dmg:"
    echo "  xcrun notarytool submit $DMG --keychain-profile <profile> --wait && xcrun stapler staple $DMG"
fi
