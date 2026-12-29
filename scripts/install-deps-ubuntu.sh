#!/usr/bin/env bash
set -euo pipefail

# Install system dependencies for Lumen on Ubuntu 26.04 LTS / 24.04 LTS.
sudo apt-get update

BASE_PACKAGES=(
  build-essential
  pkg-config
  libclang-dev
  libheif-dev
  libde265-dev
  libdav1d-dev
  libaom-dev
  liblcms2-dev
  libavcodec-dev
  libavformat-dev
  libavutil-dev
  libavfilter-dev
  libavdevice-dev
  libswscale-dev
  libswresample-dev
  libplacebo-dev
  libsqlite3-dev
  libasound2-dev
  libxkbcommon0
  libwayland-client0
  libxkbcommon-x11-0
  mesa-vulkan-drivers
  ffmpeg
  unzip
)

OPTIONAL_HEIF_PLUGINS=(
  libheif-plugin-aomdec
  libheif-plugin-libde265
  libheif-plugin-dav1d
  libheif-plugin-x265
)

TO_INSTALL=("${BASE_PACKAGES[@]}")
for pkg in "${OPTIONAL_HEIF_PLUGINS[@]}"; do
  if apt-cache show "$pkg" >/dev/null 2>&1; then
    TO_INSTALL+=("$pkg")
  fi
done

sudo apt-get install -y --no-install-recommends "${TO_INSTALL[@]}"

echo "Done. Optional runtime audio/video helpers on Wayland desktop:"
echo "  pipewire libpipewire-0.3-0 libva2 mesa-va-drivers intel-media-va-driver"
