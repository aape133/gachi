"""Signs a release installer for the app's update: python scripts/sign_update.py <setup.exe>

writes <setup.exe>.sig next to it, to be uploaded to the release with the installer. The app
installs an update only when this signature is the release key's, over this installer as
this version (app/src/update.rs: `signed_text`, `verify`, `UPDATE_KEY`).

The key: GACHI_UPDATE_KEY (a PEM file), or ~/.gachi-keys/update-ed25519.pem. It is kept off
the repository. Without it no update can be signed: keep a copy somewhere safe. A new key
means a new UPDATE_KEY in the app, and the versions out until then cannot take updates
signed with it (their users get the next version from the download page once).

Signs with OpenSSL 3 (Git for Windows has one), so that this needs nothing installed.
"""
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAME = re.compile(r"^gachi_(\d+(?:\.\d+){0,3})_x64-setup\.exe$")


def openssl() -> str:
    for c in (shutil.which("openssl"), r"C:\Program Files\Git\usr\bin\openssl.exe",
              r"C:\Program Files\Git\mingw64\bin\openssl.exe"):
        if c and Path(c).is_file():
            return c
    sys.exit("OpenSSL not found (it comes with Git for Windows)")


def signed_text(version: str, file: str, installer: bytes) -> str:
    sha = hashlib.sha256(installer).hexdigest()
    return f"gachi update\nversion {version}\nfile {file}\nsha256 {sha}\n"


def built_in_key() -> str:
    src = (ROOT / "app" / "src" / "update.rs").read_text(encoding="utf-8")
    m = re.search(r'const UPDATE_KEY: &str = "([0-9a-f]{64})";', src)
    if not m:
        sys.exit("UPDATE_KEY not found in app/src/update.rs")
    return m.group(1)


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    exe = Path(sys.argv[1])
    m = NAME.match(exe.name)
    if not m:
        sys.exit(f"{exe.name}: not an installer's name (gachi_<version>_x64-setup.exe)")
    key = Path(os.environ.get("GACHI_UPDATE_KEY") or Path.home() / ".gachi-keys" / "update-ed25519.pem")
    if not key.is_file():
        sys.exit(f"no signing key at {key}")
    ssl = openssl()

    # the key must be the one the app checks with
    der = subprocess.run([ssl, "pkey", "-in", str(key), "-pubout", "-outform", "DER"],
                         check=True, capture_output=True).stdout
    if der[-32:].hex() != built_in_key():
        sys.exit("this key is not the one in app/src/update.rs (UPDATE_KEY)")

    text = signed_text(m.group(1), exe.name, exe.read_bytes())
    with tempfile.TemporaryDirectory() as tmp:
        msg, sig = Path(tmp) / "msg", Path(tmp) / "sig"
        msg.write_bytes(text.encode())
        subprocess.run([ssl, "pkeyutl", "-sign", "-rawin", "-inkey", str(key),
                        "-in", str(msg), "-out", str(sig)], check=True)
        subprocess.run([ssl, "pkeyutl", "-verify", "-rawin", "-inkey", str(key),
                        "-in", str(msg), "-sigfile", str(sig)], check=True, capture_output=True)
        raw = sig.read_bytes()
    if len(raw) != 64:
        sys.exit(f"unexpected signature length {len(raw)}")
    out = exe.with_name(exe.name + ".sig")
    out.write_text(raw.hex() + "\n", encoding="ascii", newline="\n")
    print(f"signed {exe.name} (version {m.group(1)}): {out}")


if __name__ == "__main__":
    main()
