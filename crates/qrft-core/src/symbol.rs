//! QR コードと独自カラーコードを同じように扱うための共通層 (送信側の描画・受信側の読み取り)。

use crate::colorcode::{self, ColorCode, Ecc, ImageView, Palette};
use crate::frame::FRAME_OVERHEAD;
use crate::qr::{self, EcLevel, QrMatrix};

/// コードの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeKind {
    /// 標準 QR コード (白黒・互換性と堅牢性重視)
    Qr,
    /// 独自カラーコード (4 色 = 2 ビット/セル, 8 色 = 3 ビット/セル)
    Color(Palette),
}

/// 送信側の設定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeSpec {
    pub kind: CodeKind,
    /// 誤り訂正の強さ 0=L(低) 1=M 2=Q/High
    pub ecc: u8,
    /// QR: 1 枚あたりのデータ量 (B) / カラー: グリッドサイズ (セル数)
    pub size: usize,
}

impl CodeSpec {
    fn qr_ec(&self) -> EcLevel {
        match self.ecc {
            0 => EcLevel::L,
            1 => EcLevel::M,
            _ => EcLevel::Q,
        }
    }
    fn color_ecc(&self) -> Ecc {
        match self.ecc {
            0 => Ecc::Low,
            1 => Ecc::Medium,
            _ => Ecc::High,
        }
    }

    /// 1 フレームに載せるペイロード (チャンク) の大きさ。
    pub fn chunk_size(&self) -> usize {
        match self.kind {
            CodeKind::Qr => self.size,
            // 名前が長すぎてヘッダフレームが入らない場合は encode がエラーを返す
            CodeKind::Color(p) => {
                colorcode::capacity(self.size, self.color_ecc(), p).saturating_sub(FRAME_OVERHEAD).max(16)
            }
        }
    }

    /// フレームのバイト列をコードに変換する。
    pub fn encode(&self, frame: &[u8]) -> Result<Symbol, String> {
        match self.kind {
            CodeKind::Qr => qr::encode(frame, self.qr_ec()).map(Symbol::Qr),
            CodeKind::Color(p) => colorcode::encode(frame, self.size, self.color_ecc(), p).map(Symbol::Color),
        }
    }

    /// 概要表示用の説明 (最大フレーム長を与える)。
    pub fn describe(&self, max_frame: usize) -> String {
        match self.kind {
            CodeKind::Qr => qr::version_for(max_frame, self.qr_ec())
                .map(|v| format!("QR バージョン {v}"))
                .unwrap_or_else(|| "QR 容量超過".into()),
            CodeKind::Color(p) => format!("{} 色カラー {1}×{1} セル", 1 << p.bits(), self.size),
        }
    }
}

/// 描画できるコード。
#[derive(Debug, Clone)]
pub enum Symbol {
    Qr(QrMatrix),
    Color(ColorCode),
}

/// QR の余白 (モジュール)。
pub const QR_QUIET: usize = 4;

impl Symbol {
    /// 余白込みの一辺のモジュール数。
    pub fn size_with_quiet(&self) -> usize {
        match self {
            Symbol::Qr(m) => m.size_with_quiet(QR_QUIET),
            Symbol::Color(c) => c.size_with_quiet(),
        }
    }

    /// 余白込みで RGBA 画像に描画する。戻り値は (一辺のピクセル数, RGBA)。
    pub fn render_rgba(&self, scale: usize) -> (usize, Vec<u8>) {
        match self {
            Symbol::Qr(m) => m.render_rgba(scale, QR_QUIET),
            Symbol::Color(c) => c.render_rgba(scale),
        }
    }
}

/// カメラ映像から QR / カラーコードの両方を探す読み取り器。
/// 直前に読めた種類を先に試し、見つかればもう一方は省略する。
#[derive(Debug, Default)]
pub struct Scanner {
    prefer_color: bool,
    last: Option<CodeKind>,
    /// 直前に読めたカラーコードのグリッドサイズ (先に試す)
    last_grid: Option<usize>,
}

/// QR を探すときの最大解像度 (rqrr は大きすぎる画像だと遅い)。
const QR_MAX_SIDE: usize = 1000;

impl Scanner {
    pub fn new() -> Scanner {
        Scanner::default()
    }

    /// 直前に読めた種類。
    pub fn last_kind(&self) -> Option<CodeKind> {
        self.last
    }

