#!/usr/bin/env bash
set -euo pipefail

# Fast, quiet, token-efficient Ubuntu 26.04 LTS .deb builder for Lumen.
#
# Usage:
#   ./scripts/build-deb-ubuntu2604.sh [--profile dist|release] [--no-smoke] [--rebuild-image]
#
# Verbose docker/cargo/apt logs are written to dist/build-deb.log.
# On success, prints only a short summary. On failure, prints the last 40 lines of the log.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "${REPO_ROOT}/Cargo.toml" | head -n1)"
PKG_REV="1"
ARCH="amd64"
PROFILE="dist"
RUN_SMOKE=1
REBUILD_IMAGE=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile)
      PROFILE="${2:?missing value for --profile}"
      shift 2
      ;;
    --no-smoke)
      RUN_SMOKE=0
      shift
      ;;
    --rebuild-image)
      REBUILD_IMAGE=1
      shift
      ;;
    -h|--help)
      sed -n '4,10p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

OUT_DIR="${REPO_ROOT}/dist"
LOG_FILE="${OUT_DIR}/build-deb.log"
DEB_NAME="lumen_${VERSION}-${PKG_REV}_${ARCH}.deb"
DOCKERFILE="${REPO_ROOT}/packaging/Dockerfile.ubuntu2604-builder"
IMAGE_HASH="$(sha256sum "${DOCKERFILE}" | cut -c1-12)"
BUILDER_IMAGE="lumen-builder:ubuntu26.04-${IMAGE_HASH}"

RUSTUP_DIR="${RUSTUP_HOME:-/opt/rustup}"
CARGO_DIR="${CARGO_HOME:-/opt/cargo}"

mkdir -p "${OUT_DIR}"
: > "${LOG_FILE}"

fail_with_log() {
  echo "FAILED (see ${LOG_FILE}). Last 40 lines:" >&2
  tail -n 40 "${LOG_FILE}" >&2
  exit 1
}

trap 'rc=$?; if [[ $rc -ne 0 ]]; then fail_with_log; fi' ERR

START_TS="$(date +%s)"
IMAGE_STATUS="cache-hit"
if [[ "${REBUILD_IMAGE}" -eq 1 ]] || ! docker image inspect "${BUILDER_IMAGE}" >/dev/null 2>&1; then
  IMAGE_STATUS="rebuilt"
  docker build -q -f "${DOCKERFILE}" -t "${BUILDER_IMAGE}" "${REPO_ROOT}/packaging" >>"${LOG_FILE}" 2>&1
fi

BUILD_START_TS="$(date +%s)"
docker run --rm \
  -v "${REPO_ROOT}:/src" \
  -v "${RUSTUP_DIR}:/opt/rustup:ro" \
  -v "${CARGO_DIR}:/opt/cargo" \
  -e HOME=/root \
  -e RUSTUP_HOME=/opt/rustup \
  -e CARGO_HOME=/opt/cargo \
  -e CARGO_TARGET_DIR=/src/target-ubuntu2604 \
  -e PATH="/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
  -e PROFILE="${PROFILE}" \
  -e VERSION="${VERSION}" \
  -e PKG_REV="${PKG_REV}" \
  -e ARCH="${ARCH}" \
  -e DEB_NAME="${DEB_NAME}" \
  "${BUILDER_IMAGE}" bash -euo pipefail -c '
    cd /src
    if command -v mold >/dev/null 2>&1; then
      export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-fuse-ld=mold"
    fi
    cargo build --profile "${PROFILE}" -p viewer-ui

    BIN="/src/target-ubuntu2604/${PROFILE}/lumen"
    STAGE=/tmp/lumen-deb
    rm -rf "${STAGE}"
    mkdir -p "${STAGE}/DEBIAN" \
             "${STAGE}/usr/bin" \
             "${STAGE}/usr/share/applications" \
             "${STAGE}/usr/share/icons/hicolor/scalable/apps"

    install -m 0755 "${BIN}" "${STAGE}/usr/bin/lumen"
    install -m 0644 /src/packaging/lumen.desktop "${STAGE}/usr/share/applications/lumen.desktop"
    install -m 0644 /src/packaging/lumen.svg "${STAGE}/usr/share/icons/hicolor/scalable/apps/lumen.svg"

    mkdir -p /tmp/shlibs-work/debian
    cat > /tmp/shlibs-work/debian/control <<EOF
