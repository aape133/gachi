<div align="center">

<img src="branding/gachi-icon-1024.png" alt="gachi" width="88">

# gachi

**Miles apart, jam together**

An app for Windows for jamming with others over the internet.<br>
Your sound goes straight to the others in the room, never through a server.<br>
Free and open source (GPLv3).

**[Download](https://github.com/aape133/gachi/releases/latest)** &nbsp;·&nbsp; [Website](https://gachi.band/en/)

[한국어](README.md) &nbsp;|&nbsp; **English** &nbsp;|&nbsp; [日本語](README.ja.md)

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="worker/public/img/mixer-en-dark.webp">
  <img src="worker/public/img/mixer-en-light.webp" alt="The mixer view of a gachi room: for each person a latency figure, pan, mute, solo and record buttons, a level meter with its fader, and a coloured name plate, side by side in columns" width="820">
</picture>

<sub>A screen made for illustration. The names and the room code are made up.</sub>

</div>

## Features

- **Direct connections**: sound and chat go straight between the people in the room (peer to peer), never through a server. 16- or 24-bit sound is sent as it is, uncompressed.
- **A buffer that sets itself**: the jitter buffer follows how the connection behaves. For each person you see where the delay comes from.
- **Up to 16 people**: join with a 6-character code, an invite link or a QR code. When the host leaves, the next person takes over.
- **End-to-end encryption**: only the people in the room can open the sound and chat. The key exchange adds post-quantum cryptography (ML-KEM-768). Room passwords never go to the server.
- **With your DAW**: put the VST®3 plugin at the end of a track and jam with the sound after your effects. It adds no delay to the DAW.
- **Track-by-track recording**: one WAV or FLAC file per person, plus the mix as you heard it.
- **Metronome**: the whole room hears the same beat.
- **Updates in the app**: when a new version is out, one button downloads and installs it. Only files carrying gachi's signature are installed.
- **한국어 · English · 日本語**

How it all works in detail is in [FEATURES.md](FEATURES.md) (in Korean).

## Getting started

1. Download `gachi_<version>_x64-setup.exe` from the [latest release](https://github.com/aape133/gachi/releases/latest) and install it.
2. Pick a name and click **Create room**. Send the code or the invite link to your friends.
3. When they enter the code under **Join**, you hear each other right away.

**You need**

- Windows 10 / 11 (64-bit)
- An audio interface with an ASIO® driver (with VST link, your DAW handles the device)
- A wired internet connection is best. Big rooms need plenty of upload speed.

**Using it with a DAW**

1. Download `gachi_<version>_vst3.zip` from the [latest release](https://github.com/aape133/gachi/releases/latest) and unzip it.
2. Put the whole `gachi.vst3` folder inside into your DAW's VST3 folder (usually `C:\Program Files\Common Files\VST3`).
3. In the app, choose **VST link** under Settings → Audio → Connection, and put the gachi plugin at the very end of the track you want to send.

Use the app and the plugin from the same version.

## If a warning appears when installing

The installer is not code-signed.

- If a "Windows protected your PC" window appears, click **More info → Run anyway**.
- Some antivirus programs may flag it by mistake, because it is an unsigned program they have not seen before (a false positive). All of the source is public in this repository. Download the installer only from this repository's releases.
- A release's `gachi_<version>_SHA256SUMS.txt` lists the SHA-256 of the installer and the plugin ZIP, and of the `gachi.exe` and plugin DLL inside them. Check a downloaded file in PowerShell with `Get-FileHash <file>`.
- The `.sig` next to the installer is the signature the in-app update checks a new installer with. It is not Windows code signing.

## Privacy

- Sound and chat never go through a server.
- The connection server does not store who connected. While you connect, the connection server and Cloudflare, which hosts it, can see your internet address (IP).
- The app never shows anyone's IP. But since sound goes directly between people, a network analysis tool can reveal the IPs of the people in your room.
- Log files keep only the first two parts of a public IP (`203.0.x.x`), and never names, room passwords or chat.
- When the program starts, it asks GitHub once whether a new version is out. You can turn this off in Settings → General.
- The installer is downloaded from GitHub only when you click **Update now**.

## Building from source

The source of the app, the VST3 plugin and the connection server is all in this repository. Each release's tag (`v0.12.6` and so on) is the source that release was built from.

**What you need** (Windows 10 / 11, 64-bit)

- [Rust](https://rustup.rs) (stable, MSVC toolchain)
- Visual Studio or its Build Tools with **Desktop development with C++** (including CMake) and **C++ Clang tools**. The paths to libclang and CMake are in [.cargo/config.toml](.cargo/config.toml); if yours are elsewhere, set `LIBCLANG_PATH` and `CMAKE`. CMake builds libFLAC, used for FLAC recordings.
- [Node.js](https://nodejs.org) (for the installer and the connection server)
- [Python](https://www.python.org) 3.10 or later (to fetch the SDKs and build the plugin)
- Steinberg's ASIO SDK and VST 3 SDK are not in the repository. Scripts fetch the pinned versions (`scripts/fetch_asio_sdk.py`, `scripts/fetch_vst3_sdk.py`); building the installer fetches both by itself.

```bash
python scripts/fetch_asio_sdk.py  # once: the ASIO SDK
cargo run -p gachi --release      # run the app
cargo test --workspace            # tests

cd app
npm install                       # once
npm run build:installer           # the installer and the VST3 plugin
```

- The installer ends up in `target/release/bundle/nsis/`, the plugin in `target/release/vst3/`.
- To build without ASIO, add `--no-default-features`. That build works with VST link only.
- How to run your own connection server (a Cloudflare Worker) is in [worker/README.md](worker/README.md). To point the app at another server, set the `GACHI_SERVER` environment variable.

## Translations

The app's text is in [`ui/locales/`](ui/locales), one file per language, with English (`en-US.json`) as the reference. For a new language, copy that file and translate the values only, put the language's name in `"language.name"`, and add its code to `ui/locales/languages.json`. `cargo test -p gachi-lang` finds anything missing.

## License

gachi is released under the **GNU General Public License, version 3** (GPLv3). The full text is in [LICENSE](LICENSE); there is no warranty.

- The app is built with Steinberg's ASIO SDK under that SDK's GPLv3 option. The VST3 plugin is built with Steinberg's VST 3 SDK (MIT License). Neither SDK is in this repository.
- The open source libraries used with it, libFLAC, the Pretendard font (SIL OFL 1.1) and NSIS, which makes the installer, are listed with their licenses in [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).

<br>

<div align="center">

<img src="ui/steinberg/asio-compatible-bw.svg" alt="ASIO Compatible" width="100">
&nbsp;&nbsp;
<img src="ui/steinberg/vst-compatible.svg" alt="VST Compatible" width="100">

<sub>ASIO® is a registered trademark of Steinberg Media Technologies GmbH.<br>VST® is a registered trademark of Steinberg Media Technologies GmbH.</sub>

</div>
