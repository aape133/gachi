"""Fetches Steinberg's ASIO SDK (used under its GPLv3 option) at the version the app is built
with, into vendor/asiosdk (not in the repository). The build takes it from there
(CPAL_ASIO_DIR in .cargo/config.toml); without it, the ASIO bindings would fetch whatever
Steinberg's download link gives that day.

    python scripts/fetch_asio_sdk.py

Checks the download against the SHA-256 below, and on every run that the files are still
the SDK's. Run again: does nothing when the folder is already right.

The ASIO bindings (asio-sys 0.4) predate SDK 2.3.5, whose sources include each other by
paths from the SDK's top folder ("host/pc/asiolist.h"), a folder the bindings do not search.
The SDK's files are left as they are; four headers that pass those includes on are added
under host/pc (FORWARDS below).

The bindings never build the SDK again once they have built it, whatever SDK the folder
holds now: so when this unpacks an SDK, it also clears what cargo built of them before.
"""

import hashlib
import shutil
import subprocess
import sys
import urllib.request
import zipfile
from pathlib import Path

VERSION = "2.3.5"
URL = "https://download.steinberg.net/sdk_downloads/ASIO-SDK_2.3.5_2026-12-10.zip"
SHA256 = "ef5c3d2d6ce0ee83adfd90dad9fc1c77a7e0e82e46218312ff610919503d8da6"
TOP = "ASIOSDK/"  # the folder the zip holds everything in

ROOT = Path(__file__).resolve().parent.parent
SDK = ROOT / "vendor" / "asiosdk"
ZIP = ROOT / "vendor" / "asio-sdk-zip" / URL.rsplit("/", 1)[1]

# include as the SDK writes it -> the file, from the SDK's top folder. Placed under host/pc
# (one of the folders the bindings search), each one includes the real file.
FORWARDS = {
    "common/combase.h": "common/combase.h",
    "common/iasiodrv.h": "common/iasiodrv.h",
    "host/asiodrivers.h": "host/asiodrivers.h",
    "host/pc/asiolist.h": "host/pc/asiolist.h",
}
FORWARD_DIR = "host/pc"


def forward_text(include: str, target: str) -> str:
    depth = len(Path(FORWARD_DIR, include).parent.parts)
    up = "/".join([".."] * depth)
    return (
        "// Added by scripts/fetch_asio_sdk.py, not part of the ASIO SDK: passes the SDK's\n"
        f'// #include "{include}" on to the SDK\'s file (the ASIO bindings do not search the\n'
        "// SDK's top folder).\n"
        f'#include "{up}/{target}"\n'
    )


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def fetch_zip() -> bytes:
    if ZIP.exists():
        data = ZIP.read_bytes()
    else:
        print(f"fetching the ASIO SDK {VERSION} from {URL}")
        with urllib.request.urlopen(URL, timeout=120) as r:
            data = r.read()
    if sha256(data) != SHA256:
        sys.exit(f"the ASIO SDK download is not the pinned one (SHA-256 {sha256(data)})")
    if not ZIP.exists():
        ZIP.parent.mkdir(parents=True, exist_ok=True)
        ZIP.write_bytes(data)
    return data


def files_of(z: zipfile.ZipFile) -> dict[str, zipfile.ZipInfo]:
    """The zip's files by their path under the SDK's top folder."""
    out = {}
    for info in z.infolist():
        name = info.filename
        if not name.startswith(TOP) or ".." in Path(name).parts or Path(name).is_absolute():
            sys.exit(f"unexpected entry in the ASIO SDK zip: {name}")
        rel = name[len(TOP):]
        if rel and not info.is_dir():
            out[rel] = info
    return out


def wrong_files(z: zipfile.ZipFile, files: dict[str, zipfile.ZipInfo]) -> list[str]:
    wrong = []
    for rel, info in files.items():
        path = SDK / rel
        if not path.is_file() or path.read_bytes() != z.read(info):
            wrong.append(rel)
    for include, target in FORWARDS.items():
        path = SDK / FORWARD_DIR / include
        if not path.is_file() or path.read_text(encoding="utf-8") != forward_text(include, target):
            wrong.append(f"{FORWARD_DIR}/{include} (added)")
    return wrong


def unpack(z: zipfile.ZipFile, files: dict[str, zipfile.ZipInfo]):
    # into a new folder first: a half-unpacked SDK is never left where the build looks
    fresh = SDK.with_name(SDK.name + ".new")
    if fresh.exists():
        shutil.rmtree(fresh)
    for rel, info in files.items():
        path = fresh / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(z.read(info))
    for include, target in FORWARDS.items():
        if not (fresh / target).is_file():
            sys.exit(f"the ASIO SDK has no {target}")
        path = fresh / FORWARD_DIR / include
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(forward_text(include, target), encoding="utf-8", newline="\n")
    if SDK.exists():
        shutil.rmtree(SDK)
    fresh.rename(SDK)


def clear_old_bindings():
    """What the ASIO bindings built against another SDK (both profiles): built again next."""
    for profile in ([], ["--release"]):
        try:
            subprocess.run(["cargo", "clean", "-p", "asio-sys", *profile], cwd=ROOT,
                           check=False, capture_output=True)
        except OSError:
            print("cargo not found: run `cargo clean -p asio-sys` (and with --release) yourself")
            return


def main():
    import io

    with zipfile.ZipFile(io.BytesIO(fetch_zip())) as z:
        files = files_of(z)
        if not SDK.exists() or wrong_files(z, files):
            print(f"unpacking the ASIO SDK {VERSION} into {SDK}")
            unpack(z, files)
            clear_old_bindings()
        wrong = wrong_files(z, files)
        if wrong:
            sys.exit("the ASIO SDK folder is not the pinned version:\n  " + "\n  ".join(wrong))
    print(f"ASIO SDK {VERSION} ({SHA256[:12]}): ok")


if __name__ == "__main__":
    main()
