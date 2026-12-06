# qrcode-enhanced — QR File Transfer

ファイルを **圧縮 → 連番付きの連続 QR コード** に変換し、**カメラだけで** 受け渡すツールです。
ネットワーク (Wi-Fi / Bluetooth / ケーブル) は一切使いません。

- **Pure Rust** 実装 (圧縮・フレーム化・QR 生成・QR 読み取り・UI ロジックすべて Rust)
- **Windows ネイティブアプリ** (egui + Media Foundation カメラ)。x64 / ARM64 版
- **Linux 向け CLI (送信専用)** — ターミナルにコードを表示、または PNG に書き出し。x86_64 / aarch64 の静的バイナリ
- **WebAssembly ブラウザアプリ** (スマートフォン最適化 / Cloudflare に静的サイトとしてデプロイ)
- 画像・PDF・テキストなど **任意のファイル** に対応 (画像はプレビュー付き。既定は**無変換でそのまま**送り、縮小して送ることも可能)
- **テキストを直接入力して送信** (メモ・URL・設定値など)。受信側は全文表示してワンタップでコピー
- **独自の高密度カラーコード** (4 色 × 2 bit/セル または 8 色 × 3 bit/セル)。同じ画面サイズで QR の約 2〜3 倍のデータを 1 枚に載せられる。
  受信側は QR とカラーコードを自動判別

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

### カラーコード (独自形式 `qrft-core::colorcode`)

QR は 1 モジュール 1 bit ですが、カラーコードは 1 セルで複数ビットを運びます。

| 色数 | 色 | 1 セル | 特徴 |
|---|---|---|---|
| **4 色** | 黒・赤・シアン・白 | 2 bit | 色どうしの差が大きく (明るさも 0 / 0.3 / 0.7 / 1 とほぼ等間隔)、色が崩れても読みやすい。迷ったらこちら |
| 8 色 | 黒・赤・緑・黄・青・マゼンタ・シアン・白 | 3 bit | 最高密度。色の再現が良い環境向け |

受信側は色数もグリッドサイズも自動判別します。

```
┌───────── 白い余白 (3 セル) ─────────┐
│ ┏━━━━━ 黒枠 (2 セル) ━━━━━┓      │
│ ┃  N×N 色セル (N = 32〜128)  ┃      │
│ ┃  先頭 16 B = ヘッダ (RS 保護) ┃      │
│ ┃  残り = データ + RS パリティ ┃      │
│ ┗━━━━━━━━━━━━━━━━━━━━━━━┛      │
└─────────────────────────────────┘
```

| 項目 | 内容 |
|---|---|
| 位置検出 | 黒枠を適応二値化 + 連結成分で検出 → 4 辺を直線当てはめ → 射影変換。さらに辺の曲がりを 2 次式で求め、Coons パッチで内部に補間してレンズの樽型歪みを補正 |
| 向き | 4 回転 × 鏡像の 8 通りを試し、ヘッダの CRC 代わりの RS 符号とマジックで決定 (逆さま・自撮りカメラでも可) |
| 明るさ対策 | 8×8 ブロックごと・チャンネルごとに 2-means で「暗/明」の基準値を推定して正規化 (照明ムラ・色かぶり・露出に強い) |
| 混色対策 | カメラ内での色の漏れ・彩度低下を「観測色 = オフセット + Σ ビット × 色ベクトル」の線形モデルとしてコード全体→ブロックごとに推定し、逆変換で打ち消す。さらにブロックごとに各色の実際の観測値 (重心) を求めて最も近い色に割り当て直す (白飛びなど非線形な崩れにも対応) |
| ボケ対策 | 隣接セルからのにじみ (ISI) を推定して差し引く判定を複数の強さで試行 |
| 誤り訂正 | GF(256) Reed–Solomon をブロックごとにインターリーブ。パリティ約 15% / 25% / 40% (L / M / Q) |
| 白色化 | セル位置ごとの擬似乱数で XOR し、同色の連続 (検出の妨げ) を防ぐ |

容量の目安 (誤り訂正 L):

| グリッド | 4 色 | 8 色 | 参考: 同じくらいの細かさの QR |
|---|---|---|---|
| 48×48 | 476 B | 720 B | |
| 64×64 | 856 B | 1.3 KB | |
| 96×96 | 1.9 KB | 2.9 KB | QR v20-L (97 モジュール) 858 B |
| 128×128 | 3.5 KB | 5.2 KB | QR v29-L (133 モジュール) 約 1.5 KB |

**制約**: 送信側の画面の明るさを最大にし、コード全体 (黒枠) を枠内に収め、なるべく正面 (傾き ±30° 程度まで) から撮影してください。
128×128 は解像度・ピントの良いカメラと歪みの少ない撮影が必要です。色が崩れやすい環境では 4 色を、それでも読めない場合 (強い色付き照明など) は QR を使ってください。

フレームの中身 (連番・CRC など) は QR と共通なので、順序制御・復元はコード種別に関係なく同じです。

### 順序制御