Source: lumen
Section: graphics
Priority: optional
Maintainer: Lumen Developers <noreply@example.com>

Package: lumen
Architecture: ${ARCH}
Description: Native Linux photo and video viewer
EOF
    cd /tmp/shlibs-work
    SHLIBS="$(dpkg-shlibdeps -O "${STAGE}/usr/bin/lumen" | sed -n "s/^shlibs:Depends=//p")"
    INSTALLED_KB="$(du -sk "${STAGE}/usr" | cut -f1)"

    cat > "${STAGE}/DEBIAN/control" <<EOF
Package: lumen
Version: ${VERSION}-${PKG_REV}
Section: graphics
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_KB}
Depends: ${SHLIBS}, libvulkan1, libxkbcommon0, libwayland-client0, libxkbcommon-x11-0, libgstreamer1.0-0, libgstreamer-plugins-base1.0-0, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-libav
Recommends: libheif-plugin-ffmpegdec, libheif-plugin-libde265, libheif-plugin-dav1d, libheif-plugin-aomdec, mesa-vulkan-drivers, mesa-va-drivers, gstreamer1.0-pipewire
Maintainer: Lumen Developers <noreply@example.com>
Homepage: https://github.com/mathieu-773/lumen
Description: Fast, keyboard-first, non-destructive Linux photo & video viewer
 Native Rust photo and video viewer built on Rune (Vulkan/Wayland/X11), SQLite,
 GStreamer/VA-API DMA-BUF video playback, libheif, ffmpeg, libplacebo, lcms2,
 and offline GeoNames geocoding.
EOF

    dpkg-deb -Zxz -z9 --build --root-owner-group "${STAGE}" "/src/dist/${DEB_NAME}"
  ' >>"${LOG_FILE}" 2>&1
BUILD_END_TS="$(date +%s)"

SMOKE_STATUS="skipped"
if [[ "${RUN_SMOKE}" -eq 1 ]]; then
  SMOKE_STATUS="PASS"
  docker run --rm \
    -v "${OUT_DIR}:/dist:ro" \
    -e DEBIAN_FRONTEND=noninteractive \
    -e DEB_NAME="${DEB_NAME}" \
    ubuntu:26.04 bash -euo pipefail -c '
      apt-get update -qq
      apt-get install -y -qq "/dist/${DEB_NAME}" >/dev/null
      if ldd /usr/bin/lumen | grep -q "not found"; then
        ldd /usr/bin/lumen | grep "not found" >&2
        exit 1
      fi
      test -f /usr/share/applications/lumen.desktop
      test -f /usr/share/icons/hicolor/scalable/apps/lumen.svg
    ' >>"${LOG_FILE}" 2>&1
fi

trap - ERR
TOTAL_SEC=$(( $(date +%s) - START_TS ))
BUILD_SEC=$(( BUILD_END_TS - BUILD_START_TS ))
BIN_SIZE="$(ls -lh "${REPO_ROOT}/target-ubuntu2604/${PROFILE}/lumen" | awk '{print $5}')"
DEB_SIZE="$(ls -lh "${OUT_DIR}/${DEB_NAME}" | awk '{print $5}')"
DEPENDS="$(dpkg-deb -f "${OUT_DIR}/${DEB_NAME}" Depends)"

echo "OK: ${OUT_DIR}/${DEB_NAME}"
echo "  builder : ${BUILDER_IMAGE} (${IMAGE_STATUS})"
echo "  profile : ${PROFILE} (cargo+deb ${BUILD_SEC}s, total ${TOTAL_SEC}s)"
echo "  sizes   : bin=${BIN_SIZE}, deb=${DEB_SIZE} (xz -9)"
echo "  smoke   : ${SMOKE_STATUS}"
echo "  depends : ${DEPENDS}"
echo "  log     : ${LOG_FILE}"
