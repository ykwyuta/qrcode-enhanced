//! QR コードの生成 (qrcode クレート) と読み取り (rqrr クレート)。いずれも Pure Rust。

pub use qrcode::EcLevel;
use qrcode::{Color, QrCode};

/// QR コードのモジュール行列。`true` が暗 (黒) モジュール。
#[derive(Debug, Clone)]
pub struct QrMatrix {
    pub width: usize,
    pub modules: Vec<bool>,
}

impl QrMatrix {
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.width + x]
    }

    /// クワイエットゾーン込みの一辺のモジュール数。
    pub fn size_with_quiet(&self, quiet: usize) -> usize {
        self.width + quiet * 2
    }

    /// RGBA 画像として描画する (`scale` px/モジュール, 周囲に `quiet` モジュールの余白)。
    pub fn render_rgba(&self, scale: usize, quiet: usize) -> (usize, Vec<u8>) {
        let n = self.size_with_quiet(quiet) * scale;
        let mut buf = vec![255u8; n * n * 4];
        for y in 0..self.width {
            for x in 0..self.width {
                if !self.is_dark(x, y) {
                    continue;
                }
                let px0 = (x + quiet) * scale;
                let py0 = (y + quiet) * scale;
                for py in py0..py0 + scale {
                    let row = py * n;
                    for px in px0..px0 + scale {
                        let i = (row + px) * 4;
                        buf[i] = 0;
                        buf[i + 1] = 0;
                        buf[i + 2] = 0;
                    }
                }
            }
        }
        (n, buf)
    }

    /// グレースケール画像として描画する。
    pub fn render_luma(&self, scale: usize, quiet: usize) -> (usize, Vec<u8>) {
        let n = self.size_with_quiet(quiet) * scale;
        let mut buf = vec![255u8; n * n];
        for py in 0..n {
            let my = py / scale;
            for px in 0..n {
                let mx = px / scale;
                if my >= quiet
                    && mx >= quiet
                    && my < quiet + self.width
                    && mx < quiet + self.width
                    && self.is_dark(mx - quiet, my - quiet)
                {
                    buf[py * n + px] = 0;
                }
            }
        }
        (n, buf)
    }
}

/// バイト列を QR コードに変換する。
pub fn encode(data: &[u8], ec: EcLevel) -> Result<QrMatrix, String> {
    let code = QrCode::with_error_correction_level(data, ec).map_err(|e| e.to_string())?;
    let width = code.width();
    let modules = code.to_colors().into_iter().map(|c| c == Color::Dark).collect();
    Ok(QrMatrix { width, modules })
}

/// グレースケール画像 (`w*h` バイト, 0=黒) から QR コードを探して中身のバイト列を返す。
pub fn decode_luma(w: usize, h: usize, luma: &[u8]) -> Vec<Vec<u8>> {
    if w == 0 || h == 0 || luma.len() < w * h {
        return Vec::new();
    }
    let mut img = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| luma[y * w + x]);
    let grids = img.detect_grids();
    let mut out = Vec::with_capacity(grids.len());
    for g in grids {
        let mut buf = Vec::new();
        if g.decode_to(&mut buf).is_ok() {
            out.push(buf);
        }
    }
    out
}

/// RGBA 画像をグレースケールに変換しつつ、長辺が `max_side` 以下になるよう縮小する
/// (面積平均)。戻り値は (幅, 高さ, 輝度)。
pub fn rgba_to_luma_scaled(w: usize, h: usize, rgba: &[u8], max_side: usize) -> (usize, usize, Vec<u8>) {
    let factor = w.max(h).div_ceil(max_side.max(1)).max(1);
    let ow = w / factor;
    let oh = h / factor;
    let mut out = vec![0u8; ow * oh];
    let area = (factor * factor) as u32;
    for oy in 0..oh {
        for ox in 0..ow {
            let mut sum = 0u32;
            for dy in 0..factor {
                let row = (oy * factor + dy) * w;
                for dx in 0..factor {
                    let i = (row + ox * factor + dx) * 4;
                    // ITU-R BT.601 近似 (整数演算)
                    sum += (rgba[i] as u32 * 77 + rgba[i + 1] as u32 * 150 + rgba[i + 2] as u32 * 29) >> 8;
                }
            }
            out[oy * ow + ox] = (sum / area) as u8;
        }
    }
    (ow, oh, out)
}

/// 指定バイト数のフレームが概ね何バージョンの QR になるか (表示用の目安)。
pub fn version_for(len: usize, ec: EcLevel) -> Option<i16> {
    match encode(&vec![0xA5; len], ec) {
        Ok(m) => Some(((m.width - 17) / 4) as i16),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Receiver, Sender, SenderOptions};

    #[test]
    fn qr_binary_roundtrip() {
        let data: Vec<u8> = (0..=255u8).cycle().take(700).collect();
        let m = encode(&data, EcLevel::L).unwrap();
        let (n, luma) = m.render_luma(3, 4);
        let decoded = decode_luma(n, n, &luma);
        assert_eq!(decoded, vec![data]);
    }

    #[test]
    fn end_to_end_through_qr_images() {
        let text = "カメラ経由のファイル転送テスト。".repeat(200);
        let s = Sender::new("t.txt", "text/plain", text.as_bytes(), &SenderOptions::default());
        let mut r = Receiver::new();
        for f in s.frames() {
            let m = encode(f, EcLevel::M).unwrap();
            let (n, rgba) = m.render_rgba(4, 4);
            let (w, h, luma) = rgba_to_luma_scaled(n, n, &rgba, 2000);
            for bytes in decode_luma(w, h, &luma) {
                r.push(&bytes).unwrap();
            }
        }
        assert_eq!(r.file().unwrap().data, text.as_bytes());
    }
}
