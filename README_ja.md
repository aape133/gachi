<div align="center">

<img src="branding/gachi-icon-1024.png" alt="gachi" width="88">

# gachi

**離れていても、一緒にセッション**

インターネットで一緒に演奏できる、Windows用のセッションアプリです。<br>
音はサーバーを通らず、ルームにいる人どうしで直接やり取りします。<br>
無料のオープンソース（GPLv3）です。

**[ダウンロード](https://github.com/aape133/gachi/releases/latest)** &nbsp;·&nbsp; [ホームページ](https://gachi.band/ja/)

[한국어](README.md) &nbsp;|&nbsp; [English](README_en.md) &nbsp;|&nbsp; **日本語**

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="worker/public/img/mixer-ja-dark.webp">
  <img src="worker/public/img/mixer-ja-light.webp" alt="gachiのルームのミキサー表示：人ごとの遅延時間、パン、ミュート・ソロ・録音ボタン、レベルメーターとフェーダー、色付きの名札が縦に並んでいます" width="820">
</picture>

<sub>紹介用に作った画面です。名前とルームコードは架空のものです。</sub>

</div>

## 特長

- **直接つながる**：音とチャットはサーバーを通らず、人どうしで直接（P2P）やり取りします。16・24ビットの音を圧縮せずにそのまま送ります。
- **自動で合わせるバッファ**：接続の状態を見て、ジッターバッファを自動で調整します。人ごとに、遅延がどこで生じているかを分けて表示します。
- **最大16人**：6文字のコード、招待リンク、QRコードで参加できます。ホストが抜けると、次の人が引き継ぎます。
- **エンドツーエンド暗号化**：音とチャットを開けるのはルームの人だけです。鍵交換には耐量子暗号（ML-KEM-768）も使います。ルームのパスワードはサーバーに送りません。
- **DAWと一緒に**：VST®3プラグインをトラックの最後に挿せば、エフェクトを通した音でセッションできます。DAWに遅延を加えません。
- **トラックごとの録音**：人ごとに別々のWAV・FLACファイルに残し、自分が聴いたミックスも保存します。
- **メトロノーム**：ルーム全体が同じテンポで聴きます。
- **アプリ内でアップデート**：新しいバージョンが出たら、ボタン一つでダウンロードしてインストールします。gachiの署名が正しいファイルだけをインストールします。
- **한국어 · English · 日本語**

詳しい動作は [FEATURES_ja.md](FEATURES_ja.md) にあります。

## はじめかた

1. [最新リリース](https://github.com/aape133/gachi/releases/latest)から `gachi_<バージョン>_x64-setup.exe` をダウンロードしてインストールします。
2. 名前を決めて **ルームを作る** を押します。コードか招待リンクを友だちに送ります。
3. 友だちが **参加する** にコードを入れると、すぐにお互いの音が聞こえます。

**必要なもの**

- Windows 10 / 11（64ビット）
- ASIO®ドライバーのあるオーディオインターフェース（VST接続ではDAWがデバイスを扱います）
- 有線のインターネットをおすすめします。人数の多いルームでは、十分なアップロード速度が必要です。

**DAWと一緒に使う**

1. [最新リリース](https://github.com/aape133/gachi/releases/latest)から `gachi_<バージョン>_vst3.zip` をダウンロードして展開します。
2. 中の `gachi.vst3` フォルダーを丸ごと、DAWのVST3フォルダー（ふつうは `C:\Program Files\Common Files\VST3`）に入れます。
3. アプリの 設定 → オーディオ → 接続方式 で **VST接続** を選び、送りたいトラックの一番最後にgachiプラグインを挿します。

アプリとプラグインは同じバージョンでそろえて使ってください。

## インストール時に警告が出たら

インストーラーにはコード署名がありません。

- 「WindowsによってPCが保護されました」と表示されたら、**詳細情報 → 実行** を押してください。
- 一部のウイルス対策ソフトが、見慣れない署名なしのプログラムとして誤って検出することがあります（誤検知）。ソースはすべてこのリポジトリで公開しています。インストーラーはこのリポジトリのリリースからだけダウンロードしてください。
- リリースの `gachi_<バージョン>_SHA256SUMS.txt` に、インストーラーとプラグインのZIP、その中の `gachi.exe` とプラグインのDLLのSHA-256があります。ダウンロードしたファイルは、PowerShellの `Get-FileHash ファイル名` で確かめられます。
- インストーラーの横にある `.sig` は、アプリ内アップデートが新しいインストーラーを確かめるための署名です。Windowsのコード署名とは別のものです。

## プライバシー

- 音とチャットはサーバーを通りません。
- 接続サーバーは、誰が接続したかを保存しません。接続する瞬間には、接続サーバーとそれをホストするCloudflareがインターネット上のアドレス（IP）を見ることができます。
- アプリの画面に他の人のIPは表示されません。ただし音を直接やり取りするため、ネットワーク解析ツールを使えば同じルームの人のIPを確認できます。
- ログファイルにはグローバルIPの最初の2つの部分だけを残し（`203.0.x.x`）、名前、ルームのパスワード、チャットの内容は残しません。
- プログラムを起動したとき、新しいバージョンが出ているかをGitHubに一度だけ問い合わせます。設定 → 一般 でオフにできます。
- インストーラーをGitHubからダウンロードするのは、**今すぐ更新** を押したときだけです。

## ソースからビルドする

アプリ、VST3プラグイン、接続サーバーのソースはすべてこのリポジトリにあります。リリースごとの同じ名前のタグ（`v0.12.9` など）が、そのリリースをビルドしたソースです。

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
