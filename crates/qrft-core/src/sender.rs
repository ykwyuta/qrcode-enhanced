//! 送信側: ファイル → フレーム列。

use crate::frame::{FLAG_DEFLATE, Frame, FrameKind, Header};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct SenderOptions {
    /// データフレーム 1 枚あたりのペイロードサイズ (バイト)。
    pub chunk_size: usize,
    /// Deflate 圧縮を試みるか (小さくならない場合は自動的に無圧縮)。
    pub compress: bool,
    /// セッション ID に混ぜる乱数。同じファイルを再送しても別セッションにしたい場合に使う。
    pub nonce: u32,
}

impl Default for SenderOptions {
    fn default() -> Self {
        SenderOptions { chunk_size: crate::DEFAULT_CHUNK_SIZE, compress: true, nonce: 0 }
    }
}

/// 送信するファイルをフレーム列に変換したもの。
#[derive(Debug, Clone)]
pub struct Sender {
    pub header: Header,
    pub session: u32,
    frames: Vec<Vec<u8>>,
}

impl Sender {
    pub fn new(name: &str, mime: &str, data: &[u8], opts: &SenderOptions) -> Sender {
        let chunk_size = opts.chunk_size.clamp(32, 2800);
        let sha256: [u8; 32] = Sha256::digest(data).into();

        let mut flags = 0u8;
        let packed = if opts.compress {
            let c = miniz_oxide::deflate::compress_to_vec(data, 9);
            if c.len() < data.len() {
                flags |= FLAG_DEFLATE;
                c
            } else {
                data.to_vec()
            }
        } else {
            data.to_vec()
        };

        let header = Header {
            flags,
            original_size: data.len() as u64,
            packed_size: packed.len() as u64,
            sha256,
            name: if name.is_empty() { "file.bin".into() } else { name.to_string() },
            mime: if mime.is_empty() { crate::mime::guess_mime(name).to_string() } else { mime.to_string() },
        };

        let mut h = Sha256::new();
        h.update(sha256);
        h.update(header.name.as_bytes());
        h.update(opts.nonce.to_le_bytes());
        let hd: [u8; 32] = h.finalize().into();
        let session = u32::from_le_bytes(hd[0..4].try_into().unwrap());

        let chunks: Vec<&[u8]> = packed.chunks(chunk_size).collect();
        let total = 1 + chunks.len() as u32;
        let mut frames = Vec::with_capacity(total as usize);
        frames.push(Frame { kind: FrameKind::Header, session, seq: 0, total, payload: header.to_bytes() }.to_bytes());
        for (i, c) in chunks.into_iter().enumerate() {
            frames.push(
                Frame { kind: FrameKind::Data, session, seq: i as u32 + 1, total, payload: c.to_vec() }.to_bytes(),
            );
        }
        Sender { header, session, frames }
    }

    /// ヘッダを含む総フレーム数。
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// `i` 番目 (0 = ヘッダ) のフレームのバイト列。
    pub fn frame(&self, i: usize) -> &[u8] {
        &self.frames[i]
    }

    pub fn frames(&self) -> &[Vec<u8>] {
        &self.frames
    }
}
