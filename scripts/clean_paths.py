"""What keeps the paths of the PC a release is built on out of what it builds.

A program carries the places of its source files: Rust for the messages of a panic, C for
`__FILE__` (aws-lc's errors). Built as they are, they name the builder's user folder
(`C:\\Users\\<name>\\.cargo\\registry\\...`, `...\\Documents\\...`). With the environment
from `build_env`:

- rustc writes `cargo/registry/...`, `gachi/crates/...` and `~/...` in their place
  (`--remap-path-prefix`; when several match, the last one given wins, so the longest
  comes last),
- MSVC's C and C++ compiler leaves the user folder off `__FILE__` (`/d1trimfile:`).

The plugin's link names its debug file without the folder (`/PDBALTPATH:`, in
plugin/vst3/CMakeLists.txt). Nothing here names a folder: they come from the environment
of whoever builds.

    python scripts/clean_paths.py     shows what would be used
"""

import os
import platform
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SEP = "\x1f"  # between the flags in CARGO_ENCODED_RUSTFLAGS
OURS = "--remap-path-prefix="


def _flags(env: dict) -> list[str]:
    """The rustc flags the environment already has (encoded first: cargo prefers it)."""
    encoded = env.get("CARGO_ENCODED_RUSTFLAGS")
    if encoded:
        return [f for f in encoded.split(SEP) if f]
    return env.get("RUSTFLAGS", "").split()


def build_env(base=None, extra=()) -> dict:
    """`base` (the process's environment by default) with the flags above, and `extra` rustc
    flags. Again on its own result: the same (its own flags are not doubled)."""
    env = dict(os.environ if base is None else base)
    home = Path.home()
    cargo_home = Path(env.get("CARGO_HOME") or home / ".cargo")
    maps = [(home, "~"), (cargo_home, "cargo"), (ROOT, "gachi")]
    flags = [f for f in _flags(env) if not f.startswith(OURS)]
    flags += [f for f in extra if f not in flags]
    flags += [f"{OURS}{p}={to}" for p, to in maps]
    # (encoded: a folder with a space in its name stays one flag)
    env["CARGO_ENCODED_RUSTFLAGS"] = SEP.join(flags)
    env.pop("RUSTFLAGS", None)
    if platform.system() == "Windows":
        trim = f"/d1trimfile:{home}\\"
        if " " in trim:
            # (the cc crate splits CFLAGS at spaces: the folder would come apart)
            print("clean_paths: the user folder has a space in it: C paths stay as they are", file=sys.stderr)
        else:
            for name in ("CFLAGS", "CXXFLAGS"):
                have = [f for f in env.get(name, "").split() if not f.startswith("/d1trimfile:")]
                env[name] = " ".join(have + [trim])
    return env


if __name__ == "__main__":
    env = build_env()
    print("CARGO_ENCODED_RUSTFLAGS:", env["CARGO_ENCODED_RUSTFLAGS"].replace(SEP, " "))
    for name in ("CFLAGS", "CXXFLAGS"):
        if name in env:
            print(f"{name}:", env[name])
