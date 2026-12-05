//! `export` で書き出した PNG を読み取り、元のデータに戻ることを確かめる。

use qrft_core::Receiver;
use qrft_core::symbol::Scanner;
use std::process::Command;

fn roundtrip(code: &str, extra: &[&str]) {
    let dir = std::env::temp_dir().join(format!("qrft-cli-test-{code}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("入力.bin");
    let data: Vec<u8> = (0..9000u32).map(|i| (i.wrapping_mul(2654435761) >> 11) as u8).collect();
    std::fs::write(&input, &data).unwrap();
    let out = dir.join("frames");
    let st = Command::new(env!("CARGO_BIN_EXE_qrft-cli"))
        .args(["export", input.to_str().unwrap(), "-o", out.to_str().unwrap(), "--scale", "4", "-c", code])
        .args(extra)
        .status()
        .unwrap();
    assert!(st.success());
    let mut files: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    assert!(files.len() > 2);
    let mut rx = Receiver::new();
    let mut sc = Scanner::new();
    for f in &files {
        let img = image::open(f).unwrap().to_rgb8();
        let codes = sc.scan_rgb(img.width() as usize, img.height() as usize, img.as_raw());
        assert_eq!(codes.len(), 1, "{}", f.display());
        rx.push(&codes[0]).unwrap();
    }
    let file = rx.file().expect("complete");
    assert_eq!(file.name, "入力.bin");
    assert_eq!(file.data, data);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn qr() {
    roundtrip("qr", &["-s", "500"]);
}

#[test]
fn color4() {
    roundtrip("color4", &["-s", "64"]);
}

#[test]
fn color8() {
    roundtrip("color8", &["-s", "48", "-e", "m"]);
}

#[test]
fn text_message() {
    let out = std::env::temp_dir().join(format!("qrft-cli-text-{}", std::process::id()));
    let st = Command::new(env!("CARGO_BIN_EXE_qrft-cli"))
        .args(["export", "--text", "こんにちは", "-o", out.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(st.success());
    let mut rx = Receiver::new();
    let mut sc = Scanner::new();
    let mut files: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    for f in &files {
        let img = image::open(f).unwrap().to_rgb8();
        for c in sc.scan_rgb(img.width() as usize, img.height() as usize, img.as_raw()) {
            rx.push(&c).unwrap();
        }
    }
    let file = rx.file().expect("complete");
    assert!(qrft_core::mime::is_message(&file.mime));
    assert_eq!(file.data, "こんにちは".as_bytes());
    let _ = std::fs::remove_dir_all(&out);
}
