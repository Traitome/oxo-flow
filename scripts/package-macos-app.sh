#!/usr/bin/env bash
# Package the desktop shell as a macOS .app bundle, plus .zip and .dmg.
# Single packaging path shared by CI (build-macos job) and `make bundle-macos`
# so a locally produced bundle is byte-comparable with the released one.
#
# Idempotent: every run rebuilds oxo-flow.app from scratch (any previous
# bundle is removed first) and replaces the .zip/.dmg outputs, so running the
# script twice never nests Resources/static/static or leaves stale artifacts.
#
# Usage: scripts/package-macos-app.sh [target-triple] [version-label] [dist-dir]
#   target-triple   Rust target of an already-built desktop binary; empty
#                   means the host default (target/release).
#   version-label   String embedded in artifact names and CFBundleVersion
#                   (CI passes $RELEASE_TAG, e.g. v0.17.0; make passes v$VERSION).
#   dist-dir        Output directory for the .zip/.dmg (default: dist).
#
# Prerequisites: frontend BUILT (cd frontend && npm install && npm run build —
# the committed crates/oxo-flow-web/static only holds index.html and the svg
# icons; the JS/CSS bundle under static/assets/ is gitignored build output and
# is verified below), desktop shell built
# (crates/oxo-flow-desktop/target[/triple]/release/oxo-flow-desktop),
# assets/oxo-flow.icns present. Run from the repository root.
set -euo pipefail

TARGET="${1:-}"
VERSION_LABEL="${2:?version-label required (e.g. v0.17.0)}"
DIST="${3:-dist}"

DESKTOP_DIR="crates/oxo-flow-desktop/target/release"
if [ -n "$TARGET" ]; then
  DESKTOP_DIR="crates/oxo-flow-desktop/target/${TARGET}/release"
fi

STATIC_DIR="crates/oxo-flow-web/static"

for required in \
  "${DESKTOP_DIR}/oxo-flow-desktop" \
  "${STATIC_DIR}" \
  "assets/oxo-flow.icns"; do
  if [ ! -e "$required" ]; then
    echo "error: missing $required — build the frontend and the desktop shell first" >&2
    exit 1
  fi
done

# Verify the SPA is actually built. The committed static directory holds only
# index.html and the svg icons; every JS/CSS asset index.html references lives
# in the gitignored static/assets/ build output. Mirror the server's
# missing_spa_assets rule (crates/oxo-flow-web/src/server.rs): each local
# src=/href= reference in index.html must resolve to a file under static/, and
# static/assets/ must contain at least one file. Shipping an .app with an
# unbuilt SPA would only show the server's degraded "SPA not built" fallback.
STATIC_INDEX="${STATIC_DIR}/index.html"
if [ ! -f "${STATIC_INDEX}" ]; then
  echo "error: missing ${STATIC_INDEX} — run 'cd frontend && npm install && npm run build' first" >&2
  exit 1
fi
missing_refs=""
while IFS= read -r ref; do
  [ -n "$ref" ] || continue
  case "$ref" in
    http://*|https://*|data:*|mailto:*|\#*|//*) continue ;;
  esac
  rel="${ref%%\#*}"
  rel="${rel%%\?*}"
  rel="${rel#./}"
  rel="${rel#/}"
  if [ ! -f "${STATIC_DIR}/${rel}" ]; then
    missing_refs="${missing_refs}${missing_refs:+ }${ref}"
  fi
done < <(grep -oE '(src|href)="[^"]+"' "${STATIC_INDEX}" | sed -E 's/^(src|href)="//; s/"$//' || true)
assets_built=""
if [ -d "${STATIC_DIR}/assets" ] && [ -n "$(find "${STATIC_DIR}/assets" -maxdepth 1 -type f -print -quit 2>/dev/null || true)" ]; then
  assets_built="yes"
fi
if [ -n "$missing_refs" ] || [ -z "$assets_built" ]; then
  detail="${missing_refs:-${STATIC_DIR}/assets is empty}"
  echo "error: ${STATIC_DIR} is missing SPA build output (${detail}) — run 'cd frontend && npm install && npm run build' first" >&2
  exit 1
fi

