//! QR File Transfer — コマンドライン版 (送信専用)。
//!
//! - `send`   : ファイル / テキストを連続コード (QR・カラーコード) にしてターミナルに表示する
//! - `export` : 連続コードを PNG 画像として書き出す
//!
//! 受信はスマートフォン (Web 版) や Windows 版で行う。

mod send;

use clap::{Args, Parser, Subcommand, ValueEnum};
use qrft_core::colorcode::{self, Palette};
use qrft_core::symbol::{CodeKind, CodeSpec};
use qrft_core::{Sender, SenderOptions, human_size, image_opt, mime};
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "qrft-cli",
    version,
    about = "ファイルやテキストを連続 QR / カラーコードにしてターミナルに表示します (受信はスマートフォンの Web 版などで)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// ファイルまたはテキストを連続コードにしてターミナルに表示する (受信側の合図を見てキーで送る)
    Send {
        #[command(flatten)]
        input: Input,
        #[command(flatten)]
        code: CodeOpts,
        /// 自動送りにする (枚/秒)。省略時は手動送り
        #[arg(long, value_name = "FPS")]
        auto: Option<f32>,
    },
    /// 連続コードを PNG 画像 (frame-0000.png …) として書き出す
    Export {
        #[command(flatten)]
        input: Input,
        #[command(flatten)]
        code: CodeOpts,
        /// 出力先ディレクトリ
        #[arg(short, long, default_value = "qrft-frames")]
        out: PathBuf,
        /// 1 モジュールのピクセル数
        #[arg(long, default_value_t = 8)]
        scale: usize,
    },
}

#[derive(Args)]
struct Input {
    /// 送るファイル (`-` で標準入力)
    #[arg(required_unless_present = "text", conflicts_with = "text")]
    file: Option<PathBuf>,
    /// ファイルの代わりにこのテキストを送る
    #[arg(short, long)]
    text: Option<String>,
    /// ファイルの中身をテキスト (メッセージ) として送る。受信側は保存せず表示する
    #[arg(short, long)]
    message: bool,
    /// 画像を長辺この大きさ (px) に縮小して JPEG で送る
    #[arg(long, value_name = "PX")]
    shrink: Option<u32>,
}

#[derive(Clone, Copy, ValueEnum)]
enum CodeArg {
    /// QR コード (白黒)
    Qr,
    /// カラーコード 4 色 (QR の約 2 倍)
    Color4,
    /// カラーコード 8 色 (QR の約 3 倍)
    Color8,
}

#[derive(Clone, Copy, ValueEnum)]
enum EccArg {
    L,
    M,
    Q,
}

#[derive(Args)]
struct CodeOpts {
    /// コードの種類
    #[arg(short, long, value_enum, default_value_t = CodeArg::Qr)]
    code: CodeArg,
    /// QR: 1 枚あたりのデータ量 (バイト) / カラー: グリッドサイズ (32〜128)。省略時は画面に収まる最大
    #[arg(short, long)]
    size: Option<usize>,
    /// 誤り訂正レベル
    #[arg(short, long, value_enum, default_value_t = EccArg::L)]
    ecc: EccArg,
}

impl CodeOpts {
    fn kind(&self) -> CodeKind {
        match self.code {
            CodeArg::Qr => CodeKind::Qr,
            CodeArg::Color4 => CodeKind::Color(Palette::Four),
            CodeArg::Color8 => CodeKind::Color(Palette::Eight),
        }
    }
    fn ecc(&self) -> u8 {
        match self.ecc {
            EccArg::L => 0,
            EccArg::M => 1,
            EccArg::Q => 2,
        }
    }
    /// サイズ指定を検証して CodeSpec にする (`size` が無ければ `default`)。
    fn spec(&self, default: usize) -> Result<CodeSpec, String> {
        let kind = self.kind();
        let size = self.size.unwrap_or(default);
        match kind {
            CodeKind::Qr if !(16..=2900).contains(&size) => {
                return Err(format!("QR の --size は 16〜2900 バイトで指定してください ({size})"));
            }
            CodeKind::Color(_) if !colorcode::GRID_SIZES.contains(&size) => {
                return Err(format!("カラーコードの --size は {:?} のいずれかです ({size})", colorcode::GRID_SIZES));
            }
            _ => {}
        }
        Ok(CodeSpec { kind, ecc: self.ecc(), size })
    }
}

