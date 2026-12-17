<div align="center">

<img src="branding/gachi-icon-1024.png" alt="gachi" width="88">

# gachi

**멀리 있어도, 같이 합주해요**

인터넷으로 함께 연주하는 Windows용 합주 앱이에요.<br>
소리는 서버를 거치지 않고 방에 있는 사람들끼리 직접 오가요.<br>
무료 오픈소스(GPLv3)예요.

**[내려받기](https://github.com/aape133/gachi/releases/latest)** &nbsp;·&nbsp; [홈페이지](https://gachi.band)

**한국어** &nbsp;|&nbsp; [English](README_en.md) &nbsp;|&nbsp; [日本語](README_ja.md)

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="worker/public/img/mixer-ko-dark.webp">
  <img src="worker/public/img/mixer-ko-light.webp" alt="gachi 합주방의 믹서 보기: 사람마다 지연 시간, 팬, 음소거·솔로·녹음 버튼, 레벨 미터와 볼륨, 색이 입혀진 이름표가 세로줄로 나란히 보여요" width="820">
</picture>

<sub>소개용으로 만든 화면이에요. 이름과 입장 코드는 지어낸 것이에요.</sub>

</div>

## 특징

- **직접 연결**: 소리와 채팅이 서버를 거치지 않고 사람들끼리 직접(P2P) 오가요. 압축하지 않은 16·24비트 소리를 그대로 보내요.
- **알아서 맞추는 버퍼**: 연결 상태를 보고 지터 버퍼를 스스로 맞춰요. 사람마다 지연이 어디서 생기는지 나눠서 보여 줘요.
- **최대 16명**: 6자리 코드, 초대 링크, QR 코드로 들어와요. 방장이 나가면 다음 사람이 이어받아요.
- **종단 간 암호화**: 소리와 채팅은 방 사람들만 열어 볼 수 있어요. 키 교환에 양자내성암호(ML-KEM-768)를 함께 써요. 방 비밀번호는 서버에 보내지 않아요.
- **DAW와 함께**: VST®3 플러그인을 트랙 끝에 넣으면 이펙트를 거친 소리로 합주해요. DAW에 지연을 더하지 않아요.
- **트랙별 녹음**: 사람마다 따로 WAV·FLAC 파일로 남기고, 내가 들은 믹스도 함께 저장해요.
- **메트로놈**: 방 전체가 같은 박자로 들어요.
- **앱 안에서 업데이트**: 새 버전이 나오면 버튼 하나로 받아 설치해요. gachi의 서명이 맞는 파일만 설치해요.
- **한국어 · English · 日本語**

자세한 동작은 [FEATURES.md](FEATURES.md)에 있어요.

## 시작하기

1. [최신 릴리스](https://github.com/aape133/gachi/releases/latest)에서 `gachi_<버전>_x64-setup.exe`를 받아 설치해요.
2. 이름을 정하고 **방 만들기**를 눌러요. 코드나 초대 링크를 친구에게 보내요.
3. 친구가 **참여하기**에 코드를 넣으면 바로 서로의 소리가 들려요.

**필요한 것**

- Windows 10 / 11 (64비트)
- ASIO® 드라이버가 있는 오디오 인터페이스 (VST 연결에서는 DAW가 장치를 다뤄요)
- 유선 인터넷을 권해요. 사람이 많은 방은 업로드 속도가 넉넉해야 해요.

**DAW와 같이 쓰기**

1. [최신 릴리스](https://github.com/aape133/gachi/releases/latest)에서 `gachi_<버전>_vst3.zip`을 받아 압축을 풀어요.
2. 안에 있는 `gachi.vst3` 폴더를 통째로 DAW의 VST3 폴더(보통 `C:\Program Files\Common Files\VST3`)에 넣어요.
3. 앱의 설정 → 오디오 → 연결 방식에서 **VST 연결**을 고르고, 보낼 트랙의 맨 끝에 gachi 플러그인을 넣어요.

앱과 플러그인은 같은 버전으로 맞춰 쓰는 게 좋아요.

## 설치할 때 경고가 뜨면

설치 파일에 코드 서명이 없어요.

- "Windows의 PC 보호" 창이 뜨면 **추가 정보 → 실행**을 눌러요.
- 일부 백신이 처음 보는 서명 없는 프로그램이라서 잘못 판정할 수 있어요(오탐). 소스는 모두 GitHub에 공개돼 있어요. 설치 파일은 GitHub 릴리스에서만 받으세요.
- 릴리스의 `gachi_<버전>_SHA256SUMS.txt`에 설치 파일과 플러그인 ZIP, 그 안의 `gachi.exe`와 플러그인 DLL의 SHA-256이 있어요. 받은 파일은 PowerShell에서 `Get-FileHash 파일이름`으로 맞는지 볼 수 있어요.
- 설치 파일 옆의 `.sig`는 앱 안 업데이트가 새 설치 파일을 확인할 때 쓰는 서명이에요. Windows의 코드 서명과는 달라요.

## 개인정보

- 소리와 채팅은 서버를 거치지 않아요.
- 연결 서버는 누가 접속했는지 저장하지 않아요. 접속하는 순간에는 연결 서버와 이를 호스팅하는 Cloudflare가 인터넷 주소(IP)를 볼 수 있어요.
- 앱 화면에는 다른 사람의 IP가 나오지 않아요. 다만 소리를 직접 주고받으므로, 네트워크 분석 도구를 쓰면 같은 방 사람의 IP를 확인할 수 있어요.
- 로그 파일에는 공인 IP의 앞 두 부분만 남기고(`203.0.x.x`), 이름, 방 비밀번호, 채팅 내용은 남기지 않아요.
- 프로그램을 켤 때 새 버전이 나왔는지 GitHub에 한 번 물어봐요. 설정 → 일반에서 끌 수 있어요.
- **지금 업데이트**를 누를 때만 GitHub에서 설치 파일을 받아요.

## 소스에서 빌드하기

앱, VST3 플러그인, 연결 서버의 소스가 모두 이 저장소에 있어요. 릴리스마다 같은 이름의 태그(`v0.13.0` 등)가 그 릴리스를 만든 소스예요.

**준비물** (Windows 10 / 11, 64비트)

- [Rust](https://rustup.rs) (stable, MSVC 도구 모음)
- Visual Studio 또는 Build Tools의 **C++ 데스크톱 개발**(CMake 포함)과 **C++ Clang 도구**. libclang과 CMake 경로는 [.cargo/config.toml](.cargo/config.toml)에 있어요. 다른 곳에 있으면 `LIBCLANG_PATH`, `CMAKE`로 알려 주세요. CMake는 FLAC 녹음에 쓰는 libFLAC을 빌드할 때 필요해요.
- [Node.js](https://nodejs.org) (설치 파일과 연결 서버에 필요해요)
- [Python](https://www.python.org) 3.10 이상 (SDK 받기와 플러그인 빌드에 필요해요)
- Steinberg의 ASIO SDK와 VST 3 SDK는 저장소에 없어요. 정해진 버전을 받는 스크립트가 있어요(`scripts/fetch_asio_sdk.py`, `scripts/fetch_vst3_sdk.py`). 설치 파일을 빌드하면 둘 다 알아서 받아요.

```bash
python scripts/fetch_asio_sdk.py  # 처음 한 번: ASIO SDK
cargo run -p gachi --release      # 앱 실행
cargo test --workspace            # 테스트

cd app
npm install                       # 처음 한 번
npm run build:installer           # 설치 파일과 VST3 플러그인
```

- 설치 파일은 `target/release/bundle/nsis/`, 플러그인은 `target/release/vst3/`에 생겨요.
- ASIO 없이 빌드하려면 `--no-default-features`를 붙여요. 그 빌드는 VST 연결로만 쓸 수 있어요.
- 연결 서버(Cloudflare Worker)를 직접 띄우는 방법은 [worker/README.md](worker/README.md)에 있어요. 앱이 다른 서버를 쓰게 하려면 `GACHI_SERVER` 환경 변수를 줘요.

## 번역

앱의 문구는 [`ui/locales/`](ui/locales)에 언어마다 파일 하나로 있고, 영어(`en-US.json`)가 기준이에요. 새 언어는 그 파일을 복사해 값만 번역하고, `"language.name"`에 언어 이름을 적은 뒤 `ui/locales/languages.json`에 코드를 더해요. `cargo test -p gachi-lang`이 빠진 문구를 찾아 줘요.

## 라이선스

gachi는 **GNU General Public License 버전 3**(GPLv3)으로 배포해요. 전문은 [LICENSE](LICENSE)에 있고, 보증은 없어요.

- 앱은 Steinberg ASIO SDK를 그 SDK의 GPLv3 선택지로 써서 빌드해요. VST3 플러그인은 Steinberg VST 3 SDK(MIT 라이선스)로 빌드해요. 두 SDK는 이 저장소에 없어요.
- 같이 쓰는 오픈소스 라이브러리, libFLAC, 글꼴 Pretendard(SIL OFL 1.1), 설치 프로그램을 만드는 NSIS의 목록과 라이선스는 [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md)에 있어요.

<br>

<div align="center">

<img src="ui/steinberg/asio-compatible-bw.svg" alt="ASIO Compatible" width="100">
&nbsp;&nbsp;
<img src="ui/steinberg/vst-compatible.svg" alt="VST Compatible" width="100">

<sub>ASIO® is a registered trademark of Steinberg Media Technologies GmbH.<br>VST® is a registered trademark of Steinberg Media Technologies GmbH.</sub>

</div>
