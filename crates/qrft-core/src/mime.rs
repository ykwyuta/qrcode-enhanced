//! 拡張子からの簡易 MIME 推定。

pub fn guess_mime(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "txt" | "log" | "md" | "csv" | "tsv" => "text/plain",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// ブラウザ等でプレビュー可能なラスタ画像か。
pub fn is_previewable_image(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp")
}

/// テキストとしてプレビュー可能か。
pub fn is_text(mime: &str) -> bool {
    mime.starts_with("text/") || mime == "application/json" || mime == "application/xml"
}

/// 入力したテキストを送る「メッセージ」の MIME。受信側はファイルではなくテキストとして表示する。
pub const MESSAGE_MIME: &str = "text/plain; charset=utf-8; x-qrft=message";

/// 入力テキスト (メッセージ) として送られたものか。
pub fn is_message(mime: &str) -> bool {
    mime == MESSAGE_MIME
}

/// メッセージ送信時のファイル名 (保存する場合に使う)。`stamp` は例えば "20261205-1030"。
pub fn message_file_name(stamp: &str) -> String {
    if stamp.is_empty() { "message.txt".into() } else { format!("message-{stamp}.txt") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_is_text() {
        assert!(is_message(MESSAGE_MIME));
        assert!(is_text(MESSAGE_MIME));
        assert!(!is_message("text/plain"));
        assert!(!is_previewable_image(MESSAGE_MIME));
    }
}