/// 送信するデータ (名前, MIME, 中身)。
pub struct Payload {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

impl Input {
    fn load(&self) -> Result<Payload, String> {
        let (name, data) = if let Some(t) = &self.text {
            (String::new(), t.clone().into_bytes())
        } else {
            let path = self.file.as_ref().ok_or("送るファイルかテキストを指定してください")?;
            if path.as_os_str() == "-" {
                let mut buf = Vec::new();
                std::io::stdin().read_to_end(&mut buf).map_err(|e| format!("標準入力を読めません: {e}"))?;
                ("stdin.bin".to_string(), buf)
            } else {
                let data = std::fs::read(path).map_err(|e| format!("{} を読めません: {e}", path.display()))?;
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                (name, data)
            }
        };
        if self.text.is_some() || self.message {
            if std::str::from_utf8(&data).is_err() {
                return Err("--message には UTF-8 のテキストを指定してください".into());
            }
            return Ok(Payload { name: mime::message_file_name(&timestamp()), mime: mime::MESSAGE_MIME.into(), data });
        }
        let m = mime::guess_mime(&name).to_string();
        if let Some(px) = self.shrink {
            match image_opt::shrink_image(&name, &data, px, 82) {
                Some(s) => {
                    eprintln!(
                        "画像を縮小: {}×{} / {} → {}",
                        s.width,
                        s.height,
                        human_size(data.len() as u64),
                        human_size(s.data.len() as u64)
                    );
                    return Ok(Payload { name: s.name, mime: s.mime, data: s.data });
                }
                None => eprintln!("画像を縮小できない (または小さくならない) ため元のまま送ります"),
            }
        }
        Ok(Payload { name, mime: m, data })
    }
}

/// Sender を組み立てて概要を表示する。
pub fn build_sender(p: &Payload, spec: CodeSpec) -> Sender {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
        .unwrap_or(0)
        ^ std::process::id().rotate_left(13);
    Sender::new(&p.name, &p.mime, &p.data, &SenderOptions { chunk_size: spec.chunk_size(), compress: true, nonce })
}

pub fn summary(p: &Payload, s: &Sender, spec: CodeSpec) -> String {
    let max_frame = s.frames().iter().map(Vec::len).max().unwrap_or(0);
    let what = if mime::is_message(&p.mime) { "テキスト".to_string() } else { p.name.clone() };
    format!(
        "{what}: {} → {}{} → コード {} 枚 ({})",
        human_size(p.data.len() as u64),
        if s.header.is_deflated() { "圧縮後 " } else { "" },
        human_size(s.header.packed_size),
        s.len(),
        spec.describe(max_frame)
    )
}

/// UTC の "YYYYMMDD-HHMMSS"。
fn timestamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::Send { input, code, auto } => {
            let p = input.load()?;
            send::run(&p, &code, auto)
        }
        Cmd::Export { input, code, out, scale } => {
            let p = input.load()?;
            let default = match code.kind() {
                CodeKind::Qr => qrft_core::DEFAULT_CHUNK_SIZE,
                CodeKind::Color(_) => colorcode::DEFAULT_GRID,
            };
            let spec = code.spec(default)?;
            let s = build_sender(&p, spec);
            eprintln!("{}", summary(&p, &s, spec));
            std::fs::create_dir_all(&out).map_err(|e| format!("{} を作れません: {e}", out.display()))?;
            for i in 0..s.len() {
                let sym = spec.encode(s.frame(i))?;
                let (n, rgba) = sym.render_rgba(scale.max(1));
                let path = out.join(format!("frame-{i:04}.png"));
                image::save_buffer(&path, &rgba, n as u32, n as u32, image::ColorType::Rgba8)
                    .map_err(|e| format!("{} を書けません: {e}", path.display()))?;
            }
            eprintln!("{} 枚を {} に書き出しました", s.len(), out.display());
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("エラー: {e}");
            ExitCode::FAILURE
        }
    }
}
