#!/usr/bin/env bash
# Build Koyo release assets locally when GitHub Actions is unavailable.
#
# Linux/WSL: builds Linux natively.
# macOS: builds the macOS app and dmg natively.
# Windows: use scripts/release-local.ps1 on a Windows host. A Windows release
# build needs fxc.exe before compilation, which only ships with the Windows SDK.
#
# Usage:
#   scripts/release-local.sh                 # host defaults
#   scripts/release-local.sh --targets linux
#   scripts/release-local.sh --skip-tests
#
# Requirements:
#   - Rust stable with the host toolchain
#   - Linux targets: none beyond normal build dependencies
#   - macOS targets: macOS host with Xcode command line tools
set -euo pipefail

cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' koyo/Cargo.toml | head -n1)
OUT_DIR=${OUT_DIR:-dist}
SKIP_TESTS=0
TARGETS=""

while [ $# -gt 0 ]; do
  case "$1" in
    --targets) TARGETS=$2; shift 2 ;;
    --out) OUT_DIR=$2; shift 2 ;;
    --skip-tests) SKIP_TESTS=1; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done

HOST_OS=$(uname -s)
if [ -z "$TARGETS" ]; then
  case "$HOST_OS" in
    Darwin) TARGETS="macos" ;;
    *) TARGETS="linux" ;;
  esac
fi

mkdir -p "$OUT_DIR"
OUT_DIR=$(cd "$OUT_DIR" && pwd)

have() { command -v "$1" >/dev/null 2>&1; }

sha256() {
  if have sha256sum; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}

if [ "$SKIP_TESTS" -eq 0 ]; then
  echo "==> Tests"
  cargo test --workspace --locked
fi

echo "==> Version $VERSION, targets: $TARGETS"

for target in ${TARGETS//,/ }; do
  case "$target" in
    linux)
      echo "==> Building Linux x64"
      cargo build --locked --release -p koyo
      stage="$OUT_DIR/.koyo-linux"
      rm -rf "$stage"
      mkdir -p "$stage"
      cp target/release/koyo "$stage/koyo"
      cp koyo/assets/koyo.png "$stage/koyo.png"
      cp packaging/linux/koyo.desktop packaging/linux/install.sh "$stage/"
      chmod +x "$stage/koyo" "$stage/install.sh"
      tar -cf - -C "$stage" koyo koyo.desktop koyo.png install.sh \
        | gzip -9 > "$OUT_DIR/koyo-linux-x64.tar.gz"
      rm -rf "$stage"
      ;;
    macos)
      if [ "$HOST_OS" != "Darwin" ]; then
        echo "macOS builds require a macOS host; skipping." >&2
        continue
      fi
      echo "==> Building macOS arm64"
      rustup target add aarch64-apple-darwin >/dev/null
      cargo build --locked --release -p koyo --target aarch64-apple-darwin
      app="$OUT_DIR/Koyo.app"
      rm -rf "$app"
      mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
      cp target/aarch64-apple-darwin/release/koyo "$app/Contents/MacOS/koyo"
      cp koyo/assets/koyo.icns "$app/Contents/Resources/koyo.icns"
      cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>Koyo</string>
  <key>CFBundleExecutable</key><string>koyo</string>
  <key>CFBundleIconFile</key><string>koyo.icns</string>
  <key>CFBundleIdentifier</key><string>com.daffadon.koyo</string>
  <key>CFBundleName</key><string>Koyo</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
      <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
      chmod +x "$app/Contents/MacOS/koyo"
      tar -cf - -C "$OUT_DIR" Koyo.app | gzip -9 > "$OUT_DIR/koyo-macos-arm64.tar.gz"
      dmg_stage=$(mktemp -d)
      cp -R "$app" "$dmg_stage/Koyo.app"
      ln -s /Applications "$dmg_stage/Applications"
      hdiutil create -volname "Koyo" -srcfolder "$dmg_stage" -ov -format UDZO \
        "$OUT_DIR/koyo-macos-arm64.dmg"
      rm -rf "$dmg_stage" "$app"
      ;;
    *)
      echo "Unknown target: $target" >&2
      exit 2
      ;;
  esac
done

cp install.sh install.ps1 "$OUT_DIR/"

echo "==> Checksums"
(
  cd "$OUT_DIR"
  rm -f SHA256SUMS
  files=$(find . -maxdepth 1 -type f ! -name 'SHA256SUMS' ! -name 'release-notes.md' | sort)
  [ -n "$files" ] || { echo "No release files were produced." >&2; exit 1; }
  sha256 $files > SHA256SUMS
)

echo "==> Release notes"
PREVIOUS=$(git describe --tags --abbrev=0 "v$VERSION^" 2>/dev/null || true)
{
  if [ -n "$PREVIOUS" ]; then
    echo "## Changes since $PREVIOUS"
  else
    echo "## Changes"
  fi
  echo
  git log --no-merges --invert-grep --grep='^chore(release): bump version' \
    --pretty=format:'- %s (`%h`)' "${PREVIOUS:+$PREVIOUS..}v$VERSION" 2>/dev/null || true
  echo
  echo
  echo "## Installation"
  echo
  echo "Install with curl or PowerShell from README.md, or verify downloads against SHA256SUMS."
  echo "Windows builds are unsigned; SmartScreen may warn."
} > "$OUT_DIR/release-notes.md"

echo
echo "Assets in $OUT_DIR:"
ls -1 "$OUT_DIR"
echo
echo "Upload them at https://github.com/Daffadon/koyo/releases/new?tag=v$VERSION"
