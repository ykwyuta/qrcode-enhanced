//! 日本語表示のため OS にインストール済みの CJK フォントを読み込む。
//! (フォントを同梱しないことで実行ファイルを小さく保つ)

use egui::{FontData, FontDefinitions, FontFamily};
use std::sync::Arc;

const CANDIDATES: &[(&str, u32)] = &[
    // Windows
    (r"C:\Windows\Fonts\YuGothM.ttc", 0),
    (r"C:\Windows\Fonts\meiryo.ttc", 0),
    (r"C:\Windows\Fonts\BIZ-UDGothicR.ttc", 0),
    (r"C:\Windows\Fonts\msgothic.ttc", 0),
    // macOS
    ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
    ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
    // Linux
    ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
    ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
    ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc", 0),
    ("/usr/share/fonts/truetype/fonts-japanese-gothic.ttf", 0),
    ("/usr/share/fonts/truetype/takao-gothic/TakaoPGothic.ttf", 0),
    ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
];

pub fn install_japanese_font(ctx: &egui::Context) -> bool {
    let windir = std::env::var("WINDIR").ok();
    for (path, index) in CANDIDATES {
        // WINDIR が C: 以外の環境にも対応
        let path = match (&windir, path.strip_prefix(r"C:\Windows")) {
            (Some(w), Some(rest)) => format!("{w}{rest}"),
            _ => path.to_string(),
        };
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let mut data = FontData::from_owned(bytes);
        data.index = *index;
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert("jp".into(), Arc::new(data));
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            // 既定フォントの後ろにフォールバックとして追加 (英数字は既定フォントのまま)
            fonts.families.entry(fam).or_default().push("jp".into());
        }
        ctx.set_fonts(fonts);
        return true;
    }
    false
}
