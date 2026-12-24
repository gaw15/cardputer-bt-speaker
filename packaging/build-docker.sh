#!/bin/bash
set -euo pipefail

# Build the aarch64 GUI binary and the .deb in an arm64 Debian container.
# Works from Linux, macOS or Windows (Git Bash / WSL) with Docker installed.
# On x86 hosts Docker runs the arm64 image under QEMU emulation (slow, ~15 min).
#
#   packaging/build-docker.sh   (PKG_MAINTAINER overrides the default Maintainer)

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG_MAINTAINER="${PKG_MAINTAINER:-Oleksandr Havrylov <gaw1507@gmail.com>}"

MSYS_NO_PATHCONV=1 docker run --rm --platform linux/arm64 \
  -e PKG_MAINTAINER="$PKG_MAINTAINER" \
  -e CARGO_TARGET_DIR=/work/target/docker-arm64 \
  -v "$ROOT:/work" -w /work rust:1-bookworm bash -euc '
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends pkg-config libsdl2-dev libsdl2-ttf-dev file python3 >/dev/null
    cargo build --release --locked
    install -Dm755 target/docker-arm64/release/cardputer-bt-speaker dist/linux-aarch64-gui/cardputer-bt-speaker
    packaging/build-deb.sh
  '