# Hand-rolled .app bundle (cargo-bundle-style layout, extended with icon and
# code signature). The bundle executable is the wry-based desktop shell
# itself — a native window (WKWebView) around the embedded web server, no
# external browser involved:
# - Contents/MacOS/oxo-flow     desktop shell binary (serves the SPA on
#                               loopback and shows it in a native window;
#                               handles cwd=/ from Finder launches natively)
# - Contents/Resources/static   built SPA (served by the shell)
# - Contents/Resources/oxo-flow.icns
# - bundle-level ad-hoc code signature (arm64 macOS requires signed
#   executables; the linker's ad-hoc Mach-O signature is not a bundle
#   signature — unsigned bundles are reported as "damaged" by Gatekeeper on
#   Apple Silicon).
APP="oxo-flow.app"
# Rebuild from scratch: without this, a second run nests Resources/static/static.
rm -rf "${APP}"
mkdir -p "${APP}/Contents/MacOS" "${APP}/Contents/Resources"
cp "${DESKTOP_DIR}/oxo-flow-desktop" "${APP}/Contents/MacOS/oxo-flow"
cp -r "${STATIC_DIR}" "${APP}/Contents/Resources/static"
cp assets/oxo-flow.icns "${APP}/Contents/Resources/oxo-flow.icns"
PLIST="${APP}/Contents/Info.plist"
printf '<?xml version="1.0" encoding="UTF-8"?>\n' > "$PLIST"
printf '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n' >> "$PLIST"
printf '<plist version="1.0"><dict>\n' >> "$PLIST"
printf '  <key>CFBundleName</key><string>oxo-flow</string>\n' >> "$PLIST"
printf '  <key>CFBundleDisplayName</key><string>oxo-flow</string>\n' >> "$PLIST"
printf '  <key>CFBundleIdentifier</key><string>org.oxoflow.oxoflow</string>\n' >> "$PLIST"
printf '  <key>CFBundleVersion</key><string>%s</string>\n' "${VERSION_LABEL#v}" >> "$PLIST"
printf '  <key>CFBundleShortVersionString</key><string>%s</string>\n' "${VERSION_LABEL#v}" >> "$PLIST"
printf '  <key>CFBundlePackageType</key><string>APPL</string>\n' >> "$PLIST"
printf '  <key>CFBundleExecutable</key><string>oxo-flow</string>\n' >> "$PLIST"
printf '  <key>CFBundleIconFile</key><string>oxo-flow</string>\n' >> "$PLIST"
printf '  <key>LSMinimumSystemVersion</key><string>11.0</string>\n' >> "$PLIST"
printf '  <key>NSPrincipalClass</key><string>NSApplication</string>\n' >> "$PLIST"
printf '  <key>NSHighResolutionCapable</key><true/>\n' >> "$PLIST"
printf '</dict></plist>\n' >> "$PLIST"
# Ad-hoc (not Developer ID): makes the bundle internally consistent so
# Gatekeeper does not flag it as "damaged" once the download quarantine is
# cleared; a downloaded ad-hoc app is still blocked by Gatekeeper until the
# quarantine attribute is removed (see docs/guide/src/how-to/desktop-app.md).
codesign --force --deep --sign - "${APP}"
mkdir -p "$DIST"
ZIP_OUT="${DIST}/oxo-flow-${VERSION_LABEL}-desktop-${TARGET:-host}-app.zip"
DMG_OUT="${DIST}/oxo-flow-${VERSION_LABEL}-desktop-${TARGET:-host}.dmg"
# Remove stale artifacts first so a failing run never leaves an old bundle behind.
rm -f "${ZIP_OUT}" "${DMG_OUT}"
(cd "$DIST" && zip -qry "$(basename "${ZIP_OUT}")" "../${APP}")
if command -v hdiutil >/dev/null 2>&1; then
  hdiutil create -volname "oxo-flow" -srcfolder "${APP}" -ov -format UDZO "${DMG_OUT}"
else
  echo "hdiutil not found — produced ${ZIP_OUT} only (non-macOS host?)" >&2
fi
echo "→ ${DIST}/oxo-flow-${VERSION_LABEL}-desktop-${TARGET:-host}{-app.zip,.dmg}"
