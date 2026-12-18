<div align="center">

<img src="branding/gachi-icon-1024.png" alt="gachi" width="88">

# gachi

**離れていても、一緒にセッション**

gachiは、インターネットで一緒に演奏できるWindows用のセッションアプリです。<br>
あなたの演奏はサーバーを通らず、仲間のヘッドホンに直接届きます。<br>
無料のオープンソース（GPLv3）です。

**[ダウンロード](https://github.com/aape133/gachi/releases/latest)** &nbsp;·&nbsp; [ホームページ](https://gachi.band/ja/) &nbsp;·&nbsp; [説明書](https://gachi.band/ja/docs/)

[한국어](README.md) &nbsp;|&nbsp; [English](README_en.md) &nbsp;|&nbsp; **日本語**

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="worker/public/img/mixer-ja-dark.webp">
  <img src="worker/public/img/mixer-ja-light.webp" alt="gachiのルームのミキサー表示：人ごとの遅延時間、パン、ミュート・ソロ・録音ボタン、レベルメーターとフェーダー、色付きの名札が縦に並んでいます" width="820">
</picture>

<sub>紹介用に作った画面です。名前とルームコードは架空のものです。</sub>

</div>

## 特長

離れて演奏するとき、いちばん気になるのは遅延です。gachiは音の通り道を短くし、残った遅延を数字で表示します。

### 音はサーバーを通りません

ルームにいる人のPCどうしが、直接（P2P）音を送り合います。16・24ビットの音を圧縮せずにそのまま送ります。接続サーバーは最初にお互いを見つける手伝いをするだけで、音とチャットはサーバーを通りません。

### 遅延がどこで生じているかが見えます

人ごとの遅延を、相手のデバイス、ネットワーク、バッファ、自分のデバイスに分けて表示します。バッファは接続の状態を見ながら、途切れない最小のサイズに自動で合わせます。

### ルームの外からは聞けません

音とチャットはエンドツーエンドで暗号化され、開けるのはルームの人だけです。鍵を作るときに耐量子暗号（ML-KEM-768）も使い、ルームのパスワードはサーバーに送りません。

### コードで集まって、同じテンポで

- **最大16人**：6文字のコード、招待リンク、QRコードのうち、使いやすいもので参加できます。ホストが抜けると、次の人が引き継ぎます。
- **メトロノーム**：オンにすると、ルームの全員に同じテンポで聞こえます。
- **人ごとの録音**：1人に1つずつ、WAVかFLACのファイルができます。自分が聴いたとおりのミックスも一緒に保存できます。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="worker/public/img/list-ja-dark.webp">
  <img src="worker/public/img/list-ja-light.webp" alt="gachiのルームのリスト表示：8人が横の行で並び、行ごとに名札、レベルメーター、音量スライダーが見えます" width="820">
</picture>

### いつものDAWのままで

トラックのいちばん最後にgachiのVST®3プラグインを挿せば、アンプやエフェクトを通した音でセッションできます。DAWの遅延は増えません。

- **自分の音がルームへ**：エフェクトまで通したトラックの音が、ルームの人に届きます。
- **仲間の音がDAWへ**：ひとつに混ざった仲間の音が、そのトラックで自分の音と一緒に聞こえます。

### そのほか

- **アプリ内でアップデート**：新しいバージョンが出たら、ボタン一つでダウンロードしてインストールします。gachiの署名が正しいファイルだけをインストールします。
- **画面**：한국어 · English · 日本語、ライト / ダークテーマ

詳しい動作は [FEATURES_ja.md](FEATURES_ja.md) にあります。[ホームページの説明書](https://gachi.band/ja/docs/)では、目次から探せます。

## はじめかた

最初のセッションまで3ステップです。

1. **インストール**：[最新リリース](https://github.com/aape133/gachi/releases/latest)から `gachi_<バージョン>_x64-setup.exe` をダウンロードして実行し、アプリの設定 → オーディオでオーディオインターフェイスを選びます。
2. **ルームを作る**：名前を決めて **ルームを作る** を押し、コードか招待リンクを友だちに送ります。
3. **演奏する**：友だちが **参加する** にコードを入れて入ると、すぐにお互いの音が聞こえます。

**必要なもの**

- Windows 10 / 11（64ビット）
- ASIO®ドライバーのあるオーディオインターフェイス。DAWと一緒に使うときは、DAWがデバイスを扱います。
- 有線のインターネットをおすすめします。人数の多いルームでは、十分なアップロード速度が必要です。

**DAWと一緒に使う**

1. [最新リリース](https://github.com/aape133/gachi/releases/latest)から `gachi_<バージョン>_vst3.zip` をダウンロードして展開します。
2. 中の `gachi.vst3` フォルダーを丸ごと、DAWのVST3フォルダー（ふつうは `C:\Program Files\Common Files\VST3`）に入れます。
3. アプリの設定 → オーディオ → 接続方式で **VST接続** を選び、送りたいトラックのいちばん最後にgachiプラグインを挿します。

これでそのトラックの音がルームに届き、仲間の音も同じトラックから聞こえます。アプリとプラグインは同じバージョンでそろえて使ってください。

## インストール時に警告が出たら

インストーラーにコード署名がないために出る警告です。

- 「WindowsによってPCが保護されました」と表示されたら、**詳細情報 → 実行** を押してください。
- 一部のウイルス対策ソフトが、見慣れない署名なしのプログラムとして誤って検出することがあります（誤検知）。ソースはすべてGitHubで公開しています。インストーラーはGitHubのリリースからだけダウンロードしてください。
- ダウンロードしたファイルを確かめるには、PowerShellで `Get-FileHash ファイル名` を実行し、リリースの `gachi_<バージョン>_SHA256SUMS.txt` にある値と比べます。インストーラーとプラグインのZIP、その中の `gachi.exe` とプラグインのDLLのSHA-256が書いてあります。
- インストーラーの横にある `.sig` は、アプリ内アップデートが新しいインストーラーを確かめるための署名です。Windowsのコード署名とは別のものです。

## プライバシー

- 音とチャットは暗号化されてやり取りされ、サーバーを通りません。
- 接続サーバーは最初にお互いをつなぐだけで、誰が接続したかを保存しません。接続する瞬間には、接続サーバーとそれをホストするCloudflareがインターネット上のアドレス（IP）を見ることができます。
- アプリの画面に他の人のIPは表示されません。ただし音を直接やり取りするため、ネットワーク解析ツールを使えば同じルームの人のIPを見ることができます。知らない人とセッションするときは、この点を覚えておいてください。
- ログファイルにはIPアドレスを残さず、種類（家庭内ネットワーク、グローバルなど）だけを残します。名前、ルームのパスワード、チャットの内容、招待コードも残しません。
- アプリを起動したとき、新しいバージョンが出ているかをGitHubに問い合わせます。設定 → 一般でオフにできます。インストーラーをダウンロードするのは、**今すぐ更新** を押したときだけです。

## ソースからビルドする

アプリ、VST3プラグイン、接続サーバーのソースはすべてこのリポジトリにあります。リリースごとの同じ名前のタグ（`v0.13.1` など）が、そのリリースをビルドしたソースです。

**必要なもの**（Windows 10 / 11、64ビット）

- [Rust](https://rustup.rs)（stable、MSVCツールチェーン）
- Visual StudioまたはBuild Toolsの **C++によるデスクトップ開発**（CMakeを含む）と **C++ Clangツール**。libclangとCMakeのパスは [.cargo/config.toml](.cargo/config.toml) にあります。別の場所にある場合は `LIBCLANG_PATH`、`CMAKE` で指定してください。CMakeはFLAC録音に使うlibFLACのビルドに必要です。
- [Node.js](https://nodejs.org)（インストーラーと接続サーバーに必要です）
- [Python](https://www.python.org) 3.10以上（SDKの取得とプラグインのビルドに必要です）
- SteinbergのASIO SDKとVST 3 SDKはリポジトリに含まれていません。決まったバージョンを取得するスクリプトがあります（`scripts/fetch_asio_sdk.py`、`scripts/fetch_vst3_sdk.py`）。インストーラーをビルドすると、両方とも自動で取得します。

```bash
python scripts/fetch_asio_sdk.py  # 最初に一度：ASIO SDK
cargo run -p gachi --release      # アプリを実行
cargo test --workspace            # テスト

cd app
npm install                       # 最初に一度
npm run build:installer           # インストーラーとVST3プラグイン
```

- インストーラーは `target/release/bundle/nsis/`、プラグインは `target/release/vst3/` にできます。
- ASIOなしでビルドするには `--no-default-features` を付けます。そのビルドはVST接続でだけ使えます。
- 接続サーバー（Cloudflare Worker）を自分で動かす方法は [worker/README.md](worker/README.md) にあります。アプリに別のサーバーを使わせるには、環境変数 `GACHI_SERVER` を指定します。

## 翻訳

アプリの文言は [`ui/locales/`](ui/locales) に言語ごとに1ファイルずつあり、英語（`en-US.json`）が基準です。新しい言語は、そのファイルをコピーして値だけを翻訳し、`"language.name"` に言語の名前を書いてから、`ui/locales/languages.json` にコードを追加します。`cargo test -p gachi-lang` が抜けている文言を見つけてくれます。

## ライセンス

gachiは **GNU General Public License バージョン3**（GPLv3）で配布しています。全文は [LICENSE](LICENSE) にあり、保証はありません。

- アプリはSteinbergのASIO SDKを、そのSDKのGPLv3の選択肢で使ってビルドしています。VST3プラグインはSteinbergのVST 3 SDK（MITライセンス）でビルドしています。どちらのSDKもこのリポジトリには含まれていません。
- 一緒に使っているオープンソースのライブラリ、libFLAC、フォントのPretendard（SIL OFL 1.1）、インストーラーを作るNSISの一覧とライセンスは [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md) にあります。

<br>

<div align="center">

<img src="ui/steinberg/asio-compatible-bw.svg" alt="ASIO Compatible" width="100">
&nbsp;&nbsp;
<img src="ui/steinberg/vst-compatible.svg" alt="VST Compatible" width="100">

<sub>ASIO® is a registered trademark of Steinberg Media Technologies GmbH.<br>VST® is a registered trademark of Steinberg Media Technologies GmbH.</sub>

</div>
