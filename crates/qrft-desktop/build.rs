//! Windows 向けビルドで、exe にアイコンとバージョン情報を埋め込む。

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico")
        .set("ProductName", "QR File Transfer")
        .set("FileDescription", "QR File Transfer")
        .set("LegalCopyright", "GPL-3.0-or-later");
    if let Err(e) = res.compile() {
        // Windows 上 (CI を含む) では必ず埋め込む。Linux からのクロスビルドでリソースコンパイラが無い場合は警告のみ
        if cfg!(windows) {
            panic!("アイコンを埋め込めませんでした: {e}");
        }
        println!("cargo:warning=exe にアイコンを埋め込めませんでした (リソースコンパイラが見つかりません): {e}");
    }
}
