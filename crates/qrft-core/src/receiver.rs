//! 受信側: フレームを **正しい順番でのみ** 受理し、ファイルを復元する。

use crate::frame::{Frame, FrameError, FrameKind, Header};
use sha2::{Digest, Sha256};
use std::fmt;

/// 受け付ける最大ファイルサイズ (伸長後)。
pub const MAX_FILE_SIZE: u64 = 1 << 30;

#[derive(Debug, Clone)]
pub struct ReceivedFile {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    /// ヘッダフレームを受理し、新しい転送を開始した。
    Started { session: u32, total: u32 },
    /// データフレーム `seq` を受理した。
    Accepted { seq: u32, total: u32 },
    /// すべて受理し、ファイルの復元と検証に成功した。`Receiver::file()` で取得できる。
    Completed,
    /// 既に受理済みのフレーム。
    Duplicate { seq: u32 },
    /// 順番が違うため無視した。
    OutOfOrder { expected: u32, got: u32 },
    /// 別の転送 (セッション) のフレームなので無視した。
    OtherSession,
    /// 既に完了している。
    AlreadyComplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiverError {
    Frame(FrameError),
    TooLarge(u64),
    Decompress,
    SizeMismatch,
    HashMismatch,
}

impl fmt::Display for ReceiverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReceiverError::Frame(e) => write!(f, "{e}"),
            ReceiverError::TooLarge(n) => write!(f, "ファイルが大きすぎます ({})", crate::human_size(*n)),
            ReceiverError::Decompress => write!(f, "伸長に失敗しました"),
            ReceiverError::SizeMismatch => write!(f, "サイズが一致しません"),
            ReceiverError::HashMismatch => write!(f, "SHA-256 が一致しません"),
        }
    }
}

impl std::error::Error for ReceiverError {}

impl From<FrameError> for ReceiverError {
    fn from(e: FrameError) -> Self {
        ReceiverError::Frame(e)
    }
}

#[derive(Debug, Default)]
pub struct Receiver {
    session: Option<u32>,
    header: Option<Header>,
    total: u32,
    /// 次に受理する連番。0 = ヘッダ待ち。
    expected: u32,
    packed: Vec<u8>,
    file: Option<ReceivedFile>,
}

