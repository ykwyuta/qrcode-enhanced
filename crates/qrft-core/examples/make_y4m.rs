//! 送信 QR 列を Y4M 動画に書き出すテスト用ツール。
//! Chromium の偽カメラ (--use-file-for-fake-video-capture) に渡して受信側を自動テストできる。
//!
//!   cargo run -p qrft-core --example make_y4m -- <入力ファイル> <出力.y4m> [chunk] [繰り返し] [message]
//!   第 5 引数に `message` を指定すると、入力をテキストメッセージとして送る。

use qrft_core::qr::{EcLevel, encode};
use qrft_core::{Sender, SenderOptions};
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: make_y4m <input> <output.y4m> [chunk] [hold-frames] [message]");
        std::process::exit(2);
    }
    let data = std::fs::read(&args[1]).expect("read input");
    let chunk = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(qrft_core::DEFAULT_CHUNK_SIZE);
    let hold: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(3);
    let name = std::path::Path::new(&args[1]).file_name().unwrap().to_string_lossy();
    let as_message = args.get(5).is_some_and(|s| s == "message");
    let (name, mime) = if as_message {
        (qrft_core::mime::message_file_name("").into(), qrft_core::mime::MESSAGE_MIME)
    } else {
        (name, "")
    };
    let sender = Sender::new(&name, mime, &data, &SenderOptions { chunk_size: chunk, ..Default::default() });
    eprintln!("{} frames", sender.len());

    let (w, h) = (1280usize, 720usize);
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2]).expect("create output"));
    writeln!(out, "YUV4MPEG2 W{w} H{h} F30:1 Ip A1:1 C420jpeg").unwrap();
    for f in sender.frames() {
        let m = encode(f, EcLevel::L).unwrap();
        let modules = m.size_with_quiet(4);
        let scale = (h * 9 / 10) / modules;
        let (n, luma) = m.render_luma(scale, 4);
        let mut y = vec![40u8; w * h]; // 暗い背景 (画面の外枠を模擬)
        let (ox, oy) = ((w - n) / 2, (h - n) / 2);
        for r in 0..n {
            y[(oy + r) * w + ox..(oy + r) * w + ox + n].copy_from_slice(&luma[r * n..(r + 1) * n]);
        }
        let uv = vec![128u8; (w / 2) * (h / 2)];
        for _ in 0..hold {
            out.write_all(b"FRAME\n").unwrap();
            out.write_all(&y).unwrap();
            out.write_all(&uv).unwrap();
            out.write_all(&uv).unwrap();
        }
    }
}
