"""The SHA-256 of a release's files, for the releases page, and the check of downloaded ones.

    python scripts/release_hashes.py 0.12.5            writes target/release/gachi_0.12.5_SHA256SUMS.txt
    python scripts/release_hashes.py 0.12.5 --check D  checks the files downloaded into D against it

The list has the files on the releases page (the installer, the plugin's ZIP) and what is
inside them that runs: the app (gachi.exe, as the installer puts it in place) and the
plugin's DLL (in the ZIP). Its first lines are as `sha256sum -c` reads them; the files
inside follow as comments.

Not a publisher's signature: the installer and the plugin carry no Windows code signing
(Authenticode). The `.exe.sig` next to the installer is another thing again: the Ed25519
signature the app checks before installing an update (scripts/sign_update.py).
"""

import hashlib
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RELEASE = ROOT / "target" / "release"
DLL = "gachi.vst3/Contents/x86_64-win/gachi.vst3"


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def names(version: str) -> tuple[str, str, str]:
    return (
        f"gachi_{version}_x64-setup.exe",
        f"gachi_{version}_vst3.zip",
        f"gachi_{version}_SHA256SUMS.txt",
    )


def in_zip(zip_path: Path) -> str:
    with zipfile.ZipFile(zip_path) as z:
        return sha256(z.read(DLL))


def app_in_installer(setup: Path) -> str:
    """The app as the installer carries it, read out with 7-Zip. Not target/release's: the
    bundler writes the kind of installer into the app it packs ("nsis", for the updater)
    and then puts the built one back as it was."""
    try:
        packed = subprocess.run(
            ["7z", "e", "-so", str(setup), "gachi.exe"], capture_output=True, check=True
        ).stdout
    except (OSError, subprocess.CalledProcessError) as e:
        sys.exit(f"gachi.exe could not be read out of the installer with 7-Zip ({e})")
    if not packed.startswith(b"MZ"):
        sys.exit("what 7-Zip read out of the installer is not a program")
    return sha256(packed)


def write(version: str) -> Path:
    setup_name, zip_name, sums_name = names(version)
    setup = RELEASE / "bundle" / "nsis" / setup_name
    zip_path = RELEASE / "vst3" / zip_name
    for f in (setup, zip_path):
        if not f.exists():
            sys.exit(f"missing: {f}")
    lines = [
        f"{sha256(setup.read_bytes())}  {setup_name}",
        f"{sha256(zip_path.read_bytes())}  {zip_name}",
        "# inside them",
        f"# {app_in_installer(setup)}  gachi.exe (installed by {setup_name})",
        f"# {in_zip(zip_path)}  {DLL} (in {zip_name})",
    ]
    out = RELEASE / sums_name
    out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(out)
    print("\n".join(lines))
    return out


def check(version: str, folder: Path) -> None:
    setup_name, zip_name, sums_name = names(version)
    want = {}
    for line in (folder / sums_name).read_text(encoding="utf-8").splitlines():
        line = line.removeprefix("# ")
        digest, _, name = line.partition("  ")
        if len(digest) == 64:
            want[name.split(" (")[0]] = digest
    got = {
        setup_name: sha256((folder / setup_name).read_bytes()),
        zip_name: sha256((folder / zip_name).read_bytes()),
        "gachi.exe": app_in_installer(folder / setup_name),
        DLL: in_zip(folder / zip_name),
    }
    bad = [n for n, d in got.items() if want.get(n) != d]
    for n, d in got.items():
        print(("ok  " if want.get(n) == d else "BAD ") + n)
    if bad:
        sys.exit(f"not as listed: {', '.join(bad)}")


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    version = sys.argv[1]
    if "--check" in sys.argv:
        check(version, Path(sys.argv[sys.argv.index("--check") + 1]))
    else:
        write(version)


if __name__ == "__main__":
    main()
