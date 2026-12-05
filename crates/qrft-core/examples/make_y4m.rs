//! 送信 QR 列を Y4M 動画に書き出すテスト用ツール。
//! Chromium の偽カメラ (--use-file-for-fake-video-capture) に渡して受信側を自動テストできる。
//!
//!   cargo run -p qrft-core --example make_y4m -- <入力ファイル> <出力.y4m> [chunk] [繰り返し] [message]
//!   第 5 引数に `message` を指定すると、入力をテキストメッセージとして送る。
//!   chunk に `c64` (4 色) / `c8-64` (8 色) のように書くと、グリッド 64 のカラーコードで出力する。

use qrft_core::colorcode::Palette;
use qrft_core::symbol::{CodeKind, CodeSpec};
use qrft_core::{Sender, SenderOptions};
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: make_y4m <input> <output.y4m> [chunk] [hold-frames] [message]");
        std::process::exit(2);
    }
    let data = std::fs::read(&args[1]).expect("read input");
    let spec = match args.get(3) {
        // c64 / c4-64 = 4 色, c8-64 = 8 色
        Some(s) if s.starts_with('c') => {
            let (pal, n) = match s.split_once('-') {
                Some(("c8", n)) => (Palette::Eight, n),
                Some((_, n)) => (Palette::Four, n),
                None => (Palette::Four, &s[1..]),
            };
            CodeSpec { kind: CodeKind::Color(pal), ecc: 1, size: n.parse().unwrap() }
        }
        s => CodeSpec {
            kind: CodeKind::Qr,
            ecc: 0,
            size: s.and_then(|s| s.parse().ok()).unwrap_or(qrft_core::DEFAULT_CHUNK_SIZE),
        },
    };
    let hold: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(3);
    let name = std::path::Path::new(&args[1]).file_name().unwrap().to_string_lossy();
    let as_message = args.get(5).is_some_and(|s| s == "message");
    let (name, mime) = if as_message {
        (qrft_core::mime::message_file_name("").into(), qrft_core::mime::MESSAGE_MIME)
    } else {
        (name, "")
    };
    let sender =
        Sender::new(&name, mime, &data, &SenderOptions { chunk_size: spec.chunk_size(), ..Default::default() });
    eprintln!("{} frames", sender.len());

    let (w, h) = (1280usize, 720usize);
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2]).expect("create output"));
    writeln!(out, "YUV4MPEG2 W{w} H{h} F30:1 Ip A1:1 C420jpeg").unwrap();
    for f in sender.frames() {
        let m = spec.encode(f).unwrap();
        let modules = m.size_with_quiet();
        let scale = (h * 9 / 10) / modules;
        let (n, rgba) = m.render_rgba(scale);
        // 暗い背景 (画面の外枠を模擬) に貼り付け、少し暗く・色かぶりさせる
        let mut rgb = vec![40u8; w * h * 3];
        let (ox, oy) = ((w - n) / 2, (h - n) / 2);
        for r in 0..n {
            for c in 0..n {
                let s = &rgba[(r * n + c) * 4..];
                let d = &mut rgb[((oy + r) * w + ox + c) * 3..];
                d[0] = (s[0] as u32 * 85 / 100 + 20) as u8;
                d[1] = (s[1] as u32 * 80 / 100 + 25) as u8;
                d[2] = (s[2] as u32 * 70 / 100 + 30) as u8;
            }
        }
        // RGB → YUV 4:2:0 (JPEG フルレンジ)
        let px = |x: usize, y: usize| {
            let p = &rgb[(y * w + x) * 3..];
            (p[0] as f32, p[1] as f32, p[2] as f32)
        };
        let mut yp = vec![0u8; w * h];
        for yy in 0..h {
            for xx in 0..w {
                let (r, g, b) = px(xx, yy);
                yp[yy * w + xx] = (0.299 * r + 0.587 * g + 0.114 * b).round() as u8;
            }
        }
        let (cw, ch) = (w / 2, h / 2);
        let mut up = vec![0u8; cw * ch];
        let mut vp = vec![0u8; cw * ch];
        for cy in 0..ch {
            for cx in 0..cw {
                let (mut r, mut g, mut b) = (0.0, 0.0, 0.0);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = px(cx * 2 + dx, cy * 2 + dy);
                    r += p.0 / 4.0;
                    g += p.1 / 4.0;
                    b += p.2 / 4.0;
                }
                up[cy * cw + cx] = (128.0 - 0.168736 * r - 0.331264 * g + 0.5 * b).round().clamp(0.0, 255.0) as u8;
                vp[cy * cw + cx] = (128.0 + 0.5 * r - 0.418688 * g - 0.081312 * b).round().clamp(0.0, 255.0) as u8;
            }
        }
        for _ in 0..hold {
            out.write_all(b"FRAME\n").unwrap();
            out.write_all(&yp).unwrap();
            out.write_all(&up).unwrap();
            out.write_all(&vp).unwrap();
        }
    }
}
