#!/usr/bin/env bash
set -euo pipefail

# Reproducible build script for GhosttyKit.xcframework (libghostty).
# Pins both the upstream Ghostty release tag and the exact Zig compiler + SHA-256.
#
# Usage:
#   scripts/build_ghosttykit.sh [--universal | --native] [--archive <output.tar.gz>]
#
# Output:
#   macos-app/Frameworks/GhosttyKit.xcframework

GHOSTTY_VERSION="v1.4.0"
GHOSTTY_REPO="https://github.com/ghostty-org/ghostty.git"
ZIG_VERSION="0.17.0"
ZIG_SHA256_ARM64="b607e9b9234790a008116ae5bdb71c6243b84b9fb42a53a9e70fde41c06c536a"
ZIG_SHA256_X86_64="4f9a1c5269aa17ebda5e6d3c2b89d6cbf36f7d2b22a0306e9ab98f25f95529c6"

XCFRAMEWORK_TARGET="native"
ARCHIVE_PATH=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --universal)
      XCFRAMEWORK_TARGET="universal"
      shift
      ;;
    --native)
      XCFRAMEWORK_TARGET="native"
      shift
      ;;
    --archive)
      ARCHIVE_PATH="${2:?--archive requires an output .tar.gz path}"
      shift 2
      ;;
    -h|--help)
      sed -n '3,12p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
