#!/usr/bin/env bash
set -euo pipefail

# Build and install SmartPSS-Linux as an x86_64 Flatpak on Fedora or Debian/Ubuntu.
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="$(grep -m1 '^version = ' crates/smartpss-linux/Cargo.toml | cut -d'"' -f2)"
BUNDLE="SmartPSS-Linux-v${VERSION}-x86_64.flatpak"

echo "==> Building SmartPSS-Linux v${VERSION}..."
echo "==> Ensuring Flathub remote and GNOME 51 SDK + Rust + H.265 codecs-extra..."
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user -y flathub \
  org.gnome.Platform//51 \
  org.gnome.Sdk//51 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08 \
  org.freedesktop.Platform.codecs-extra//26.08-extra

echo "==> Building and installing org.smartpss.SmartPSSLinux v${VERSION}..."
flatpak-builder --user --install --force-clean \
  --disable-rofiles-fuse \
  --repo=repo \
  build-dir \
  flatpak/org.smartpss.SmartPSSLinux.yml

echo "==> Exporting portable single-file bundle: ${BUNDLE}"
flatpak build-bundle repo "${BUNDLE}" org.smartpss.SmartPSSLinux

echo "Done! Launch with: flatpak run org.smartpss.SmartPSSLinux"
