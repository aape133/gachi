"""Builds a release's files: the app's installer and the plugin's zip, without the paths
of the PC they are built on in them (see clean_paths.py).

    cd app && npm run build:installer      (runs this)

1. fetches Steinberg's ASIO SDK (scripts/fetch_asio_sdk.py),
2. builds the plugin and its zip (plugin/build.py),
3. builds the app and its installer (tauri build --bundles nsis):
   target/release/bundle/nsis/gachi_<version>_x64-setup.exe

Signing the installer for the updater and the release's SHA256SUMS come after: see
scripts/sign_update.py and scripts/release_hashes.py.
"""

import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
from clean_paths import build_env  # noqa: E402


def run(cmd, cwd, env):
    print("+", " ".join(str(c) for c in cmd), flush=True)
    subprocess.run([str(c) for c in cmd], cwd=cwd, env=env, check=True)


def main():
    env = build_env()
    run([sys.executable, ROOT / "scripts" / "fetch_asio_sdk.py"], ROOT, env)
    run([sys.executable, ROOT / "plugin" / "build.py"], ROOT, env)
    npx = shutil.which("npx")
    if not npx:
        sys.exit("npx not found: install Node.js")
    run([npx, "tauri", "build", "--bundles", "nsis"], ROOT / "app", env)


if __name__ == "__main__":
    main()
