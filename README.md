# qrcode-enhanced — QR File Transfer

ファイルを **圧縮 → 連番付きの連続 QR コード** に変換し、**カメラだけで** 受け渡すツールです。
ネットワーク (Wi-Fi / Bluetooth / ケーブル) は一切使いません。

- **Pure Rust** 実装 (圧縮・フレーム化・QR 生成・QR 読み取り・UI ロジックすべて Rust)
- **Windows ネイティブアプリ** (egui + Media Foundation カメラ)
- **WebAssembly ブラウザアプリ** (スマートフォン最適化 / Cloudflare に静的サイトとしてデプロイ)
- 画像・PDF・テキストなど **任意のファイル** に対応 (画像はプレビュー付き、送信時に縮小も可能)
- **テキストを直接入力して送信** (メモ・URL・設定値など)。受信側は全文表示してワンタップでコピー

## 仕組み

```
送信側                                         受信側
ファイル ─ Deflate 圧縮 ─ 分割 ─┐                ┌─ 連番チェック (順番どおりのみ受理)
                                 ├─ QR #0 (情報) ─┤
                                 ├─ QR #1 ───────┤─ 連結 ─ 伸長 ─ SHA-256 検証 ─ 保存
                                 ├─ QR #2 ───────┤
                                 └─ …(ループ表示) ┘
```

### フレーム形式 (QR 1 枚の中身)

| offset | size | 内容 |
|---|---|---|
| 0 | 2 | マジック `"QF"` |
| 2 | 1 | バージョン (=1) |
| 3 | 1 | 種別 (0=情報/ヘッダ, 1=データ) |
| 4 | 4 | セッション ID (ファイルごとに異なる) |
| 8 | 4 | **連番** (ヘッダ=0, データ=1..) |
| 12 | 4 | 総フレーム数 |
| 16 | n | ペイロード |
| 16+n | 4 | CRC32 |

ヘッダフレーム (#0) にはファイル名・MIME・元サイズ・圧縮後サイズ・SHA-256・圧縮フラグが入ります。
入力テキストは MIME `text/plain; charset=utf-8; x-qrft=message` の「メッセージ」として送られ、
受信側はファイルではなくテキストとして表示します (`.txt` として保存も可能)。

### 順序制御

受信側 (`qrft_core::Receiver`) は **「次に期待する連番」と一致するフレームだけ** を受理します。
送信側は QR をループ表示し続けるので、読み逃したフレームがあっても次の周回で必ず順番どおりに揃います。

- ヘッダ (#0) より前のデータは受理しない
- 連番が飛んだフレーム、別セッション (別ファイル) のフレーム、CRC 不一致のフレームは無視
- 全フレーム受理後に伸長し、SHA-256 が一致した場合のみ完了

## ディレクトリ構成

```
crates/
  qrft-core/      コア (圧縮・フレーム・順序制御・QR 生成/読み取り・画像縮小)  ※ プラットフォーム非依存
  qrft-desktop/   Windows ネイティブアプリ (eframe/egui, nokhwa)
  qrft-web/       WebAssembly フロントエンド (wasm-bindgen, web-sys)
web/              静的サイトの HTML/CSS 骨組み・PWA マニフェスト・Service Worker
scripts/          ビルドスクリプト
wrangler.jsonc    Cloudflare (Workers 静的アセット) 設定
```

使用している主なクレート (すべて Pure Rust): `qrcode` (生成), `rqrr` (読み取り), `miniz_oxide` (Deflate),
`sha2`, `crc32fast`, `image` (画像縮小・プレビュー), `eframe/egui`, `nokhwa`, `rfd`, `wasm-bindgen`。

## Windows ネイティブ版

```powershell
cargo run -p qrft-desktop --release
# 実行ファイル: target\release\qrft.exe
```

Linux から Windows 向けにクロスビルドする場合 (mingw-w64 が必要):

```bash
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64
cargo build -p qrft-desktop --release --target x86_64-pc-windows-gnu
# target/x86_64-pc-windows-gnu/release/qrft.exe
```

- **送信**: 「ファイル」でファイルを選択 (またはドラッグ＆ドロップ)、または「テキスト」で文章を入力 → 「表示開始」。F11 で全画面、Space で一時停止、←→ でコマ送り、↑↓ で速度変更。
- **受信**: カメラを選んで「カメラ開始」→ スマートフォンに表示した QR を映す → 完了後「名前を付けて保存」。
- 日本語表示には Windows 標準のフォント (游ゴシック / メイリオ等) を使用します。

## WebAssembly 版 (スマートフォン向け)

### ビルド

```bash
npm run build        # = scripts/build-web.sh → dist/
```

Rust (rustup)・`wasm32-unknown-unknown` ターゲット・`wasm-bindgen-cli` (Cargo.lock と同じ版) が
無い場合はスクリプトが自動で導入します (`wasm-bindgen` はビルド済みバイナリを `.tools/` に取得)。

`wasm-opt` (binaryen) がインストールされていれば自動でサイズ最適化します。

### Cloudflare へのデプロイ (wrangler)

```bash
npm install
npx wrangler login
npm run deploy       # ビルド後 wrangler deploy (dist/ を静的アセットとして公開)
```

Cloudflare ダッシュボードの Git 連携 (Workers Builds) を使う場合は、
ビルドコマンド `npm run build`、デプロイコマンド `npx wrangler deploy` を設定してください。
ビルド環境に Rust が無くても上記の自動導入で動作します。

ローカル確認は `npm run dev` (wrangler dev)。カメラは HTTPS か `localhost` でのみ動作します。
`web/_headers` でキャッシュ・CSP・`Permissions-Policy: camera=(self)` を設定しています。

### スマートフォンでの使い方

- **受け取る**: 「カメラを起動」→ 枠に QR を合わせるだけ。背面カメラ・連続オートフォーカス・
  ライト (対応端末) を使用し、受理するたびに枠が緑に光ります。順番が違う QR は枠が黄色になり、
  「#n を待っています」と表示されます。完了すると振動で通知し、画像/テキストはその場でプレビュー。
  「保存する」でダウンロード、「共有 / 写真に保存」で OS の共有シート (iOS では写真アプリへの保存も可) を開きます。
- **送る**: 「ファイル」「テキスト」を切り替え可能。テキストは入力欄に打つか「貼り付け」で入力。
  ファイルを選ぶ (またはテキストを入力する) と圧縮後のサイズと QR 枚数を表示。大きな写真は自動で「縮小して送る」が ON になります。
  表示中は画面スリープを抑止 (Wake Lock)。QR をタップで一時停止、＋－で速度変更。
- 一度開けば Service Worker によりオフライン (機内モード) でも動作し、ホーム画面に追加 (PWA) もできます。

### 読み取りのコツ

- 読み取りにくい場合は送信側で「QR の大きさ」を小さく、または誤り訂正レベルを M/Q にする
- 表示速度は受信側の「解析 fps」程度以下にする (目安: スマホ受信 5〜8 枚/秒)
- 画面の映り込みを避け、QR が枠いっぱいになる距離で構える

## テスト

```bash
cargo test -p qrft-core --all-features
```

QR 画像の生成 → 読み取り → 順序制御 → 復元までを通しで検証するテストを含みます。
`cargo run -p qrft-core --example make_y4m -- <file> out.y4m` で QR 列を Y4M 動画にでき、
Chromium の偽カメラ (`--use-file-for-fake-video-capture=out.y4m`) で Web 版の受信を自動テストできます。