if [[ -n "${ARCHIVE_PATH}" && "${ARCHIVE_PATH}" != /* ]]; then
  ARCHIVE_PATH="${PWD}/${ARCHIVE_PATH}"
fi
CACHE_DIR="${ROOT_DIR}/build/ghosttykit-cache"
OUT_DIR="${ROOT_DIR}/macos-app/Frameworks/GhosttyKit.xcframework"
RESOURCES_OUT_DIR="${ROOT_DIR}/macos-app/Frameworks/GhosttyKitResources"
GHOSTTY_SRC="${CACHE_DIR}/ghostty-${GHOSTTY_VERSION}"

mkdir -p "${CACHE_DIR}"

if ! xcrun -sdk macosx metal -v >/dev/null 2>&1; then
  echo "ERROR: Xcode Metal Toolchain is missing. Install it first with:" >&2
  echo "  xcodebuild -downloadComponent MetalToolchain" >&2
  exit 1
fi

ARCH="$(uname -m)"
case "${ARCH}" in
  arm64)
    ZIG_ARCH="aarch64-macos"
    ZIG_EXPECTED_SHA="${ZIG_SHA256_ARM64}"
    ;;
  x86_64)
    ZIG_ARCH="x86_64-macos"
    ZIG_EXPECTED_SHA="${ZIG_SHA256_X86_64}"
    ;;
  *)
    echo "Unsupported macOS architecture: ${ARCH}" >&2
    exit 1
    ;;
esac

ZIG_DIR="${CACHE_DIR}/zig-${ZIG_ARCH}-${ZIG_VERSION}"
ZIG_BIN="${ZIG_DIR}/zig"

if [[ ! -x "${ZIG_BIN}" ]]; then
  ZIG_TARBALL="${CACHE_DIR}/zig-${ZIG_ARCH}-${ZIG_VERSION}.tar.xz"
  ZIG_URL="https://ziglang.org/download/${ZIG_VERSION}/zig-${ZIG_ARCH}-${ZIG_VERSION}.tar.xz"
  echo "==> Downloading Zig ${ZIG_VERSION} (${ZIG_ARCH})..."
  curl -fsSL "${ZIG_URL}" -o "${ZIG_TARBALL}"
  ACTUAL_SHA="$(shasum -a 256 "${ZIG_TARBALL}" | awk '{print $1}')"
  if [[ "${ACTUAL_SHA}" != "${ZIG_EXPECTED_SHA}" ]]; then
    echo "ERROR: Zig tarball SHA-256 mismatch!" >&2
    echo "  expected: ${ZIG_EXPECTED_SHA}" >&2
    echo "  actual:   ${ACTUAL_SHA}" >&2
    rm -f "${ZIG_TARBALL}"
    exit 1
  fi
  echo "==> Extracting Zig ${ZIG_VERSION}..."
  rm -rf "${ZIG_DIR}"
  tar -xJf "${ZIG_TARBALL}" -C "${CACHE_DIR}"
  rm -f "${ZIG_TARBALL}"
fi

if [[ ! -d "${GHOSTTY_SRC}/.git" ]]; then
  echo "==> Cloning Ghostty ${GHOSTTY_VERSION}..."
  rm -rf "${GHOSTTY_SRC}"
  git clone --depth 1 --branch "${GHOSTTY_VERSION}" "${GHOSTTY_REPO}" "${GHOSTTY_SRC}"
fi

echo "==> Building GhosttyKit.xcframework (${GHOSTTY_VERSION}, target=${XCFRAMEWORK_TARGET})..."
(
  cd "${GHOSTTY_SRC}"
  # -Dsentry=false avoids linking a second crash handler inside GitCraft.
  # -Di18n=false avoids requiring gettext/msgfmt when Ghostty app resources aren't bundled.
  "${ZIG_BIN}" build \
    -Dsentry=false \
    -Di18n=false \
    -Demit-xcframework=true \
    -Dxcframework-target="${XCFRAMEWORK_TARGET}" \
    -Demit-macos-app=false \
    -Doptimize=ReleaseFast
)

BUILT_XCFRAMEWORK="${GHOSTTY_SRC}/macos/GhosttyKit.xcframework"
if [[ ! -d "${BUILT_XCFRAMEWORK}" ]]; then
  echo "ERROR: Expected xcframework at ${BUILT_XCFRAMEWORK} not found." >&2
  exit 1
fi

mkdir -p "$(dirname "${OUT_DIR}")"
TMP_OUT="${OUT_DIR}.tmp.$$"
rm -rf "${TMP_OUT}"
cp -R "${BUILT_XCFRAMEWORK}" "${TMP_OUT}"

# Refresh static archive ranlib index after copying (required on newer Xcode linkers).
XCODE_RANLIB="$(xcrun --find ranlib)"
while IFS= read -r -d '' archive; do
  "${XCODE_RANLIB}" "${archive}"
done < <(find "${TMP_OUT}" -name "*.a" -print0)

# Package Ghostty runtime resources (shell-integration + terminfo) alongside the XCFramework
# (outside the .xcframework bundle so Xcode's ProcessXCFramework signature check stays valid).
SHARE_DIR="${GHOSTTY_SRC}/zig-out/share"
if [[ -d "${SHARE_DIR}/ghostty/shell-integration" || -d "${SHARE_DIR}/terminfo" ]]; then
  TMP_RES="${RESOURCES_OUT_DIR}.tmp.$$"
  rm -rf "${TMP_RES}"
  mkdir -p "${TMP_RES}/ghostty"
  if [[ -d "${SHARE_DIR}/ghostty/shell-integration" ]]; then
    cp -R "${SHARE_DIR}/ghostty/shell-integration" "${TMP_RES}/ghostty/"
  fi
  if [[ -d "${SHARE_DIR}/terminfo" ]]; then
    cp -R "${SHARE_DIR}/terminfo" "${TMP_RES}/"
  fi
  if [[ -f "${GHOSTTY_SRC}/LICENSE" ]]; then
    cp "${GHOSTTY_SRC}/LICENSE" "${TMP_RES}/ghostty/LICENSE"
  fi
  rm -rf "${RESOURCES_OUT_DIR}"
  mv "${TMP_RES}" "${RESOURCES_OUT_DIR}"
fi

rm -rf "${OUT_DIR}"
mv "${TMP_OUT}" "${OUT_DIR}"
printf '%s\n' "${GHOSTTY_VERSION}-${XCFRAMEWORK_TARGET}" > "${RESOURCES_OUT_DIR}/.ghosttykit_stamp"

echo "==> Installed GhosttyKit.xcframework to ${OUT_DIR}"
du -sh "${OUT_DIR}"

if [[ -n "${ARCHIVE_PATH}" ]]; then
  mkdir -p "$(dirname "${ARCHIVE_PATH}")"
  rm -f "${ARCHIVE_PATH}"
  (
    cd "$(dirname "${OUT_DIR}")"
    ARCHIVE_ITEMS=("GhosttyKit.xcframework")
    if [[ -d "GhosttyKitResources" ]]; then
      ARCHIVE_ITEMS+=("GhosttyKitResources")
    fi
    COPYFILE_DISABLE=1 tar -czf "${ARCHIVE_PATH}" "${ARCHIVE_ITEMS[@]}"
  )
  echo "==> Archive written to ${ARCHIVE_PATH}"
  shasum -a 256 "${ARCHIVE_PATH}"
fi
