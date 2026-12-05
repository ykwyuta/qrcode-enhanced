//! qrft-core: カメラ経由・ネットワーク非経由のファイル転送のためのコアロジック。
//!
//! 流れ:
//! 1. [`Sender`] がファイルを圧縮 (Deflate) し、ヘッダフレーム + データフレーム列に分割する。
//!    各フレームにはセッション ID・連番・総数・CRC32 が埋め込まれる。
//! 2. 各フレームを [`qr::encode`] で QR コード (モジュール行列) に変換して表示する。
//! 3. 受信側は [`qr::decode_luma`] でカメラ画像から QR を読み取り、
//!    [`Receiver::push`] に渡す。`Receiver` は **期待している連番のフレームしか受理しない**。
//! 4. 全フレーム受理後、伸長し SHA-256 を検証してファイルを復元する。

pub mod colorcode;
pub mod frame;
#[cfg(feature = "image")]
pub mod image_opt;
pub mod mime;
pub mod qr;
mod receiver;
pub mod rs;
mod sender;
pub mod symbol;

pub use frame::{Frame, FrameError, FrameKind, Header};
pub use receiver::{PushOutcome, ReceivedFile, Receiver, ReceiverError};
pub use sender::{Sender, SenderOptions};

/// 1 フレームあたりのペイロードサイズのプリセット (バイト)。
pub const CHUNK_PRESETS: &[(usize, &str)] =
    &[(250, "小 (読み取りやすい)"), (500, "中 (標準)"), (900, "大"), (1500, "特大 (高解像度カメラ向け)")];

/// 既定のチャンクサイズ。
pub const DEFAULT_CHUNK_SIZE: usize = 500;

/// 人間向けのバイト数表記。
pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}
