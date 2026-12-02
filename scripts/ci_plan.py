#!/usr/bin/env python3
"""Decide which CI jobs a change needs, so costly macOS runners only start when useful.

Writes these outputs to $GITHUB_OUTPUT:
  rust         'true' if the Linux Rust job should run (fmt + clippy)
  rust_tests   'true' if that job should also run the Rust tests
  macos        'true' if the macOS app build + UI tests should run
  swift_tests  'true' if Swift unit tests should run in the app build
  ui_matrix    JSON list of {"shard": n, "classes": "A B C"} for the UI test jobs ('[]' = none)

Environment:
  EVENT_NAME   github.event_name
  LABELS       JSON list of the pull request's label names (pull requests only)
  CHANGED      newline-separated changed file paths (pull requests only)
  TEST_CLASS   optional workflow_dispatch input: comma-separated UI test classes or Class/testMethod
"""
import glob
import json
import math
import os
import re
import sys

UI_DIR = "macos-app/UITests/GitCraftUITests"
UI_TEST_FILE = re.compile(re.escape(UI_DIR) + r"/[A-Za-z0-9_]+UITests\.swift$")
# The macOS build and tests run on main, on manual runs, and on pull requests carrying this
# label. Other pull requests only get the Linux Rust checks.
RUN_TESTS_LABEL = "run-ui-tests"
MAX_SHARDS = 4
TESTS_PER_SHARD = 10  # don't spin up another macOS runner for fewer tests than this

# Files that can never affect a build or test result.
IGNORED_PREFIXES = (
    "docs/",
    ".githooks/",
    ".github/workflows/coverage.yml",
    ".github/workflows/release.yml",
)
IGNORED_SUFFIXES = (".md",)
IGNORED_NAMES = {"LICENSE", ".gitignore"}
# Changes under rust-core/ that alter what the Swift app links against or generates.
RUST_FFI_FILES = {
    "rust-core/src/gitcraft_core.udl",
    "rust-core/Cargo.toml",
    "rust-core/Cargo.lock",
    "rust-core/build.rs",
}
# A change to the CI plumbing itself must exercise everything.
CI_FILES = {".github/workflows/ci.yml", "scripts/ci_plan.py", "rust-toolchain.toml"}


def ignored(path):
    return (
        path.startswith(IGNORED_PREFIXES)
        or path.endswith(IGNORED_SUFFIXES)
        or path in IGNORED_NAMES
    )


def test_counts():
    """Map every UI test class to its number of test methods."""
    counts = {}
    for path in sorted(glob.glob(f"{UI_DIR}/*UITests.swift")):
        name = os.path.basename(path).removesuffix(".swift")
        with open(path) as f:
            counts[name] = len(re.findall(r"\bfunc\s+test\w+\s*\(", f.read()))
    return counts


# Measured CI durations (seconds) per UI test class, used to balance shards evenly.
# Classes not listed here fall back to test_count * 12s.
CLASS_WEIGHTS = {
    "DragDropUITests": 229,
    "ShortcutUITests": 197,
    "WorktreeUITests": 185,
    "RemoteUITests": 111,
    "ConfirmationUITests": 101,
    "AgentSettingsUITests": 79,
    "AgentCommitMessageUITests": 72,
    "RepositoryStateUITests": 72,
    "RepositoryMenuUITests": 67,
    "MergeRebaseUITests": 66,
    "StashUITests": 66,
    "MergeTypeUITests": 54,
    "ConflictUITests": 49,
    "BranchUITests": 49,
    "DiscardAllUITests": 44,
    "StagingUITests": 41,
    "BranchDeleteUITests": 39,
    "SquashUITests": 35,
    "CommitGatingUITests": 29,
    "IgnoreAndWatchUITests": 29,
    "FileListKeyboardUITests": 20,
    "RepositoryUITests": 14,
    "FileMenuUITests": 12,
    "GitAvailabilityUITests": 9,
}


