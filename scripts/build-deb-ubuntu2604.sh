#!/usr/bin/env bash
set -euo pipefail

# Build a native Ubuntu 26.04 LTS .deb package for Lumen inside an official ubuntu:26.04 container
# so the binary links against Ubuntu 26.04's exact shared library SONAMEs and glibc.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="0.1.0"
PKG_REV="1"
ARCH="amd64"
OUT_DIR="${REPO_ROOT}/dist"
DEB_NAME="lumen_${VERSION}-${PKG_REV}_ubuntu26.04_${ARCH}.deb"

RUSTUP_DIR="${RUSTUP_HOME:-/opt/rustup}"
CARGO_DIR="${CARGO_HOME:-/opt/cargo}"

mkdir -p "${OUT_DIR}"

docker run --rm \
  -v "${REPO_ROOT}:/src" \
  -v "${RUSTUP_DIR}:/opt/rustup:ro" \
  -v "${CARGO_DIR}:/opt/cargo" \
  -e HOME=/root \
  -e RUSTUP_HOME=/opt/rustup \
  -e CARGO_HOME=/opt/cargo \
  -e CARGO_TARGET_DIR=/src/target-ubuntu2604 \
  -e PATH="/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
  -e DEBIAN_FRONTEND=noninteractive \
  ubuntu:26.04 bash -euxo pipefail -c '
    apt-get update
    apt-get install -y --no-install-recommends \
      build-essential \
      pkg-config \
      libclang-dev \
      dpkg-dev \
      ca-certificates \
      libheif-dev \
      libde265-dev \
      libdav1d-dev \
      libaom-dev \
      liblcms2-dev \
      libavcodec-dev \
      libavformat-dev \
      libavutil-dev \
      libavfilter-dev \
      libavdevice-dev \
      libswscale-dev \
      libswresample-dev \
      libplacebo-dev \
      libsqlite3-dev \
      libasound2-dev

    cd /src
    cargo build --release -p viewer-ui

    BIN=/src/target-ubuntu2604/release/lumen
    STAGE=/tmp/lumen-deb
    rm -rf "${STAGE}"
    mkdir -p "${STAGE}/DEBIAN" \
             "${STAGE}/usr/bin" \
             "${STAGE}/usr/share/applications" \
             "${STAGE}/usr/share/icons/hicolor/scalable/apps"

    install -m 0755 "${BIN}" "${STAGE}/usr/bin/lumen"
    install -m 0644 /src/packaging/lumen.desktop "${STAGE}/usr/share/applications/lumen.desktop"
    install -m 0644 /src/packaging/lumen.svg "${STAGE}/usr/share/icons/hicolor/scalable/apps/lumen.svg"

    # Compute exact runtime Depends for Ubuntu 26.04 via dpkg-shlibdeps
    mkdir -p /tmp/shlibs-work/debian
    cat > /tmp/shlibs-work/debian/control <<EOF
Source: lumen
Section: graphics
Priority: optional
Maintainer: Lumen Developers <noreply@example.com>

Package: lumen
Architecture: amd64
Description: Native Linux photo and video viewer
EOF
    cd /tmp/shlibs-work
    SHLIBS="$(dpkg-shlibdeps -O "${STAGE}/usr/bin/lumen" | sed -n "s/^shlibs:Depends=//p")"
    INSTALLED_KB="$(du -sk "${STAGE}/usr" | cut -f1)"

    cat > "${STAGE}/DEBIAN/control" <<EOF
Package: lumen
Version: '"${VERSION}-${PKG_REV}"'
Section: graphics
Priority: optional
Architecture: '"${ARCH}"'
Installed-Size: ${INSTALLED_KB}
Depends: ${SHLIBS}, libxkbcommon0, libwayland-client0, libxkbcommon-x11-0
Recommends: libheif-plugin-libde265, libheif-plugin-dav1d, libheif-plugin-aomdec, mesa-vulkan-drivers, mesa-va-drivers
Maintainer: Lumen Developers <noreply@example.com>
Homepage: https://github.com/mathieu-773/lumen
Description: Fast, keyboard-first, non-destructive Linux photo & video viewer
 Native Rust photo and video viewer built on Rune (wgpu/Vulkan), SQLite,
 libheif, ffmpeg (VA-API), libplacebo, lcms2, and offline GeoNames geocoding.
EOF

    dpkg-deb --build --root-owner-group "${STAGE}" "/src/dist/'"${DEB_NAME}"'"
    dpkg-deb -I "/src/dist/'"${DEB_NAME}"'"

    # Smoke-test installing the built .deb and running headless snapshot inside Ubuntu 26.04
    apt-get install -y --no-install-recommends "/src/dist/'"${DEB_NAME}"'"
    lumen --scene gallery-grid --size 1440x900 --scale 1 --settle --snap /tmp/verify_2604.png
    ls -lh /tmp/verify_2604.png "/src/dist/'"${DEB_NAME}"'"
  '

echo "Built: ${OUT_DIR}/${DEB_NAME}"