impl Receiver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn header(&self) -> Option<&Header> {
        self.header.as_ref()
    }

    /// 次に必要な連番 (0 = ヘッダ)。
    pub fn expected(&self) -> u32 {
        self.expected
    }

    /// ヘッダを含む総フレーム数 (未開始なら 0)。
    pub fn total(&self) -> u32 {
        self.total
    }

    /// 受理済みフレーム数 (ヘッダ含む)。
    pub fn received(&self) -> u32 {
        if self.file.is_some() { self.total } else { self.expected }
    }

    /// 進捗 0.0..=1.0
    pub fn progress(&self) -> f32 {
        if self.total == 0 { 0.0 } else { self.received() as f32 / self.total as f32 }
    }

    pub fn is_complete(&self) -> bool {
        self.file.is_some()
    }

    pub fn file(&self) -> Option<&ReceivedFile> {
        self.file.as_ref()
    }

    pub fn take_file(&mut self) -> Option<ReceivedFile> {
        self.file.take()
    }

    /// QR コードから読み取ったバイト列を渡す。
    pub fn push(&mut self, bytes: &[u8]) -> Result<PushOutcome, ReceiverError> {
        let frame = Frame::parse(bytes)?;

        if self.file.is_some() {
            return Ok(if Some(frame.session) == self.session {
                PushOutcome::AlreadyComplete
            } else {
                PushOutcome::OtherSession
            });
        }

        if Some(frame.session) != self.session {
            // ヘッダしか受理していない (またはまだ何も受理していない) なら、
            // 新しいセッションのヘッダで乗り換える。進行中の転送は保護する。
            let can_switch = self.expected <= 1;
            if frame.kind == FrameKind::Header && can_switch {
                return self.start(frame);
            }
            return Ok(if self.session.is_none() {
                PushOutcome::OutOfOrder { expected: 0, got: frame.seq }
            } else {
                PushOutcome::OtherSession
            });
        }

        if frame.total != self.total {
            return Err(FrameError::Inconsistent("総フレーム数が一致しません").into());
        }
        if frame.seq < self.expected {
            return Ok(PushOutcome::Duplicate { seq: frame.seq });
        }
        if frame.seq > self.expected {
            return Ok(PushOutcome::OutOfOrder { expected: self.expected, got: frame.seq });
        }

        let header = self.header.as_ref().expect("header present");
        if self.packed.len() as u64 + frame.payload.len() as u64 > header.packed_size {
            let e = FrameError::Inconsistent("データがヘッダのサイズを超えています");
            self.reset();
            return Err(e.into());
        }
        self.packed.extend_from_slice(&frame.payload);
        self.expected += 1;

        if self.expected == self.total {
            match self.finish() {
                Ok(()) => Ok(PushOutcome::Completed),
                Err(e) => {
                    self.reset();
                    Err(e)
                }
            }
        } else {
            Ok(PushOutcome::Accepted { seq: frame.seq, total: self.total })
        }
    }

    fn start(&mut self, frame: Frame) -> Result<PushOutcome, ReceiverError> {
        let header = Header::parse(&frame.payload)?;
        if header.original_size > MAX_FILE_SIZE || header.packed_size > MAX_FILE_SIZE {
            return Err(ReceiverError::TooLarge(header.original_size));
        }
        self.reset();
        self.session = Some(frame.session);
        self.total = frame.total;
        self.expected = 1;
        self.packed = Vec::with_capacity(header.packed_size as usize);
        self.header = Some(header);
        if self.total == 1 {
            // 空ファイル
            self.finish()?;
            return Ok(PushOutcome::Completed);
        }
        Ok(PushOutcome::Started { session: frame.session, total: frame.total })
    }

    fn finish(&mut self) -> Result<(), ReceiverError> {
        let header = self.header.as_ref().expect("header present");
        if self.packed.len() as u64 != header.packed_size {
            return Err(ReceiverError::SizeMismatch);
        }
        let packed = std::mem::take(&mut self.packed);
        let data = if header.is_deflated() {
            miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, header.original_size as usize)
                .map_err(|_| ReceiverError::Decompress)?
        } else {
            packed
        };
        if data.len() as u64 != header.original_size {
            return Err(ReceiverError::SizeMismatch);
        }
        let digest: [u8; 32] = Sha256::digest(&data).into();
        if digest != header.sha256 {
            return Err(ReceiverError::HashMismatch);
        }
        self.file = Some(ReceivedFile { name: header.name.clone(), mime: header.mime.clone(), data });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Sender, SenderOptions};

    fn sample() -> Vec<u8> {
        (0..20_000u32).flat_map(|i| (i % 251).to_le_bytes()).collect()
    }

    #[test]
    fn in_order_roundtrip() {
        let data = sample();
        let s = Sender::new("a.bin", "", &data, &SenderOptions::default());
        let mut r = Receiver::new();
        for f in s.frames() {
            r.push(f).unwrap();
        }
        let file = r.file().unwrap();
        assert_eq!(file.data, data);
        assert_eq!(file.name, "a.bin");
    }

    #[test]
    fn only_in_order_frames_are_accepted() {
        let data = sample();
        let s = Sender::new("a.bin", "", &data, &SenderOptions { chunk_size: 200, ..Default::default() });
        assert!(s.len() > 4);
        let mut r = Receiver::new();
        // ヘッダ前のデータフレームは拒否
        assert_eq!(r.push(s.frame(2)).unwrap(), PushOutcome::OutOfOrder { expected: 0, got: 2 });
        assert!(matches!(r.push(s.frame(0)).unwrap(), PushOutcome::Started { .. }));
        // 飛ばした連番は拒否
        assert_eq!(r.push(s.frame(3)).unwrap(), PushOutcome::OutOfOrder { expected: 1, got: 3 });
        assert_eq!(r.push(s.frame(1)).unwrap(), PushOutcome::Accepted { seq: 1, total: s.len() as u32 });
        assert_eq!(r.push(s.frame(1)).unwrap(), PushOutcome::Duplicate { seq: 1 });
        // 送信側がループ表示している想定: 何周しても最後には揃う
        for _ in 0..3 {
            for (i, f) in s.frames().iter().enumerate().rev() {
                if i % 2 == 0 {
                    let _ = r.push(f).unwrap();
                }
            }
            for f in s.frames() {
                let _ = r.push(f).unwrap();
            }
        }
        assert_eq!(r.file().unwrap().data, data);
    }

    #[test]
    fn other_session_is_ignored_mid_transfer() {
        let a = Sender::new("a.bin", "", &sample(), &SenderOptions { chunk_size: 200, ..Default::default() });
        let b = Sender::new("b.bin", "", b"hello", &SenderOptions::default());
        let mut r = Receiver::new();
        r.push(a.frame(0)).unwrap();
        // ヘッダのみなら乗り換え可能
        assert!(matches!(r.push(b.frame(0)).unwrap(), PushOutcome::Started { .. }));
        r.push(a.frame(0)).unwrap();
        r.push(a.frame(1)).unwrap();
        assert_eq!(r.push(b.frame(0)).unwrap(), PushOutcome::OtherSession);
    }

    #[test]
    fn empty_and_incompressible() {
        let s = Sender::new("empty.txt", "", b"", &SenderOptions::default());
        let mut r = Receiver::new();
        assert_eq!(r.push(s.frame(0)).unwrap(), PushOutcome::Completed);
        assert!(r.file().unwrap().data.is_empty());

        // 圧縮できないデータ
        let mut x = 0x1234_5678u32;
        let noise: Vec<u8> = (0..5000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let s = Sender::new("n.bin", "", &noise, &SenderOptions::default());
        assert!(!s.header.is_deflated());
        let mut r = Receiver::new();
        for f in s.frames() {
            r.push(f).unwrap();
        }
        assert_eq!(r.file().unwrap().data, noise);
    }
}