def balance(classes, counts, shard_count):
    """Greedy balance of classes over shards by measured duration (falling back to test count)."""
    def weight(name):
        base = name.split("/")[0]
        if "/" in name:
            return max(1, round(CLASS_WEIGHTS.get(base, counts.get(base, 1) * 12) / max(counts.get(base, 1), 1)))
        return CLASS_WEIGHTS.get(base, counts.get(base, 1) * 12)

    buckets = [[] for _ in range(shard_count)]
    loads = [0] * shard_count
    for name in sorted(classes, key=lambda n: (-weight(n), n)):
        target = min(range(shard_count), key=lambda i: (loads[i], i))
        buckets[target].append(name)
        loads[target] += weight(name)
    return [
        {"shard": i, "classes": " ".join(sorted(b))} for i, b in enumerate(buckets) if b
    ]


def shard_count_for(classes, counts):
    total = sum(counts.get(c.split("/")[0], 1) for c in classes)
    return max(1, min(MAX_SHARDS, len(classes), math.ceil(total / TESTS_PER_SHARD)))


def plan():
    counts = test_counts()
    all_classes = sorted(counts)
    event = os.environ.get("EVENT_NAME", "")
    test_class = os.environ.get("TEST_CLASS", "").strip()

    if event == "workflow_dispatch" and test_class:
        requested = [c.strip() for c in test_class.split(",") if c.strip()]
        if not all(re.fullmatch(r"[A-Za-z0-9_]+(/[A-Za-z0-9_]+)?", c) for c in requested):
            sys.exit(f"Invalid test_class input: {test_class!r}")
        unknown = [c for c in requested if c.split("/")[0] not in counts]
        if unknown:
            sys.exit(f"Unknown UI test class: {', '.join(unknown)}. Known: {', '.join(all_classes)}")
        matrix = balance(requested, counts, shard_count_for(requested, counts))
        return dict(rust=False, rust_tests=False, macos=True, swift_tests=False, matrix=matrix)

    changed = [p.strip() for p in os.environ.get("CHANGED", "").splitlines() if p.strip()]
    if event != "pull_request" or not changed or any(p in CI_FILES for p in changed):
        # Pushes to main, manual runs and CI changes always run everything.
        return dict(
            rust=True,
            rust_tests=True,
            macos=True,
            swift_tests=True,
            matrix=balance(all_classes, counts, MAX_SHARDS),
        )

    relevant = [p for p in changed if not ignored(p)]
    rust_only = [p for p in relevant if p.startswith("rust-core/") and p not in RUST_FFI_FILES]
    needs_app = [p for p in relevant if p not in rust_only]

    rust = any(p.startswith("rust-core/") for p in relevant)
    try:
        labels = json.loads(os.environ.get("LABELS") or "[]")
    except ValueError:
        labels = []
    opted_in = RUN_TESTS_LABEL in labels
    if not needs_app:
        return dict(rust=rust, rust_tests=rust, macos=False, swift_tests=False, matrix=[])
    if not opted_in:
        # No macOS tests on a plain pull request. The Linux Rust job, tests included, is cheap.
        return dict(rust=rust, rust_tests=rust, macos=False, swift_tests=False, matrix=[])

    ui_only = all(UI_TEST_FILE.match(p) for p in relevant)
    if ui_only:
        # Only the touched test classes need to run; app and Swift unit tests are unchanged.
        touched = [os.path.basename(p).removesuffix(".swift") for p in needs_app]
        existing = [c for c in touched if c in counts]
        matrix = balance(existing, counts, shard_count_for(existing, counts)) if existing else []
        return dict(rust=rust, rust_tests=rust, macos=bool(matrix), swift_tests=False, matrix=matrix)

    return dict(
        rust=True,
        rust_tests=True,
        macos=True,
        swift_tests=True,
        matrix=balance(all_classes, counts, MAX_SHARDS),
    )


def main():
    result = plan()
    outputs = {
        "rust": str(result["rust"]).lower(),
        "rust_tests": str(result["rust_tests"]).lower(),
        "macos": str(result["macos"]).lower(),
        "swift_tests": str(result["swift_tests"]).lower(),
        "ui_matrix": json.dumps(result["matrix"], separators=(",", ":")),
    }
    for key, value in outputs.items():
        print(f"{key}={value}")
    path = os.environ.get("GITHUB_OUTPUT")
    if path:
        with open(path, "a") as f:
            for key, value in outputs.items():
                f.write(f"{key}={value}\n")


if __name__ == "__main__":
    main()
