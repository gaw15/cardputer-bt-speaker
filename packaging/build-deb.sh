#!/bin/bash
set -euo pipefail

# Build the Debian package for the Cardputer Zero AppStore.
# Run on Linux (or in a Debian container). Requires dpkg-deb and python3.
#
#   packaging/build-deb.sh   (PKG_MAINTAINER overrides the default Maintainer)
#
# The store rejects packages whose Maintainer is a placeholder, so it must be
# set to a real name and e-mail (here or via the environment).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

# Version and names come from app-builder.json, the store's source of truth.
read_meta() { python3 -c "import json,sys; print(json.load(open('$ROOT/app-builder.json'))$1)"; }
PKG_NAME="$(read_meta "['package_name']")"
BIN_NAME="$(read_meta "['bin_name']")"
APP_NAME="$(read_meta "['app_name']")"
PKG_VERSION="${PKG_VERSION:-$(read_meta "['version']")}"
PKG_REVISION="${PKG_REVISION:-1}"
ARCH="arm64"

PKG_MAINTAINER="${PKG_MAINTAINER:-Oleksandr Havrylov <gaw1507@gmail.com>}"
if [[ -z "$PKG_MAINTAINER" ]] || [[ "$PKG_MAINTAINER" =~ (TODO|Your\ Name|example\.(com|invalid)|noreply@) ]]; then
  echo "ERROR: set PKG_MAINTAINER to your real \"Name <email>\" (store rejects placeholders)" >&2
  exit 1
fi

CARGO_VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
if [[ "$CARGO_VERSION" != "$PKG_VERSION" ]]; then
  echo "ERROR: Cargo.toml version ($CARGO_VERSION) != app-builder.json version ($PKG_VERSION)" >&2
  exit 1
fi

BINARY="${BINARY:-$ROOT/dist/linux-aarch64-gui/$BIN_NAME}"
OUT_DIR="${OUT_DIR:-$ROOT/dist}"
WORK_DIR="${WORK_DIR:-$ROOT/build/deb/${PKG_NAME}_${PKG_VERSION}-${PKG_REVISION}_${ARCH}}"

if [[ ! -f "$BINARY" ]]; then
  echo "ERROR: binary not found: $BINARY" >&2
  echo "Build it first (packaging/build-docker.sh) or set BINARY=/path/to/$BIN_NAME" >&2
  exit 1
fi
if command -v file >/dev/null 2>&1 && ! file "$BINARY" | grep -q 'ARM aarch64'; then
  echo "ERROR: $BINARY is not an aarch64 binary: $(file -b "$BINARY")" >&2
  exit 1
fi

DEBIAN="$WORK_DIR/DEBIAN"
rm -rf "$WORK_DIR"
mkdir -p "$DEBIAN"

# Binary
install -Dm755 "$BINARY" "$WORK_DIR/usr/bin/$BIN_NAME"

# APPLaunch wrapper (sets fullscreen + KMS/DRM video driver)
install -Dm755 "$SCRIPT_DIR/cardputer-bt-speaker-wrapper" "$WORK_DIR/usr/share/APPLaunch/bin/$BIN_NAME"

# Launcher entry and icon (icon name is package-specific to avoid collisions)
sed -e "s|@APP_NAME@|$APP_NAME|" -e "s|@BIN_NAME@|$BIN_NAME|g" \
  "$SCRIPT_DIR/cardputer-bt-speaker.desktop" > "$WORK_DIR/desktop.tmp"
install -Dm644 "$WORK_DIR/desktop.tmp" "$WORK_DIR/usr/share/APPLaunch/applications/$BIN_NAME.desktop"
rm "$WORK_DIR/desktop.tmp"
install -Dm644 "$SCRIPT_DIR/icon.png" "$WORK_DIR/usr/share/APPLaunch/share/images/$BIN_NAME.png"

# App metadata
install -Dm644 "$ROOT/app-builder.json" "$WORK_DIR/usr/share/$PKG_NAME/app-builder.json"

# Docs/license
install -Dm644 "$ROOT/LICENSE" "$WORK_DIR/usr/share/doc/$PKG_NAME/copyright"
install -Dm644 "$ROOT/README.md" "$WORK_DIR/usr/share/doc/$PKG_NAME/README.md"

INSTALLED_SIZE="$(du -sk --exclude=DEBIAN "$WORK_DIR" | cut -f1)"

cat > "$DEBIAN/control" <<EOF
Package: $PKG_NAME
Version: ${PKG_VERSION}-${PKG_REVISION}
Section: sound
Priority: optional
Architecture: $ARCH
Installed-Size: $INSTALLED_SIZE
Maintainer: $PKG_MAINTAINER
Depends: libc6, bluez, bluez-tools, libsdl2-2.0-0, libsdl2-ttf-2.0-0, fonts-dejavu-core
Recommends: pipewire-pulse | pulseaudio-module-bluetooth | bluez-alsa-utils, pulseaudio-utils, alsa-utils, rfkill
Description: Bluetooth speaker for Cardputer Zero
 Turn M5Stack Cardputer Zero into a Bluetooth speaker (A2DP sink)
 with simple ON/OFF UI and volume control.
EOF
# No maintainer scripts: plain GUI app, no service, nothing to set up.

mkdir -p "$OUT_DIR"
OUT="$OUT_DIR/${PKG_NAME}_${PKG_VERSION}-${PKG_REVISION}_${ARCH}.deb"

dpkg-deb --root-owner-group --build "$WORK_DIR" "$OUT"
echo "OK: $OUT"
dpkg-deb --info "$OUT"
dpkg-deb --contents "$OUT"
