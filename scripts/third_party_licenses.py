"""Writes THIRD-PARTY-LICENSES.md: every Rust package in the Windows build, its license, and
the license texts themselves as the packages carry them (their copyright lines included).

    python scripts/third_party_licenses.py

Run it again after changing dependencies. Packages only the tests use are left out. A text
that many packages share word for word is printed once, with the packages under it.
"""
import collections
import hashlib
import json
import pathlib
import re
import subprocess

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGET = "x86_64-pc-windows-msvc"
# (file names packages keep their license texts and notices under)
NAMES = re.compile(r"^(licen[sc]e|copying|copyright|notice|unlicense|authors|patents)", re.I)

HEAD = """# Third-party software in gachi

gachi itself is under the GNU General Public License, version 3 (see [LICENSE](LICENSE)).
It is built with the software below, each under its own license. All of these licenses
allow use in a GPLv3 work. The table lists every package; the license texts, with each
package's own copyright lines, follow it.

Not from crates.io:

- **Steinberg ASIO SDK** {asio_version} (the app's audio device access): used under the SDK's
  GPLv3 option. Not in this repository; fetched when building (`scripts/fetch_asio_sdk.py`,
  {asio_url}, SHA-256 {asio_sha}). ASIO is a registered trademark of Steinberg Media
  Technologies GmbH.
- **Steinberg VST 3 SDK** {vst3_tag} (the VST 3 plugin is built with it, and parts of it are
  in the plugin): MIT License, its text below. Not in this repository; fetched when building
  (`scripts/fetch_vst3_sdk.py`, {vst3_url} at commit {vst3_commit}). VST is a registered
  trademark of Steinberg Media Technologies GmbH.
- **libFLAC** (recordings as FLAC): Xiph.Org's FLAC library, built into the app from the
  source libflac-sys carries. Its license (BSD-style) is at the end.
- **Microsoft WebView2 runtime** (draws the window): part of Windows, not distributed by gachi.
- **Pretendard** and **Pretendard JP** (the fonts; Pretendard JP builds on Source Han Sans,
  Inter and M PLUS 1p), SIL Open Font License 1.1: `ui/fonts/LICENSE.txt` (installed with
  the app as `LICENSE-Pretendard.txt`). The website uses Pretendard under the same
  license: `worker/public/fonts/LICENSE.txt`.
- **NSIS** (Nullsoft Scriptable Install System: the installer is made with it, through
  Tauri's bundler): zlib/libpng license, its compression modules under their own
  licenses (https://nsis.sourceforge.io/License). Only the installer contains it, not the
  app it installs.

The app installs `LICENSE` and this file next to itself; the VST 3 plugin carries both
in `gachi.vst3/Contents/Resources` (`LICENSE.txt`, `THIRD-PARTY-LICENSES.md`).
"""