    /// RGBA (stride = 4w) 画像から読み取ったフレーム列を返す。
    pub fn scan_rgba(&mut self, w: usize, h: usize, rgba: &[u8]) -> Vec<Vec<u8>> {
        self.scan(w, h, rgba, 4)
    }

    /// RGB (stride = 3w) 画像から読み取ったフレーム列を返す。
    pub fn scan_rgb(&mut self, w: usize, h: usize, rgb: &[u8]) -> Vec<Vec<u8>> {
        self.scan(w, h, rgb, 3)
    }

    fn scan(&mut self, w: usize, h: usize, px: &[u8], bpp: usize) -> Vec<Vec<u8>> {
        if w == 0 || h == 0 || px.len() < w * h * bpp {
            return Vec::new();
        }
        let mut found_pal = None;
        let mut color = |px: &[u8]| -> Vec<Vec<u8>> {
            let img = if bpp == 4 { ImageView::rgba(w, h, px) } else { ImageView::rgb(w, h, px) };
            colorcode::decode_hinted(&img, self.last_grid)
                .map(|d| {
                    found_pal = Some((d.palette, d.n));
                    vec![d.data]
                })
                .unwrap_or_default()
        };
        let qr = |px: &[u8]| -> Vec<Vec<u8>> {
            let luma = to_luma(w, h, px, bpp);
            let (lw, lh, l) =
                if bpp == 4 && w.max(h) <= QR_MAX_SIDE { (w, h, luma) } else { downscale(w, h, &luma, QR_MAX_SIDE) };
            qr::decode_luma(lw, lh, &l)
        };
        let (r, is_color) = if self.prefer_color {
            let r = color(px);
            if r.is_empty() { (qr(px), false) } else { (r, true) }
        } else {
            let r = qr(px);
            if r.is_empty() { (color(px), true) } else { (r, false) }
        };
        if !r.is_empty() {
            self.prefer_color = is_color;
            self.last = Some(match found_pal {
                Some((p, n)) if is_color => {
                    self.last_grid = Some(n);
                    CodeKind::Color(p)
                }
                _ => CodeKind::Qr,
            });
        }
        r
    }
}

fn to_luma(w: usize, h: usize, px: &[u8], bpp: usize) -> Vec<u8> {
    (0..w * h)
        .map(|i| {
            let p = &px[i * bpp..];
            ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8
        })
        .collect()
}

fn downscale(w: usize, h: usize, l: &[u8], max_side: usize) -> (usize, usize, Vec<u8>) {
    let f = w.max(h).div_ceil(max_side).max(1);
    if f == 1 {
        return (w, h, l.to_vec());
    }
    let (ow, oh) = (w / f, h / f);
    let mut out = vec![0u8; ow * oh];
    for oy in 0..oh {
        for ox in 0..ow {
            let mut s = 0u32;
            for dy in 0..f {
                for dx in 0..f {
                    s += l[(oy * f + dy) * w + ox * f + dx] as u32;
                }
            }
            out[oy * ow + ox] = (s / (f * f) as u32) as u8;
        }
    }
    (ow, oh, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Receiver, Sender, SenderOptions};

    fn roundtrip(spec: CodeSpec) {
        let data: Vec<u8> = (0..6000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let s = Sender::new(
            "テスト.bin",
            "application/octet-stream",
            &data,
            &SenderOptions { chunk_size: spec.chunk_size(), compress: true, nonce: 7 },
        );
        let mut rx = Receiver::default();
        let mut sc = Scanner::new();
        for i in 0..s.len() {
            let sym = spec.encode(s.frame(i)).unwrap();
            let (n, rgba) = sym.render_rgba(4);
            let got = sc.scan_rgba(n, n, &rgba);
            assert_eq!(got.len(), 1, "frame {i} {:?}", spec.kind);
            rx.push(&got[0]).unwrap();
        }
        assert_eq!(rx.file().unwrap().data, data);
        assert_eq!(sc.last_kind(), Some(spec.kind));
    }

    #[test]
    fn color_roundtrip() {
        roundtrip(CodeSpec { kind: CodeKind::Color(Palette::Eight), ecc: 1, size: 64 });
        roundtrip(CodeSpec { kind: CodeKind::Color(Palette::Four), ecc: 1, size: 64 });
    }

    #[test]
    fn qr_roundtrip() {
        roundtrip(CodeSpec { kind: CodeKind::Qr, ecc: 0, size: 300 });
    }
}
