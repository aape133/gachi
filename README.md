<div align="center">

<img src="branding/gachi-icon-1024.png" alt="gachi" width="88">

# gachi

**멀리서도, 같이 합주해요**

gachi(가치)는 인터넷으로 함께 연주하는 Windows용 합주 앱이에요.<br>
내 연주는 서버를 거치지 않고 친구들의 헤드폰으로 바로 가요.<br>
무료 오픈소스(GPLv3)예요.

**[내려받기](https://github.com/aape133/gachi/releases/latest)** &nbsp;·&nbsp; [홈페이지](https://gachi.band) &nbsp;·&nbsp; [설명서](https://gachi.band/docs/)

**한국어** &nbsp;|&nbsp; [English](README_en.md) &nbsp;|&nbsp; [日本語](README_ja.md)

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="worker/public/img/mixer-ko-dark.webp">
  <img src="worker/public/img/mixer-ko-light.webp" alt="gachi 합주방의 믹서 보기: 사람마다 지연 시간, 팬, 음소거·솔로·녹음 버튼, 레벨 미터와 볼륨, 색이 입혀진 이름표가 세로줄로 나란히 보여요" width="820">
</picture>

<sub>소개용으로 만든 화면이에요. 이름과 입장 코드는 지어낸 것이에요.</sub>

</div>

## 특징

떨어져서 합주할 때 가장 신경 쓰이는 건 지연이에요. gachi는 소리가 지나는 길을 짧게 하고, 남은 지연은 숫자로 보여 줘요.

### 소리는 서버를 거치지 않아요

방에 있는 사람들의 PC가 서로에게 직접(P2P) 소리를 보내요. 16·24비트 소리를 압축하지 않고 그대로 보내요. 연결 서버는 처음에 서로를 찾아 주기만 하고, 소리와 채팅은 서버로 가지 않아요.

### 지연이 어디서 생기는지 보여요

사람마다 지연을 상대 장치, 네트워크, 버퍼, 내 장치로 나눠서 보여 줘요. 버퍼는 연결 상태에 따라 끊기지 않는 가장 작은 크기로 자동으로 맞춰져요.

### 방 밖에서는 들을 수 없어요

소리와 채팅은 종단 간 암호화돼서 방 사람들만 열어 볼 수 있어요. 암호 키를 만들 때 양자내성암호(ML-KEM-768)를 함께 쓰고, 방 비밀번호는 서버에 보내지 않아요.

### 코드로 모여서, 같은 박자로

- **최대 16명**: 6자리 코드, 초대 링크, QR 코드 중에 편한 것으로 들어와요. 방장이 나가면 다음 사람이 이어받아요.
- **메트로놈**: 켜면 방 전체가 같은 박자를 들어요.
- **사람별 녹음**: 한 사람당 하나씩 WAV나 FLAC 파일이 생겨요. 내가 들은 그대로의 믹스도 같이 저장할 수 있어요.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="worker/public/img/list-ko-dark.webp">
  <img src="worker/public/img/list-ko-light.webp" alt="gachi 합주방의 목록 보기: 여덟 사람이 가로줄로 쌓여 있고, 줄마다 이름표, 레벨 미터, 볼륨이 보여요" width="820">
</picture>

### 쓰던 DAW에서 그대로

트랙 맨 끝에 gachi VST®3 플러그인을 넣으면 앰프와 이펙트를 거친 소리로 합주해요. DAW에는 지연을 더하지 않아요.

- **내 소리가 방으로**: 이펙트까지 거친 트랙의 소리가 방 사람들에게 가요.
- **친구들 소리가 DAW로**: 하나로 섞인 친구들 소리가 그 트랙에서 내 소리와 함께 들려요.

### 그 밖에

- **앱 안에서 업데이트**: 새 버전이 나오면 버튼 하나로 받아 설치해요. gachi의 서명이 맞는 파일만 설치해요.
- **화면**: 한국어 · English · 日本語, 라이트 / 다크 테마

자세한 동작은 [FEATURES.md](FEATURES.md)에 있어요. [홈페이지의 설명서](https://gachi.band/docs/)에서는 목차로 찾아볼 수 있어요.

## 시작하기

첫 합주까지 세 단계예요.

1. **설치하기**: [최신 릴리스](https://github.com/aape133/gachi/releases/latest)에서 `gachi_<버전>_x64-setup.exe`를 받아 실행하고, 앱의 설정 → 오디오에서 오디오 인터페이스를 골라요.
2. **방 만들기**: 이름을 정하고 **방 만들기**를 누른 다음, 코드나 초대 링크를 친구에게 보내요.
3. **연주하기**: 친구가 **참여하기**에 코드를 넣고 들어오면 바로 서로의 소리가 들려요.

**필요한 것**

- Windows 10 / 11 (64비트)
- ASIO® 드라이버가 있는 오디오 인터페이스. DAW와 함께 쓰면 DAW가 장치를 다뤄요.
- 유선 인터넷을 권해요. 사람이 많은 방은 업로드 속도가 넉넉해야 해요.

**DAW와 함께 쓰기**

1. [최신 릴리스](https://github.com/aape133/gachi/releases/latest)에서 `gachi_<버전>_vst3.zip`을 받아 압축을 풀어요.
2. 안에 있는 `gachi.vst3` 폴더를 통째로 DAW의 VST3 폴더(보통 `C:\Program Files\Common Files\VST3`)에 넣어요.
3. 앱의 설정 → 오디오 → 연결 방식에서 **VST 연결**을 고르고, 보낼 트랙의 맨 끝에 gachi 플러그인을 넣어요.

이제 그 트랙의 소리가 방으로 가고, 친구들 소리도 그 트랙에서 들려요. 앱과 플러그인은 같은 버전으로 맞춰 쓰는 게 좋아요.

## 설치할 때 경고가 뜨면

설치 파일에 코드 서명이 없어서 나오는 경고예요.

- "Windows의 PC 보호" 창이 뜨면 **추가 정보 → 실행**을 눌러요.
- 일부 백신이 처음 보는 서명 없는 프로그램이라서 잘못 판정할 수 있어요(오탐). 소스는 모두 GitHub에 공개돼 있어요. 설치 파일은 GitHub 릴리스에서만 받으세요.
- 받은 파일이 맞는지 확인하려면 PowerShell에서 `Get-FileHash 파일이름`을 실행하고, 릴리스의 `gachi_<버전>_SHA256SUMS.txt`에 적힌 값과 비교해요. 설치 파일과 플러그인 ZIP, 그 안의 `gachi.exe`와 플러그인 DLL의 SHA-256이 적혀 있어요.
- 설치 파일 옆의 `.sig`는 앱 안 업데이트가 새 설치 파일을 확인할 때 쓰는 서명이에요. Windows의 코드 서명과는 달라요.

## 개인정보

- 소리와 채팅은 암호화돼서 오가고 서버를 거치지 않아요.
- 연결 서버는 처음에 서로를 이어 주기만 하고, 누가 접속했는지 저장하지 않아요. 접속하는 순간에는 연결 서버와 이를 호스팅하는 Cloudflare가 인터넷 주소(IP)를 볼 수 있어요.
- 앱 화면에는 다른 사람의 IP가 나오지 않아요. 다만 소리를 직접 주고받으므로, 네트워크 분석 도구를 쓰면 같은 방 사람의 IP를 볼 수 있어요. 모르는 사람과 합주할 때는 이 점을 기억해 주세요.
- 로그 파일에는 인터넷 주소(IP)를 남기지 않고 종류(공유기 안, 공인 등)만 남겨요. 이름, 방 비밀번호, 채팅 내용, 초대 코드도 남기지 않아요.
- 앱을 켤 때 새 버전이 나왔는지 GitHub에 물어봐요. 설정 → 일반에서 끌 수 있어요. 설치 파일은 **지금 업데이트**를 누를 때만 받아요.

## 소스에서 빌드하기

앱, VST3 플러그인, 연결 서버의 소스가 모두 이 저장소에 있어요. 릴리스마다 같은 이름의 태그(`v0.13.1` 등)가 그 릴리스를 만든 소스예요.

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