def packages():
    meta = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--filter-platform", TARGET],
        cwd=ROOT, capture_output=True, text=True, encoding="utf-8", check=True).stdout)
    ours = set(meta["workspace_members"])
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, todo = set(), list(ours)
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        for dep in nodes[i]["deps"]:
            # (what only tests and examples use is not in what ships)
            if any(k.get("kind") != "dev" for k in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    built = built_packages()
    return sorted((p for p in meta["packages"]
                   if p["id"] in seen and p["id"] not in ours
                   and (p["name"], p["version"]) in built),
                  key=lambda p: (p["name"].lower(), p["version"]))


def built_packages():
    """(name, version) of what is built into the app: `cargo tree` with its features. The
    metadata graph above also holds a package that only a weak feature names (`ring?/alloc`
    in rustls-webpki keeps ring there though nothing turns ring on)."""
    out = subprocess.run(
        ["cargo", "tree", "--workspace", "-e", "no-dev", "--target", TARGET,
         "--prefix", "none", "-f", "{p}"],
        cwd=ROOT, capture_output=True, text=True, encoding="utf-8", check=True).stdout
    built = set()
    for line in out.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[1].startswith("v"):
            built.add((parts[0], parts[1][1:]))
    return built


def texts(pkg):
    """The package's license files, as (file name, text)."""
    folder = pathlib.Path(pkg["manifest_path"]).parent
    out = []
    for f in sorted(folder.iterdir()):
        if f.is_file() and NAMES.match(f.name) and f.stat().st_size < 200_000:
            try:
                out.append((f.name, f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()))
            except OSError:
                pass
    return out


# The VST 3 SDK's licence (vendor/vst3sdk/LICENSE.txt at the version fetch_vst3_sdk.py pins)
VST3_SDK_LICENSE = """MIT License

Copyright (c) 2026, Steinberg Media Technologies GmbH

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""


# Packages that carry no license file of their own, the file of the repository they come
# from (where it says the copyright holder, as their license asks to be kept with them)
WEBVIEW2_RS_LICENSE = """MIT License

Copyright (c) 2021 Bill Avery

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""
FROM_REPOSITORY = {
    # https://github.com/wravery/webview2-rs (LICENSE)
    "webview2-com": WEBVIEW2_RS_LICENSE,
    "webview2-com-sys": WEBVIEW2_RS_LICENSE,
    "webview2-com-macros": WEBVIEW2_RS_LICENSE,
}
# ... or another package of the same repository, which does carry it
SAME_REPOSITORY = {"alloc-stdlib": "alloc-no-stdlib"}


def repository_texts(p, pkgs):
    """For a package without a license file: its repository's, as (file name, text)."""
    if p["name"] in FROM_REPOSITORY:
        return [("LICENSE of its repository", FROM_REPOSITORY[p["name"]])]
    sibling = SAME_REPOSITORY.get(p["name"])
    for q in pkgs:
        if q["name"] == sibling and q.get("repository") == p.get("repository"):
            return [(f"LICENSE of its repository, as {q['name']} carries it", text)
                    for _, text in texts(q)]
    return []


def sdk_pins():
    """The SDK versions the fetch scripts pin, with what they check them by."""
    asio = (ROOT / "scripts" / "fetch_asio_sdk.py").read_text(encoding="utf-8")
    vst3 = (ROOT / "scripts" / "fetch_vst3_sdk.py").read_text(encoding="utf-8")
    get = lambda src, name: re.search(rf'^{name} = "([^"]+)"', src, re.M).group(1)
    return {
        "asio_version": get(asio, "VERSION"), "asio_url": get(asio, "URL"),
        "asio_sha": get(asio, "SHA256"), "vst3_tag": get(vst3, "TAG"),
        "vst3_url": get(vst3, "URL").removesuffix(".git"), "vst3_commit": get(vst3, "COMMIT"),
    }


def bundled(pkgs):
    """C libraries a package builds into gachi from sources it carries, as (heading, license
    text): their licenses sit deeper in the package than `texts` looks."""
    out = []
    for p in pkgs:
        if p["name"] == "libflac-sys":
            flac = pathlib.Path(p["manifest_path"]).parent / "flac"
            version = re.search(r"project\(FLAC VERSION ([0-9.]+)\)",
                                (flac / "CMakeLists.txt").read_text(encoding="utf-8")).group(1)
            text = (flac / "COPYING.Xiph").read_text(encoding="utf-8").replace("\r\n", "\n").strip()
            out.append((f"libFLAC {version} (in libflac-sys {p['version']})", text))
    return out


def main():
    pkgs = packages()
    by_license = collections.Counter(p.get("license") or "see its files" for p in pkgs)
    # one entry per distinct text: the packages that carry it, in order
    shared = collections.OrderedDict()
    bare = []
    for p in pkgs:
        found = texts(p) or repository_texts(p, pkgs)
        if not found:
            bare.append(p)
        for name, text in found:
            key = hashlib.sha256(re.sub(r"\s+", " ", text).encode()).hexdigest()
            shared.setdefault(key, (text, []))[1].append(f"{p['name']} {p['version']} ({name})")

    out = [HEAD.format(**sdk_pins()), f"## Rust packages ({len(pkgs)}, for the Windows build)\n",
           "Generated by `scripts/third_party_licenses.py` from `cargo metadata`; run it again after changing dependencies.\n",
           "By license: " + ", ".join(f"{k}: {v}" for k, v in by_license.most_common()) + "\n",
           "| Package | Version | License | Source |", "|---|---|---|---|"]
    for p in pkgs:
        src = p.get("repository") or p.get("homepage") or f"https://crates.io/crates/{p['name']}"
        out.append(f"| {p['name']} | {p['version']} | {p.get('license') or 'see its files'} | {src} |")
    # the Mozilla Public License asks that whoever gets the program can get these packages'
    # source: unchanged, it is on crates.io at the version gachi uses
    mpl = [p for p in pkgs if "MPL" in (p.get("license") or "")]
    if mpl:
        out += ["", "The packages under the Mozilla Public License 2.0 are used unchanged. Their source "
                "code, at the versions gachi is built with:\n"]
        out += [f"- {p['name']} {p['version']}: https://crates.io/crates/{p['name']}/{p['version']}"
                for p in mpl]

    out += ["", "## License texts\n",
            "As the packages carry them. A text several packages share word for word is given once.\n"]
    if bare:
        out.append("These packages come without a license file of their own; their license is the one "
                   "the table names, by the authors their package states:\n")
        for p in bare:
            who = ", ".join(p.get("authors") or []) or "its authors"
            out.append(f"- {p['name']} {p['version']}: {p.get('license')}, {who}")
        # (licenses whose text, among those below, names no copyright holder to keep)
        if all(re.search(r"Apache-2\.0|MPL-2\.0", p.get("license") or "") for p in bare):
            out += ["", "Their license texts are among those below (Apache License 2.0, Mozilla "
                    "Public License 2.0). gachi uses the ones offered under MIT OR Apache-2.0 "
                    "under the Apache License 2.0."]
        out.append("")
    # the most shared first
    for text, users in sorted(shared.values(), key=lambda e: -len(e[1])):
        fence = "````"
        out += [f"### {users[0]}" + (f" and {len(users) - 1} more" if len(users) > 1 else ""), ""]
        if len(users) > 1:
            out += ["Carried by: " + ", ".join(users) + ".", ""]
        out += [fence + "text", text.replace(fence, "''''"), fence, ""]

    out += ["## Steinberg VST 3 SDK\n", "```text", VST3_SDK_LICENSE, "```", ""]
    for heading, text in bundled(pkgs):
        out += [f"## {heading}\n", "```text", text, "```", ""]

    path = ROOT / "THIRD-PARTY-LICENSES.md"
    path.write_text("\n".join(out), encoding="utf-8", newline="\n")
    print(f"{len(pkgs)} packages, {len(shared)} distinct texts, {len(bare)} without a file, {path.stat().st_size // 1024} KB")
    for p in bare:
        print("  no license file:", p["name"], p["version"], p.get("license"))


if __name__ == "__main__":
    main()
