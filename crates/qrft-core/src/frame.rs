//! フレームのバイナリ形式。
//!
//! ```text
//! offset size  内容
//! 0      2     マジック "QF"
//! 2      1     バージョン (=1)
//! 3      1     種別 0=ヘッダ, 1=データ
//! 4      4     セッション ID (u32 LE)
//! 8      4     連番 seq (u32 LE)  ヘッダ=0, データ=1..=total-1
//! 12     4     総フレーム数 total (u32 LE, ヘッダ含む)
//! 16     n     ペイロード
//! 16+n   4     CRC32 (先頭からペイロード末尾まで)
//! ```
//!
//! ヘッダフレームのペイロード:
//! ```text
//! flags u8 (bit0: deflate 圧縮)
//! original_size u64 LE
//! packed_size   u64 LE
//! sha256        [u8; 32]  (元ファイル)
//! name_len u16 LE, name (UTF-8)
//! mime_len u16 LE, mime (UTF-8)
//! ```

use std::fmt;

pub const MAGIC: [u8; 2] = *b"QF";
pub const VERSION: u8 = 1;
pub const FRAME_OVERHEAD: usize = 16 + 4;
pub const FLAG_DEFLATE: u8 = 0b0000_0001;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Header = 0,
    Data = 1,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub session: u32,
    pub seq: u32,
    pub total: u32,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u8),
    BadKind(u8),
    CrcMismatch,
    Inconsistent(&'static str),
    BadHeader(&'static str),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::TooShort => write!(f, "フレームが短すぎます"),
            FrameError::BadMagic => write!(f, "このアプリの QR コードではありません"),
            FrameError::UnsupportedVersion(v) => write!(f, "未対応のバージョンです: {v}"),
            FrameError::BadKind(k) => write!(f, "不明なフレーム種別: {k}"),
            FrameError::CrcMismatch => write!(f, "CRC が一致しません"),
            FrameError::Inconsistent(s) => write!(f, "フレームが不整合です: {s}"),
            FrameError::BadHeader(s) => write!(f, "ヘッダが不正です: {s}"),
        }
    }
}

impl std::error::Error for FrameError {}

impl Frame {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FRAME_OVERHEAD + self.payload.len());
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(self.kind as u8);
        out.extend_from_slice(&self.session.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&self.total.to_le_bytes());
        out.extend_from_slice(&self.payload);
        let crc = crc32fast::hash(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    pub fn parse(bytes: &[u8]) -> Result<Frame, FrameError> {
        if bytes.len() < FRAME_OVERHEAD {
            return Err(FrameError::TooShort);
        }
        if bytes[0..2] != MAGIC {
            return Err(FrameError::BadMagic);
        }
        if bytes[2] != VERSION {
            return Err(FrameError::UnsupportedVersion(bytes[2]));
        }
        let (body, crc_bytes) = bytes.split_at(bytes.len() - 4);
        let crc = u32::from_le_bytes(crc_bytes.try_into().unwrap());
        if crc32fast::hash(body) != crc {
            return Err(FrameError::CrcMismatch);
        }
        let kind = match bytes[3] {
            0 => FrameKind::Header,
            1 => FrameKind::Data,
            k => return Err(FrameError::BadKind(k)),
        };
        let rd = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let frame = Frame { kind, session: rd(4), seq: rd(8), total: rd(12), payload: body[16..].to_vec() };
        if frame.total == 0 || frame.seq >= frame.total {
            return Err(FrameError::Inconsistent("連番が総数を超えています"));
        }
        match (frame.kind, frame.seq) {
            (FrameKind::Header, 0) => {}
            (FrameKind::Header, _) => return Err(FrameError::Inconsistent("ヘッダの連番が 0 ではありません")),
            (FrameKind::Data, 0) => return Err(FrameError::Inconsistent("データの連番が 0 です")),
            _ => {}
        }
        Ok(frame)
    }
}

/// ファイルのメタデータ (ヘッダフレームのペイロード)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub flags: u8,
    pub original_size: u64,
    pub packed_size: u64,
    pub sha256: [u8; 32],
    pub name: String,
    pub mime: String,
}

impl Header {
    pub fn is_deflated(&self) -> bool {
        self.flags & FLAG_DEFLATE != 0
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let name = truncate_utf8(&self.name, 512);
        let mime = truncate_utf8(&self.mime, 128);
        let mut out = Vec::with_capacity(1 + 8 + 8 + 32 + 4 + name.len() + mime.len());
        out.push(self.flags);
        out.extend_from_slice(&self.original_size.to_le_bytes());
        out.extend_from_slice(&self.packed_size.to_le_bytes());
        out.extend_from_slice(&self.sha256);
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&(mime.len() as u16).to_le_bytes());
        out.extend_from_slice(mime.as_bytes());
        out
    }

    pub fn parse(p: &[u8]) -> Result<Header, FrameError> {
        let mut r = Reader { buf: p, pos: 0 };
        let flags = r.u8()?;
        let original_size = u64::from_le_bytes(r.take(8)?.try_into().unwrap());
        let packed_size = u64::from_le_bytes(r.take(8)?.try_into().unwrap());
        let sha256: [u8; 32] = r.take(32)?.try_into().unwrap();
        let nlen = r.u16()? as usize;
        let name = String::from_utf8(r.take(nlen)?.to_vec())
            .map_err(|_| FrameError::BadHeader("ファイル名が UTF-8 ではありません"))?;
        let mlen = r.u16()? as usize;
        let mime = String::from_utf8(r.take(mlen)?.to_vec())
            .map_err(|_| FrameError::BadHeader("MIME が UTF-8 ではありません"))?;
        Ok(Header { flags, original_size, packed_size, sha256, name, mime })
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], FrameError> {
        if self.pos + n > self.buf.len() {
            return Err(FrameError::BadHeader("長さが足りません"));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, FrameError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, FrameError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
}

fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip() {
        let f = Frame { kind: FrameKind::Data, session: 7, seq: 3, total: 9, payload: vec![1, 2, 3] };
        assert_eq!(Frame::parse(&f.to_bytes()).unwrap(), f);
    }

    #[test]
    fn crc_detects_corruption() {
        let f = Frame { kind: FrameKind::Data, session: 7, seq: 3, total: 9, payload: vec![1, 2, 3] };
        let mut b = f.to_bytes();
        b[17] ^= 0xff;
        assert_eq!(Frame::parse(&b), Err(FrameError::CrcMismatch));
    }

    #[test]
    fn header_roundtrip() {
        let h = Header {
            flags: FLAG_DEFLATE,
            original_size: 1234,
            packed_size: 99,
            sha256: [5; 32],
            name: "写真.jpg".into(),
            mime: "image/jpeg".into(),
        };
        assert_eq!(Header::parse(&h.to_bytes()).unwrap(), h);
    }
}
