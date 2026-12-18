"""Builds the gachi VST 3 plugin and zips it for the releases page (the plugin is a download
of its own; the app's installer does not carry it):

    target/release/vst3/gachi.vst3                  the bundle (try it without installing:
                                                    add target/release/vst3 as a plug-in
                                                    folder in the DAW)
    target/release/vst3/gachi_<version>_vst3.zip    the gachi.vst3 folder, to unpack into
                                                    the DAW's VST3 folder

    python plugin/build.py

1. fetches Steinberg's VST 3 SDK at the pinned version (scripts/fetch_vst3_sdk.py),
2. builds the plugin's core with cargo (crates/plugin-core, a static library; on Windows
   with the C runtime inside it, as the rest of the plugin has it),
3. builds the plugin with CMake (plugin/vst3): the SDK makes the bundle and runs its
   validator on it,
4. puts the licences in the bundle and zips it.

Without the paths of the PC it is built on in it (see scripts/clean_paths.py).

Windows today (CMake from PATH, or the one Visual Studio brings). The same steps are meant
for macOS (see plugin/vst3/CMakeLists.txt): not built there yet.
"""

import json
import os
import platform
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
from clean_paths import build_env  # noqa: E402

BUILD = ROOT / "target" / "vst3-build"
OUT = ROOT / "target" / "release" / "vst3"


def run(*cmd, cwd=ROOT, env=None):
    print("+", " ".join(str(c) for c in cmd), flush=True)
    subprocess.run([str(c) for c in cmd], cwd=cwd, env=env, check=True)


def find_cmake() -> str:
    found = shutil.which("cmake")
    if found:
        return found
    if platform.system() == "Windows":
        # the CMake that comes with Visual Studio (C++ workload)
        vswhere = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / (
            "Microsoft Visual Studio/Installer/vswhere.exe"
        )
        if vswhere.exists():
            vs = subprocess.run(
                [str(vswhere), "-latest", "-property", "installationPath"],
                capture_output=True, text=True, check=True,
            ).stdout.strip()
            cmake = Path(vs) / "Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin/cmake.exe"
            if cmake.exists():
                return str(cmake)
    sys.exit("CMake not found: install it (or Visual Studio's C++ workload, which has it)")


def main():
    version = json.loads((ROOT / "app" / "tauri.conf.json").read_text(encoding="utf-8"))["version"]
    system = platform.system()

    # 1. the SDK
    run(sys.executable, ROOT / "scripts" / "fetch_vst3_sdk.py")

    # 2. the core. On Windows with the C runtime linked in (crt-static), like the SDK's side
    #    (plugin/vst3/CMakeLists.txt). Built for the target by name: the flag then reaches the
    #    core and what it is built from, not the build scripts, and the core gets a folder of
    #    its own, apart from the app's build (which keeps the shared runtime).
    env = build_env()
    if system == "Windows":
        triple = "x86_64-pc-windows-msvc"
        core_env = build_env(env, extra=["-Ctarget-feature=+crt-static"])
        run("cargo", "build", "-p", "gachi-plugin-core", "--release", "--target", triple, env=core_env)
        core = ROOT / "target" / triple / "release" / "gachi_plugin_core.lib"
    else:
        run("cargo", "build", "-p", "gachi-plugin-core", "--release", env=env)
        core = ROOT / "target" / "release" / "libgachi_plugin_core.a"

    # 3. the plugin
    cmake = find_cmake()
    run(cmake, "-S", ROOT / "plugin" / "vst3", "-B", BUILD,
        f"-DGACHI_VERSION={version}", f"-DGACHI_CORE_LIB={core.as_posix()}", env=env)
    run(cmake, "--build", BUILD, "--config", "Release", "--target", "gachi", env=env)
    built = BUILD / "VST3" / "Release" / "gachi.vst3"
    if not built.is_dir():
        sys.exit(f"no bundle at {built}")

    # 4. the bundle, with the licence and those of what it is built with (inside it, so that
    #    nothing else lands in the VST3 folder), and the zip
    bundle = OUT / "gachi.vst3"
    if bundle.exists():
        shutil.rmtree(bundle)
    shutil.copytree(built, bundle)
    resources = bundle / "Contents" / "Resources"
    resources.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(ROOT / "LICENSE", resources / "LICENSE.txt")
    shutil.copyfile(ROOT / "THIRD-PARTY-LICENSES.md", resources / "THIRD-PARTY-LICENSES.md")
    print(f"bundle: {bundle}")

    for old in OUT.glob("gachi_*_vst3.zip"):
        old.unlink()
    zip_path = OUT / f"gachi_{version}_vst3.zip"
    with zipfile.ZipFile(zip_path, "w", zipfile.ZIP_DEFLATED) as z:
        for f in sorted(bundle.rglob("*")):
            z.write(f, f.relative_to(OUT).as_posix())
    print(f"zip: {zip_path}")


if __name__ == "__main__":
    main()
