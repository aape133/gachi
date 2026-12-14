"""Fetches Steinberg's VST 3 SDK (MIT licence since 3.8), at the version the plugin is built
with, into vendor/vst3sdk (not in the repository). Only the parts the plugin needs: the
interfaces, the base library, the helper classes for plug-ins and the build scripts; no
VSTGUI, no examples' extra libraries, no documentation.

    python scripts/fetch_vst3_sdk.py [folder]

Checks that what it got is that version: the SDK's commit, and each part's commit as that
commit names it. Run again: does nothing when the folder is already right. Works the same on
Windows and macOS (needs git).
"""

import subprocess
import sys
from pathlib import Path

URL = "https://github.com/steinbergmedia/vst3sdk.git"
TAG = "v3.8.1_build_84"
COMMIT = "3cdf9ca5d1f5b1b21e0a86832aa4abe55607bd96"
PARTS = ["base", "cmake", "pluginterfaces", "public.sdk"]

ROOT = Path(__file__).resolve().parent.parent


def git(*args, cwd=None):
    return subprocess.run(
        ["git", *args], cwd=cwd, check=True, capture_output=True, text=True
    ).stdout.strip()


def check(sdk: Path) -> list[str]:
    """What is not as it should be (empty: all of it is)."""
    wrong = []
    head = git("rev-parse", "HEAD", cwd=sdk)
    if head != COMMIT:
        wrong.append(f"SDK at {head}, not {COMMIT}")
        return wrong
    for part in PARTS:
        # the commit the SDK's own commit names for this part
        want = git("ls-tree", "HEAD", part, cwd=sdk).split()[2]
        try:
            got = git("rev-parse", "HEAD", cwd=sdk / part)
        except subprocess.CalledProcessError:
            got = "(missing)"
        if got != want:
            wrong.append(f"{part} at {got}, not {want}")
        elif git("status", "--porcelain", cwd=sdk / part):
            wrong.append(f"{part} has local changes")
    if git("status", "--porcelain", "--ignore-submodules=all", cwd=sdk):
        wrong.append("the SDK has local changes")
    return wrong


def main():
    sdk = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "vendor" / "vst3sdk"
    if not (sdk / ".git").exists():
        sdk.parent.mkdir(parents=True, exist_ok=True)
        print(f"fetching the VST 3 SDK {TAG} into {sdk}")
        git("clone", "--depth", "1", "--branch", TAG, "--no-recurse-submodules", URL, str(sdk))
        git("-c", "advice.detachedHead=false", "checkout", COMMIT, cwd=sdk)
    if any(not (sdk / p / ".git").exists() for p in PARTS):
        git("submodule", "update", "--init", "--depth", "1", "--", *PARTS, cwd=sdk)
    wrong = check(sdk)
    if wrong:
        sys.exit("the VST 3 SDK is not the pinned version:\n  " + "\n  ".join(wrong))
    print(f"VST 3 SDK {TAG} ({COMMIT[:12]}): ok")


if __name__ == "__main__":
    main()
