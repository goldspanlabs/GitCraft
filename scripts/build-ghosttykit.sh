#!/usr/bin/env bash
# Builds a trimmed arm64-macos GhosttyKit.xcframework from a Ghostty checkout and installs it
# into macos-app/Frameworks/GhosttyKit.xcframework so SwiftPM links libghostty automatically.
#
# Usage:
#   GHOSTTY_SRC=/path/to/ghostty ./scripts/build-ghosttykit.sh
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
GHOSTTY_SRC="${GHOSTTY_SRC:-}"
OUT_DIR="${ROOT_DIR}/macos-app/Frameworks/GhosttyKit.xcframework"

if [[ -z "${GHOSTTY_SRC}" || ! -d "${GHOSTTY_SRC}" ]]; then
    echo "error: set GHOSTTY_SRC to a local Ghostty repository checkout" >&2
    exit 1
fi

(
    cd "${GHOSTTY_SRC}"
    zig build -Doptimize=ReleaseFast -Dxcframework-target=native -Dapp-runtime=none -Demit-xcframework=true
)

BUILT="${GHOSTTY_SRC}/macos/GhosttyKit.xcframework"
if [[ ! -d "${BUILT}" ]]; then
    echo "error: expected xcframework at ${BUILT}" >&2
    exit 1
fi

rm -rf "${OUT_DIR}"
mkdir -p "$(dirname "${OUT_DIR}")"
cp -R "${BUILT}" "${OUT_DIR}"
echo "Installed trimmed arm64-macos GhosttyKit.xcframework to ${OUT_DIR}"
