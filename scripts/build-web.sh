#!/usr/bin/env bash
# WebAssembly 版をビルドして dist/ に静的サイトを生成する。
#   必要: rustup target add wasm32-unknown-unknown
#         cargo install wasm-bindgen-cli --version <Cargo.lock の wasm-bindgen と同じ版>
#   任意: wasm-opt (binaryen) があればサイズ最適化する
set -euo pipefail
cd "$(dirname "$0")/.."

OUT=dist
PROFILE=${PROFILE:-release}

WB_VER=$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/version = |"/,""); print; exit}' Cargo.lock)
if ! command -v wasm-bindgen >/dev/null || [[ "$(wasm-bindgen --version | awk '{print $2}')" != "$WB_VER" ]]; then
  echo "wasm-bindgen-cli $WB_VER が必要です: cargo install wasm-bindgen-cli --version $WB_VER --locked" >&2
  exit 1
fi

cargo build -p qrft-web --profile "$PROFILE" --target wasm32-unknown-unknown

rm -rf "$OUT"
mkdir -p "$OUT/pkg"
wasm-bindgen --target web --no-typescript --out-dir "$OUT/pkg" \
  "target/wasm32-unknown-unknown/$PROFILE/qrft_web.wasm"

if command -v wasm-opt >/dev/null; then
  wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
    "$OUT/pkg/qrft_web_bg.wasm" -o "$OUT/pkg/qrft_web_bg.wasm"
fi

cp web/index.html web/main.js web/style.css web/sw.js web/manifest.webmanifest web/icon.svg web/_headers "$OUT/"

BUILD_ID=$( (git rev-parse --short HEAD 2>/dev/null || echo dev) )-$(date +%s)
sed -i.bak "s/__BUILD_ID__/$BUILD_ID/g" "$OUT/index.html" "$OUT/main.js" "$OUT/sw.js"

rm -f "$OUT"/*.bak

echo "built $OUT/ (build id: $BUILD_ID)"
ls -la "$OUT" "$OUT/pkg"
