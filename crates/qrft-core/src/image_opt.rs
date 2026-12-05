//! 送信前の画像縮小 (任意)。写真など大きな画像のフレーム数を大幅に削減する。

use image::{DynamicImage, ImageDecoder, ImageReader, imageops::FilterType};
use std::io::Cursor;

pub struct ShrunkImage {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 対応する画像なら長辺を `max_side` 以下に縮小し JPEG (品質 `quality`) で再エンコードする。
/// 結果が元より小さくならない場合や、対応外の形式の場合は `None`。
pub fn shrink_image(name: &str, data: &[u8], max_side: u32, quality: u8) -> Option<ShrunkImage> {
    let mime = crate::mime::guess_mime(name);
    // アニメーション GIF を壊さないよう GIF は対象外
    if !matches!(mime, "image/png" | "image/jpeg" | "image/webp" | "image/bmp") {
        return None;
    }
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    if img.width().max(img.height()) > max_side {
        img = img.resize(max_side, max_side, FilterType::Triangle);
    }
    // 透過は白背景で合成
    let rgba = img.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (d, s) in rgb.pixels_mut().zip(rgba.pixels()) {
        let a = s[3] as u32;
        for c in 0..3 {
            d[c] = ((s[c] as u32 * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(10, 100));
    enc.encode_image(&rgb).ok()?;
    if out.len() >= data.len() {
        return None;
    }
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
    Some(ShrunkImage {
        name: format!("{stem}.jpg"),
        mime: "image/jpeg".into(),
        data: out,
        width: rgb.width(),
        height: rgb.height(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinks_large_png() {
        let mut seed = 1u32;
        let img = image::RgbImage::from_fn(1600, 1200, |x, y| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            image::Rgb([(x % 256) as u8, (y % 256) as u8, (seed >> 24) as u8])
        });
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img).write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let s = shrink_image("photo.png", &png, 800, 70).unwrap();
        assert_eq!(s.name, "photo.jpg");
        assert_eq!((s.width, s.height), (800, 600));
        assert!(s.data.len() < png.len());
    }
}
