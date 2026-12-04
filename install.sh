#!/bin/sh
# Install Koyo from the latest GitHub release.
#
#   curl --proto '=https' --tlsv1.2 -LsSf \
#     https://raw.githubusercontent.com/Daffadon/koyo/main/install.sh | sh
#
# Linux installs under $PREFIX (default: ~/.local), matching the archive's
# install.sh. Set PREFIX to change it.
#
# macOS installs Koyo.app to /Applications, or ~/Applications when
# /Applications is not writable. Set KOYO_APP_DIR to choose another directory.
#
# Pin a release with KOYO_VERSION=v0.3.27.
set -eu

REPO=${KOYO_REPO:-Daffadon/koyo}
VERSION=${KOYO_VERSION:-latest}
case "$VERSION" in
    "" | latest) VERSION=latest ;;
    v*) ;;
    *) VERSION="v$VERSION" ;;
esac

if [ "$VERSION" = latest ]; then
    RELEASE_URL="https://github.com/$REPO/releases/latest/download"
else
    RELEASE_URL="https://github.com/$REPO/releases/download/$VERSION"
fi

fail() {
    echo "koyo-install: $*" >&2
    exit 1
}

command -v curl >/dev/null 2>&1 || fail "curl is required."
command -v tar >/dev/null 2>&1 || fail "tar is required."

case "$(uname -s):$(uname -m)" in
    Linux:x86_64 | Linux:amd64)
        asset=koyo-linux-x64.tar.gz
        platform=linux
        ;;
    Darwin:arm64 | Darwin:aarch64)
        asset=koyo-macos-arm64.tar.gz
        platform=macos
        ;;
    *)
        fail "unsupported platform $(uname -s) $(uname -m); Koyo ships Linux x64 and macOS arm64 builds."
        ;;
esac

tmp=$(mktemp -d "${TMPDIR:-/tmp}/koyo-install.XXXXXX")
trap 'rm -rf "$tmp"' 0 1 2 15

echo "Downloading Koyo $VERSION for $platform..."
curl --proto '=https' --tlsv1.2 -fsSL "$RELEASE_URL/$asset" -o "$tmp/$asset" ||
    fail "could not download $asset."
curl --proto '=https' --tlsv1.2 -fsSL "$RELEASE_URL/SHA256SUMS" -o "$tmp/SHA256SUMS" ||
    fail "could not download SHA256SUMS."

expected=$(awk -v file="$asset" '$2 == file || $2 == "*" file { print $1; exit }' "$tmp/SHA256SUMS")
[ -n "$expected" ] || fail "$asset is not listed in SHA256SUMS."

if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$tmp/$asset" | awk '{ print $1 }')
elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 "$tmp/$asset" | awk '{ print $1 }')
else
    fail "sha256sum or shasum is required to verify the download."
fi

expected=$(printf '%s' "$expected" | tr 'A-F' 'a-f')
actual=$(printf '%s' "$actual" | tr 'A-F' 'a-f')
[ "$actual" = "$expected" ] || fail "checksum mismatch for $asset."

mkdir -p "$tmp/unpack"
tar -xzf "$tmp/$asset" -C "$tmp/unpack"

if [ "$platform" = linux ]; then
    [ -f "$tmp/unpack/install.sh" ] || fail "archive does not contain install.sh."
    PREFIX=${PREFIX:-$HOME/.local}
    export PREFIX
    (cd "$tmp/unpack" && sh ./install.sh)
else
    [ -d "$tmp/unpack/Koyo.app" ] || fail "archive does not contain Koyo.app."
    app_dir=${KOYO_APP_DIR:-/Applications}
    if [ ! -d "$app_dir" ] || [ ! -w "$app_dir" ]; then
        app_dir="$HOME/Applications"
        mkdir -p "$app_dir"
    fi
    rm -rf "$app_dir/Koyo.app"
    if command -v ditto >/dev/null 2>&1; then
        ditto "$tmp/unpack/Koyo.app" "$app_dir/Koyo.app"
    else
        cp -R "$tmp/unpack/Koyo.app" "$app_dir/Koyo.app"
    fi
    xattr -dr com.apple.quarantine "$app_dir/Koyo.app" 2>/dev/null || true
    echo "Installed Koyo to $app_dir/Koyo.app"
fi

echo "Koyo is installed."