受信側 (`qrft_core::Receiver`) は **「次に期待する連番」と一致するフレームだけ** を受理します。

### 手動送り (既定)

カメラのピント合わせには時間がかかるため、既定では **人の操作で 1 枚ずつ切り替えます**。

1. 送信側が QR #n を表示する
2. 受信側は #n を受理すると、枠・振動・効果音と大きな表示
   「✅ #n 受信 — 送信側で「次へ」を押してください」で知らせる
3. それを見て送信側の人が「次へ」(QR タップ / Space / Enter / → でも可) を押す

送信側が進めすぎた場合は受信側に「⚠ #m が映っています — 送信側で「戻る」を押して #n を表示してください」と表示されます。
設定で「自動」を選ぶと従来どおり一定間隔 (1〜10 枚/秒) でループ表示することもできます。

- ヘッダ (#0) より前のデータは受理しない
- 連番が飛んだフレーム、別セッション (別ファイル) のフレーム、CRC 不一致のフレームは無視
- 全フレーム受理後に伸長し、SHA-256 が一致した場合のみ完了

## ディレクトリ構成

```
crates/
  qrft-core/      コア (圧縮・フレーム・順序制御・QR 生成/読み取り・画像縮小)  ※ プラットフォーム非依存
  qrft-desktop/   Windows ネイティブアプリ (eframe/egui, nokhwa)
  qrft-web/       WebAssembly フロントエンド (wasm-bindgen, web-sys)
  qrft-cli/       コマンドライン版 (送信専用, clap + crossterm)
web/              静的サイトの HTML/CSS 骨組み・PWA マニフェスト・Service Worker
scripts/          ビルドスクリプト
wrangler.jsonc    Cloudflare (Workers 静的アセット) 設定
```

使用している主なクレート (すべて Pure Rust): `qrcode` (生成), `rqrr` (読み取り), `miniz_oxide` (Deflate),
`sha2`, `crc32fast`, Reed–Solomon とカラーコードは自前実装, `image` (画像縮小・プレビュー), `eframe/egui`, `nokhwa`, `rfd`, `wasm-bindgen`。

## Windows ネイティブ版

### 入手

GitHub Actions が x64 版と ARM64 版 (Snapdragon などの Windows on ARM 向け) をそれぞれネイティブ環境でビルドします。

- `v*` タグを付けると Releases に `qrft-windows-<tag>-x64.zip` / `qrft-windows-<tag>-arm64.zip` が添付されます
- 各プッシュのビルドは Actions の実行結果 (Artifacts) からも取得できます

描画は x64 版が OpenGL、ARM64 版が DirectX 12 (wgpu) です (Windows on ARM には OpenGL ドライバが無い環境があるため)。

### ビルド

```powershell
cargo run -p qrft-desktop --release
# 実行ファイル: target\release\qrft.exe

# ARM64 版 (Visual Studio の「ARM64 ビルドツール」が必要。ARM64 機ならそのまま上のコマンドでも可)
rustup target add aarch64-pc-windows-msvc
cargo build -p qrft-desktop --release --target aarch64-pc-windows-msvc
```

Linux から Windows 向けにクロスビルドする場合 (mingw-w64 が必要):

```bash
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64
cargo build -p qrft-desktop --release --target x86_64-pc-windows-gnu
# target/x86_64-pc-windows-gnu/release/qrft.exe
```

- **送信**: 「ファイル」でファイルを選択 (またはドラッグ＆ドロップ)、または「テキスト」で文章を入力すると QR が表示されます。
  受信側に「✅ 受信」と出たら「次へ」(QR クリック / Space / Enter / →)、← で戻る。F11 で全画面。
- **受信**: カメラを選んで「カメラ開始」→ スマートフォンに表示した QR を映す。1 枚受理するごとに映像の下に
  「✅ #n 受信 — 送信側で「次へ」を押してください」と表示 → 完了後「名前を付けて保存」。
- 日本語表示には Windows 標準のフォント (游ゴシック / メイリオ等) を使用します。
- アイコンは `crates/qrft-desktop/assets/` (`icon.svg` が元データ。`icon.ico` を exe に埋め込み、`icon-256.png` をウィンドウに設定)。

## CLI 版 (Linux, 送信専用)

ターミナルに連続コードを表示し、スマートフォンの Web 版 (または Windows 版) で受け取ります。
SSH 先のサーバーや Raspberry Pi からファイルを取り出す用途を想定しています。

### 入手

GitHub Actions がビルドした静的バイナリ (musl, 依存ライブラリなし) を使います。

- `v*` タグを付けると Releases に `qrft-cli-<tag>-linux-x86_64.tar.gz` / `…-linux-aarch64.tar.gz` が添付されます
- 各プッシュのビルドは Actions の実行結果 (Artifacts) からも取得できます

自分でビルドする場合:

```bash
cargo build -p qrft-cli --release                                    # 実行環境向け
rustup target add aarch64-unknown-linux-musl
cargo zigbuild -p qrft-cli --release --target aarch64-unknown-linux-musl   # ARM 向けクロスビルド (cargo-zigbuild)
```

### 使い方

```bash
qrft-cli send report.pdf                  # QR をターミナルに表示 (端末に収まる最大サイズを自動選択)
qrft-cli send photo.jpg -c color4         # 4 色カラーコード (QR の約 2 倍)
qrft-cli send data.bin -c color8 -s 96    # 8 色・グリッド 96
qrft-cli send --text "Wi-Fi パスワード…"   # テキストを送る (受信側は表示してコピー)
dmesg | qrft-cli send - --message         # 標準入力をテキストとして送る
qrft-cli send big.png --shrink 1280       # 画像を縮小 (JPEG) してから送る (指定しなければ無変換)
qrft-cli send file.zip --auto 3           # 自動送り (3 枚/秒)
qrft-cli export file.zip -o frames -c color4   # PNG (frame-0000.png …) に書き出す
```

表示中のキー: **Space / Enter / →** 次へ、**←** 戻る、**a** 自動送りの切り替え、**+ / -** 速度、**q** 終了。

- 受信側に「✅ #n 受信」と出たら次へ進めます (手動送り)
- 上下 2 画素を 1 文字 (`▀` + 24 bit カラー) で描くため、**True Color 対応の端末**が必要です
  (GNOME Terminal・Windows Terminal・iTerm2・Kitty・WezTerm など。SSH 越しでも可)
- コードが大きいほど端末の文字数が必要です。読み取りにくい場合は端末の文字を小さくしてウィンドウを大きくするか、`-s` を小さくしてください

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
  ライト (対応端末) を使用。1 枚受理するたびに振動・効果音 (🔊 で ON/OFF) とともに
  「✅ #n 受信 — 送信側で「次へ」を押してください」と大きく表示します。順番が違う QR は黄色で案内します。完了すると振動で通知し、画像/テキストはその場でプレビュー。
  「保存する」でダウンロード、「共有 / 写真に保存」で OS の共有シート (iOS では写真アプリへの保存も可) を開きます。
- **送る**: 「ファイル」「テキスト」を切り替え可能。テキストは入力欄に打つか「貼り付け」で入力。
  ファイルを選ぶ (またはテキストを入力する) と圧縮後のサイズと QR 枚数を表示。
  画像は「画像の送り方」で **そのまま送る (無変換・既定)** か **縮小して送る (JPEG に再圧縮)** を選べます。
  そのまま送ると受信側には元のファイルがバイト単位で同じまま届きます (Deflate は可逆なので画質・メタデータも変わりません)。
  表示中は画面スリープを抑止 (Wake Lock)。大きな「次へ」ボタン (または QR タップ) で 1 枚ずつ進め、
  「戻る」で 1 枚戻せます。「自動送り」を ON にすると一定間隔で切り替わります。
- 一度開けば Service Worker によりオフライン (機内モード) でも動作し、ホーム画面に追加 (PWA) もできます。

### 読み取りのコツ

- 読み取りにくい場合は送信側で「QR の大きさ」(カラーコードなら「細かさ」) を小さく、または誤り訂正レベルを M/Q にする
- 枚数を減らしたい場合は「コードの種類」をカラーコード (まず 4 色) にする (画面の明るさは最大に)
- 手動送りでは QR の枚数がそのまま操作回数になるので、読み取れる範囲で「QR の大きさ」を大きくすると早く終わる
- 画面の映り込みを避け、QR が枠いっぱいになる距離で構える

## テスト

```bash
cargo test -p qrft-core --all-features
cargo test -p qrft-cli     # CLI の PNG 書き出し → 読み取りの往復テスト
```

QR 画像の生成 → 読み取り → 順序制御 → 復元までを通しで検証するテストを含みます。
カラーコードは、射影・回転・鏡像・照明ムラ・色かぶり・ノイズ・ボケ・樽型歪み・色差間引きを模擬した
カメラシミュレータで検証しています (`cargo test -p qrft-core --release stress -- --ignored --nocapture` で統計表示、
`color_stress` は彩度低下・混色を強めた条件での 4 色 / 8 色の比較)。
`cargo run -p qrft-core --example make_y4m -- <file> out.y4m [chunk|c64|c8-64]` で QR 列 (`c64` ならグリッド 64 の 4 色カラーコード列、`c8-64` なら 8 色) を Y4M 動画にでき、
Chromium の偽カメラ (`--use-file-for-fake-video-capture=out.y4m`) で Web 版の受信を自動テストできます。

## ライセンス

[GNU General Public License v3.0 or later](LICENSE) (GPL-3.0-or-later)

Copyright (C) 2026 qrcode-enhanced contributors

このプログラムはフリーソフトウェアです。GNU 一般公衆利用許諾書 (バージョン 3、または任意で以降のバージョン) の
条件の下で再配布・改変できます。このプログラムは有用であることを願って配布されますが、**一切の保証はありません**。
詳しくは [LICENSE](LICENSE) を参照してください。

依存クレートはそれぞれのライセンス (MIT / Apache-2.0 など、GPLv3 と両立するもの) に従います。
