#!/usr/bin/env bash
set -euo pipefail

# Ensures macos-app/Frameworks/GhosttyKit.xcframework is present.
# 1. Reuses an existing local GhosttyKit.xcframework matching the pinned version.
# 2. If scripts/ghosttykit-checksums.txt has a pinned SHA-256 for this version,
#    downloads, verifies, and extracts the prebuilt universal archive from GitHub Releases.
# 3. Otherwise falls back to building from source via scripts/build_ghosttykit.sh.
#
# Usage:
#   scripts/ensure_ghosttykit.sh [--build] [--universal]

FORCE_BUILD=0
REQUESTED_TARGET="native"
BUILD_ARGS=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --build)
      FORCE_BUILD=1
      shift
      ;;
    --universal)
      REQUESTED_TARGET="universal"
      BUILD_ARGS+=("$1")
      shift
      ;;
    --native)
      REQUESTED_TARGET="native"
      BUILD_ARGS+=("$1")
      shift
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
CHECKSUMS_FILE="${ROOT_DIR}/scripts/ghosttykit-checksums.txt"
OUT_DIR="${ROOT_DIR}/macos-app/Frameworks/GhosttyKit.xcframework"
RESOURCES_OUT_DIR="${ROOT_DIR}/macos-app/Frameworks/GhosttyKitResources"
GHOSTTY_VERSION="$(sed -n 's/^GHOSTTY_VERSION="\([^"]*\)"/\1/p' "${ROOT_DIR}/scripts/build_ghosttykit.sh" | head -n 1)"
RELEASE_REPO="${GITCRAFT_GHOSTTYKIT_REPO:-goldspanlabs/GitCraft}"
ARCHIVE_NAME="GhosttyKit.xcframework.tar.gz"
TAG="ghosttykit-${GHOSTTY_VERSION}"
DOWNLOAD_URL="https://github.com/${RELEASE_REPO}/releases/download/${TAG}/${ARCHIVE_NAME}"

if [[ -z "${GHOSTTY_VERSION}" ]]; then
  echo "ERROR: Could not determine GHOSTTY_VERSION from scripts/build_ghosttykit.sh" >&2
  exit 1
fi

if [[ "${FORCE_BUILD}" -eq 0 && -d "${OUT_DIR}" && -d "${RESOURCES_OUT_DIR}" && -f "${RESOURCES_OUT_DIR}/.ghosttykit_stamp" ]]; then
  STAMP="$(cat "${RESOURCES_OUT_DIR}/.ghosttykit_stamp")"
  if [[ "${STAMP}" == "${GHOSTTY_VERSION}-${REQUESTED_TARGET}" || "${STAMP}" == "${GHOSTTY_VERSION}-universal" || "${STAMP}" == "${GHOSTTY_VERSION}-prebuilt" ]]; then
    echo "==> Reusing existing GhosttyKit.xcframework (${STAMP})"
    exit 0
  fi
fi

EXPECTED_SHA=""
if [[ "${FORCE_BUILD}" -eq 0 && -f "${CHECKSUMS_FILE}" ]]; then
  EXPECTED_SHA="$(awk -v ver="${GHOSTTY_VERSION}" '$1 == ver && $1 !~ /^#/ { print $2; exit }' "${CHECKSUMS_FILE}")"
fi

if [[ -n "${EXPECTED_SHA}" ]]; then
  TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/gitcraft-ghosttykit.XXXXXX")"
  trap 'rm -rf "${TMP_DIR}"' EXIT
  TMP_TAR="${TMP_DIR}/${ARCHIVE_NAME}"
  TMP_EXTRACT="${TMP_DIR}/extract"
  mkdir -p "${TMP_EXTRACT}"

  echo "==> Downloading prebuilt GhosttyKit.xcframework (${GHOSTTY_VERSION}) from ${TAG}..."
  if curl -fSL --connect-timeout 15 --max-time 600 --retry 3 --retry-delay 2 -o "${TMP_TAR}" "${DOWNLOAD_URL}"; then
    ACTUAL_SHA="$(shasum -a 256 "${TMP_TAR}" | awk '{print $1}')"
    if [[ "${ACTUAL_SHA}" != "${EXPECTED_SHA}" ]]; then
      echo "ERROR: GhosttyKit archive SHA-256 mismatch!" >&2
      echo "  expected: ${EXPECTED_SHA}" >&2
      echo "  actual:   ${ACTUAL_SHA}" >&2
      exit 1
    fi

    # Reject symlinks, hardlinks, or path traversal entries in downloaded archive.
    python3 - "${TMP_TAR}" <<'PY'
import sys, tarfile
with tarfile.open(sys.argv[1], "r:gz") as tf:
    for member in tf.getmembers():
        if member.issym() or member.islnk():
            raise SystemExit(f"Unsafe link entry in archive: {member.name}")
        if member.name.startswith("/") or ".." in member.name.split("/"):
            raise SystemExit(f"Unsafe path in archive: {member.name}")
PY

    tar --no-same-owner -xzf "${TMP_TAR}" -C "${TMP_EXTRACT}"
    if [[ ! -d "${TMP_EXTRACT}/GhosttyKit.xcframework" ]]; then
      echo "ERROR: Downloaded archive did not contain GhosttyKit.xcframework" >&2
      exit 1
    fi

    XCODE_RANLIB="$(xcrun --find ranlib)"
    while IFS= read -r -d '' archive; do
      "${XCODE_RANLIB}" "${archive}"
    done < <(find "${TMP_EXTRACT}/GhosttyKit.xcframework" -name "*.a" -print0)

    mkdir -p "$(dirname "${OUT_DIR}")"
    rm -rf "${OUT_DIR}"
    mv "${TMP_EXTRACT}/GhosttyKit.xcframework" "${OUT_DIR}"
    if [[ -d "${TMP_EXTRACT}/GhosttyKitResources" ]]; then
      rm -rf "${RESOURCES_OUT_DIR}"
      mv "${TMP_EXTRACT}/GhosttyKitResources" "${RESOURCES_OUT_DIR}"
      printf '%s\n' "${GHOSTTY_VERSION}-prebuilt" > "${RESOURCES_OUT_DIR}/.ghosttykit_stamp"
    fi
    echo "==> Installed verified prebuilt GhosttyKit.xcframework to ${OUT_DIR}"
    exit 0
  else
    echo "==> Prebuilt GhosttyKit download failed; falling back to local build..." >&2
  fi
fi

exec "${ROOT_DIR}/scripts/build_ghosttykit.sh" ${BUILD_ARGS[@]+"${BUILD_ARGS[@]}"}
