//! 受信モード: スマートフォンのカメラで連続 QR を読み取り、ファイルを復元する。

use crate::dom::{self, el, on, set_html, set_text, show};
use crate::platform;
use js_sys::{Object, Reflect};
use qrft_core::symbol::Scanner;
use qrft_core::{PushOutcome, Receiver, human_size, mime};
use std::cell::RefCell;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    CanvasRenderingContext2d, HtmlButtonElement, HtmlCanvasElement, HtmlElement, HtmlImageElement, HtmlVideoElement,
    MediaStream, MediaStreamTrack,
};

/// 解析に使う正方形領域の最大辺 (px)。大きいほど細かい QR を読めるが遅くなる。
const ANALYZE_MAX: u32 = 1000;

#[derive(Default)]
struct State {
    receiver: Receiver,
    scanner: Scanner,
    stream: Option<MediaStream>,
    scanning: bool,
    starting: bool,
    user_facing: bool,
    torch: bool,
    wake: Option<JsValue>,
    result_url: Option<String>,
    result_file: Option<web_sys::File>,
    // 統計
    stat_t0: f64,
    stat_frames: u32,
    stat_decode_ms: f64,
    last_other_toast: f64,
    flash_timer: i32,
    /// 最後に表示した合図 (同じ表示の繰り返し更新を避ける)
    banner_key: String,
    sound_off: bool,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
    static RAF: RefCell<Option<Closure<dyn FnMut(f64)>>> = const { RefCell::new(None) };
    static CTX: RefCell<Option<CanvasRenderingContext2d>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

pub fn init() {
    RAF.with(|r| *r.borrow_mut() = Some(Closure::<dyn FnMut(f64)>::new(|_t: f64| scan_tick())));

    // 解析用キャンバス (頻繁な読み出し向けに最適化)
    let canvas: HtmlCanvasElement = el("work-canvas");
    let opts = Object::new();
    let _ = Reflect::set(&opts, &"willReadFrequently".into(), &JsValue::TRUE);
    let ctx = canvas
        .get_context_with_context_options("2d", &opts)
        .ok()
        .flatten()
        .map(|c| c.unchecked_into::<CanvasRenderingContext2d>());
    CTX.with(|c| *c.borrow_mut() = ctx);

    on("cam-start", "click", |_| {
        platform::unlock_audio();
        spawn_local(start_camera());
    });
    on("sound-btn", "click", |_| {
        let off = with(|s| {
            s.sound_off = !s.sound_off;
            s.sound_off
        });
        set_text("sound-btn", if off { "🔇 音: OFF" } else { "🔊 音: ON" });
        if !off {
            platform::unlock_audio();
            platform::beep(880.0, 80.0);
        }
    });
    on("cam-stop", "click", |_| stop_camera());
    on("cam-switch", "click", |_| {
        with(|s| s.user_facing = !s.user_facing);
        stop_camera();
        spawn_local(start_camera());
    });
    on("torch-btn", "click", |_| toggle_torch());
    on("recv-reset", "click", |_| {
        reset();
        dom::toast("受信状態をリセットしました", false);
    });
    on("again-btn", "click", |_| {
        platform::unlock_audio();
        reset();
        spawn_local(start_camera());
    });
    on("save-btn", "click", |_| save());
    on("copy-btn", "click", |_| {
        let Some(text) = with(|s| s.receiver.file().map(|f| String::from_utf8_lossy(&f.data).into_owned())) else {
            return;
        };
        spawn_local(async move {
            if platform::copy_text(&text).await {
                platform::vibrate(&[20]);
                dom::toast("コピーしました", false);
            } else {
                dom::toast("コピーできませんでした。テキストを長押しして選択してください", true);
            }
        });
    });
    on("share-btn", "click", |_| share());

    update_status("カメラを起動してください", None);
}

fn reset() {
    with(|s| {
        s.receiver.reset();
        if let Some(u) = s.result_url.take() {
            let _ = web_sys::Url::revoke_object_url(&u);
        }
        s.result_file = None;
    });
    show("result", false);
    show("scanner", true);
    show("preview-img", false);
    show("preview-text", false);
    update_progress();
    with(|s| s.banner_key.clear());
    show_waiting_banner();
    update_status(
        if with(|s| s.scanning) {
            "QR コードを枠に入れてください"
        } else {
            "カメラを起動してください"
        },
        None,
    );
}

async fn start_camera() {
    if with(|s| s.scanning || s.starting) {
        return;
    }
    with(|s| s.starting = true);
    update_status("カメラを起動しています…", None);

    let result = open_stream().await;
    with(|s| s.starting = false);
    let stream = match result {
        Ok(s) => s,
        Err(msg) => {
            update_status("カメラを起動できません", Some("err"));
            dom::toast(&msg, true);
            return;
        }
    };

    let video: HtmlVideoElement = el("video");
    video.set_src_object(Some(&stream));
    let _ = video.set_attribute("playsinline", "");
    if let Ok(p) = video.play() {
        let _ = JsFuture::from(p).await;
    }

    // 連続オートフォーカスを要求 (対応端末のみ)
    if let Some(track) = video_track(&stream) {
        let adv = Object::new();
        let _ = Reflect::set(&adv, &"focusMode".into(), &"continuous".into());
        let c = Object::new();
        let _ = Reflect::set(&c, &"advanced".into(), &js_sys::Array::of1(&adv));
        if let Ok(p) = platform::call(&track, "applyConstraints", &[c.into()])
            && let Ok(p) = p.dyn_into::<js_sys::Promise>()
        {
            let _ = JsFuture::from(p).await;
        }
        let caps = platform::call(&track, "getCapabilities", &[]).ok();
        let has_torch = caps.as_ref().and_then(|c| platform::get_prop(c, "torch")).is_some_and(|v| v.is_truthy());
        show("torch-btn", has_torch);
    }

    with(|s| {
        s.stream = Some(stream);
        s.scanning = true;
        s.torch = false;
        s.stat_t0 = dom::now_ms();
        s.stat_frames = 0;
    });
    el::<HtmlElement>("torch-btn").class_list().remove_1("on").ok();
    show("cam-placeholder", false);
    show("cam-stop", true);
    show("cam-switch", true);
    spawn_local(async {
        let w = platform::request_wake_lock().await;
        with(|s| s.wake = w);
    });
    let waiting = with(|s| s.receiver.total() == 0);
    update_status(if waiting { "QR コードを枠に入れてください" } else { "続きを読み取っています" }, None);
    with(|s| s.banner_key.clear());
    show_waiting_banner();
    request_frame();
}

async fn open_stream() -> Result<MediaStream, String> {
    let nav = dom::window().navigator();
    let devices = nav
        .media_devices()
        .map_err(|_| "このブラウザはカメラに対応していません (HTTPS で開いているか確認してください)".to_string())?;
    let user = with(|s| s.user_facing);

    let ideal = |v: JsValue| {
        let o = Object::new();
        let _ = Reflect::set(&o, &"ideal".into(), &v);
        o
    };
    let video = Object::new();
    let _ = Reflect::set(&video, &"facingMode".into(), &ideal(if user { "user" } else { "environment" }.into()));
    let _ = Reflect::set(&video, &"width".into(), &ideal(1920.into()));
    let _ = Reflect::set(&video, &"height".into(), &ideal(1080.into()));
    let _ = Reflect::set(&video, &"frameRate".into(), &ideal(30.into()));
    let constraints = web_sys::MediaStreamConstraints::new();
    constraints.set_video(&video);
    constraints.set_audio(&JsValue::FALSE);

    let p = devices.get_user_media_with_constraints(&constraints).map_err(|e| platform::err_text(&e))?;
    match JsFuture::from(p).await {
        Ok(s) => Ok(s.unchecked_into()),
        Err(e) => {
            let t = platform::err_text(&e);
            Err(if t.starts_with("NotAllowedError") {
                "カメラの使用が許可されていません。ブラウザの設定でカメラを許可してください。".into()
            } else if t.starts_with("NotFoundError") {
                "カメラが見つかりません".into()
            } else {
                format!("カメラを起動できません: {t}")
            })
        }
    }
}

fn video_track(stream: &MediaStream) -> Option<MediaStreamTrack> {
    stream.get_video_tracks().get(0).dyn_into::<MediaStreamTrack>().ok()
}

pub fn stop_camera() {
    let (stream, wake) = with(|s| {
        s.scanning = false;
        (s.stream.take(), s.wake.take())
    });
    if let Some(stream) = stream {
        let tracks = stream.get_tracks();
        for t in tracks.iter() {
            if let Ok(t) = t.dyn_into::<MediaStreamTrack>() {
                t.stop();
            }
        }
        let video: HtmlVideoElement = el("video");
        video.set_src_object(None);
    }
    platform::release_wake_lock(wake);
    with(|s| s.banner_key.clear());
    show("scan-banner", false);
    show("cam-placeholder", true);
    show("cam-stop", false);
    show("cam-switch", false);
    show("torch-btn", false);
    if !with(|s| s.receiver.is_complete()) {
        update_status("停止中 (受信済みの分は保持されています)", None);
    }
}

fn toggle_torch() {
    let Some(track) = with(|s| s.stream.as_ref().and_then(video_track)) else { return };
    let on = with(|s| {
        s.torch = !s.torch;
        s.torch
    });
    let adv = Object::new();
    let _ = Reflect::set(&adv, &"torch".into(), &JsValue::from_bool(on));
    let c = Object::new();
    let _ = Reflect::set(&c, &"advanced".into(), &js_sys::Array::of1(&adv));
    let _ = platform::call(&track, "applyConstraints", &[c.into()]);
    let _ = el::<HtmlElement>("torch-btn").class_list().toggle_with_force("on", on);
}

fn request_frame() {
    RAF.with(|r| {
        if let Some(cb) = r.borrow().as_ref() {
            let _ = dom::window().request_animation_frame(cb.as_ref().unchecked_ref());
        }
    });
}

/// 1 フレーム分の解析。
fn scan_tick() {
    if !with(|s| s.scanning) {
        return;
    }
    let video: HtmlVideoElement = el("video");
    let (vw, vh) = (video.video_width(), video.video_height());
    if video.ready_state() >= 2 && vw > 0 && vh > 0 {
        // 中央の正方形 (画面上の枠と一致) を切り出して解析
        let side = vw.min(vh);
        let t = side.min(ANALYZE_MAX);
        let sx = (vw - side) / 2;
        let sy = (vh - side) / 2;
        let t0 = dom::now_ms();
        let frame = CTX.with(|c| {
            let c = c.borrow();
            let ctx = c.as_ref()?;
            let canvas = ctx.canvas()?;
            if canvas.width() != t {
                canvas.set_width(t);
                canvas.set_height(t);
            }
            ctx.draw_image_with_html_video_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
                &video,
                sx as f64,
                sy as f64,
                side as f64,
                side as f64,
                0.0,
                0.0,
                t as f64,
                t as f64,
            )
            .ok()?;
            let img = ctx.get_image_data(0.0, 0.0, t as f64, t as f64).ok()?;
            Some(img.data().0)
        });
        if let Some(rgba) = frame {
            // QR とカラーコードの両方を探す (直前に読めた種類を優先)
            let codes = with(|s| s.scanner.scan_rgba(t as usize, t as usize, &rgba));
            let dt = dom::now_ms() - t0;
            with(|s| {
                s.stat_frames += 1;
                s.stat_decode_ms = s.stat_decode_ms * 0.9 + dt * 0.1;
            });
            for bytes in codes {
                handle(&bytes);
                if !with(|s| s.scanning) {
                    return;
                }
            }
            update_stats();
        }
    }
    request_frame();
}

fn handle(bytes: &[u8]) {
    let result = with(|s| s.receiver.push(bytes));
    let (total, expected) = with(|s| (s.receiver.total(), s.receiver.expected()));
    let last = total.saturating_sub(1);
    match result {
        Ok(PushOutcome::Started { .. }) => {
            accepted_feedback();
            update_progress();
            update_status("受信中…", None);
            let what = with(|s| {
                s.receiver
                    .header()
                    .map(|h| if mime::is_message(&h.mime) { "テキスト".to_string() } else { dom::escape_html(&h.name) })
            })
            .unwrap_or_default();
            banner(
                &format!("ok-0-{total}"),
                &format!(
                    "✅ #0 (情報) 受信 — {what}<br>送信側で「次へ」を押してください<small>次: #1 / {last}</small>"
                ),
                "ok",
            );
        }
        Ok(PushOutcome::Accepted { seq, .. }) => {
            accepted_feedback();
            update_progress();
            update_status("受信中…", None);
            banner(
                &format!("ok-{seq}"),
                &format!("✅ #{seq} 受信<br>送信側で「次へ」を押してください<small>次: #{} / {last}</small>", seq + 1),
                "ok",
            );
        }
        Ok(PushOutcome::Completed) => {
            platform::vibrate(&[60, 60, 120]);
            if !with(|s| s.sound_off) {
                platform::beep(988.0, 90.0);
                dom::set_timeout(120, || platform::beep(1319.0, 160.0));
            }
            update_progress();
            show("scan-banner", false);
            complete();
        }
        Ok(PushOutcome::OutOfOrder { expected, got }) => {
            flash("miss");
            if expected == 0 {
                update_status(&format!("先頭 (情報) の QR を待っています… (#{got} を検出)"), Some("warn"));
                banner(
                    &format!("w0-{got}"),
                    &format!("⚠ #{got} が映っています<br>送信側で最初のコード #0 (情報) を表示してください"),
                    "warn",
                );
            } else {
                update_status(&format!("#{expected} を待っています… (#{got} を検出)"), Some("warn"));
                banner(
                    &format!("wa-{expected}-{got}"),
                    &format!("⚠ #{got} が映っています<br>送信側で「戻る」を押して #{expected} を表示してください"),
                    "warn",
                );
            }
        }
        Ok(PushOutcome::Duplicate { seq }) => {
            // 直前に受理したコードがまだ映っているのは正常 (合図はそのまま)。
            // それより前まで戻されている場合は進めるよう案内する。
            if seq + 1 < expected {
                banner(
                    &format!("wb-{expected}-{seq}"),
                    &format!("#{seq} は受信済みです<br>送信側で「次へ」を押して #{expected} を表示してください"),
                    "warn",
                );
            }
        }
        Ok(PushOutcome::AlreadyComplete) => {}
        Ok(PushOutcome::OtherSession) => {
            let now = dom::now_ms();
            let show_it = with(|s| {
                let ok = now - s.last_other_toast > 4000.0;
                if ok {
                    s.last_other_toast = now;
                }
                ok
            });
            if show_it {
                dom::toast("別のファイルの QR です。切り替えるには「やり直す」を押してください", false);
            }
        }
        Err(qrft_core::ReceiverError::Frame(qrft_core::FrameError::BadMagic)) => {
            update_status("このアプリの QR コードではありません", Some("warn"));
        }
        Err(qrft_core::ReceiverError::Frame(_)) => {
            // 読み取り誤り (CRC 不一致など) は次の読み取りで回復するので静かに無視
            flash("miss");
        }
        Err(e) => {
            dom::toast(&format!("受信に失敗しました: {e}。最初からやり直します"), true);
            update_progress();
            with(|s| s.banner_key.clear());
            show_waiting_banner();
        }
    }
}

/// 1 枚受理したときの合図 (枠・振動・音)。送信側の人が「次へ」を押すきっかけになる。
fn accepted_feedback() {
    flash("hit");
    platform::vibrate(&[35]);
    if !with(|s| s.sound_off) {
        platform::beep(1175.0, 110.0);
    }
}

/// カメラ映像の上に大きく合図を表示する。`key` が前回と同じなら何もしない。
fn banner(key: &str, html: &str, kind: &str) {
    if with(|s| s.banner_key == key) {
        return;
    }
    with(|s| s.banner_key = key.to_string());
    let b: HtmlElement = el("scan-banner");
    b.set_inner_html(html);
    let cl = b.class_list();
    let _ = cl.remove_3("ok", "warn", "pop");
    if !kind.is_empty() {
        let _ = cl.add_1(kind);
    }
    let _ = b.offset_width(); // アニメーションを再始動させる
    let _ = cl.add_1("pop");
    b.set_hidden(false);
}

/// まだ何も受け取っていない時 / 再開時の案内。
fn show_waiting_banner() {
    if !with(|s| s.scanning) {
        return;
    }
    let (total, expected) = with(|s| (s.receiver.total(), s.receiver.expected()));
    if total == 0 {
        banner("wait0", "送信側で最初のコード #0 (情報) を<br>表示してください", "");
    } else {
        banner(
            &format!("resume-{expected}"),
            &format!("送信側で #{expected} を表示してください<small>{expected} / {total} 受信済み</small>"),
            "",
        );
    }
}

fn flash(kind: &'static str) {
    let g: HtmlElement = el("guide");
    let cl = g.class_list();
    let _ = cl.remove_2("hit", "miss");
    let _ = cl.add_1(kind);
    let prev = with(|s| s.flash_timer);
    if prev != 0 {
        dom::window().clear_timeout_with_handle(prev);
    }
    let id = dom::set_timeout(250, || {
        let g: HtmlElement = el("guide");
        let _ = g.class_list().remove_2("hit", "miss");
    });
    with(|s| s.flash_timer = id);
}

fn update_status(text: &str, kind: Option<&str>) {
    let e: HtmlElement = el("recv-status");
    e.set_text_content(Some(text));
    let color = match kind {
        Some("err") => "var(--err)",
        Some("warn") => "var(--warn)",
        _ => "",
    };
    let _ = e.style().set_property("color", color);
}

fn update_progress() {
    let (received, total, name) = with(|s| {
        (
            s.receiver.received(),
            s.receiver.total(),
            s.receiver.header().map(|h| format!("{} ({})", h.name, human_size(h.original_size))),
        )
    });
    let bar: HtmlElement = el("recv-bar");
    let pct = if total == 0 { 0.0 } else { received as f64 * 100.0 / total as f64 };
    let _ = bar.style().set_property("width", &format!("{pct:.1}%"));
    set_text("recv-count", &if total == 0 { String::new() } else { format!("{received} / {total}") });
    set_text("recv-file", &name.unwrap_or_default());
}

fn update_stats() {
    let now = dom::now_ms();
    let (fps, ms) = with(|s| {
        let el = (now - s.stat_t0).max(1.0);
        let fps = s.stat_frames as f64 * 1000.0 / el;
        if el > 3000.0 {
            s.stat_t0 = now;
            s.stat_frames = 0;
        }
        (fps, s.stat_decode_ms)
    });
    set_text("recv-fps", &format!("解析 {fps:.0} fps · {ms:.0} ms"));
}

fn complete() {
    stop_camera();
    let Some(file) = with(|s| s.receiver.file().cloned()) else { return };
    update_status("受信完了 — SHA-256 検証済み", None);
    show("scanner", false);

    let is_message = mime::is_message(&file.mime);
    // 保存・共有用の MIME (メッセージ識別用のパラメータは外す)
    let blob_mime = if is_message { "text/plain;charset=utf-8" } else { file.mime.as_str() };
    let blob_file = platform::make_file(&file.data, &file.name, blob_mime).ok();
    let url = blob_file.as_ref().and_then(|f| web_sys::Url::create_object_url_with_blob(f).ok());

    if is_message {
        let chars = String::from_utf8_lossy(&file.data).chars().count();
        set_text("result-title", "💬 テキストを受信");
        set_html("result-meta", &format!("{chars} 文字 · {} · SHA-256 検証済み", human_size(file.data.len() as u64)));
    } else {
        set_text("result-title", "✅ 受信完了");
        set_html(
            "result-meta",
            &format!(
                "<b>{}</b><br>{} · {} · SHA-256 検証済み",
                dom::escape_html(&file.name),
                human_size(file.data.len() as u64),
                dom::escape_html(&file.mime)
            ),
        );
    }

    let img: HtmlImageElement = el("preview-img");
    if mime::is_previewable_image(&file.mime) {
        if let Some(u) = &url {
            img.set_src(u);
            img.set_hidden(false);
        }
    } else {
        img.set_hidden(true);
    }
    let pre: HtmlElement = el("preview-text");
    let _ = pre.class_list().toggle_with_force("message", is_message);
    if mime::is_text(&file.mime) {
        // メッセージは全文、テキストファイルは先頭のみ表示
        let limit = if is_message { file.data.len() } else { file.data.len().min(20_000) };
        let text = String::from_utf8_lossy(&file.data[..limit]).into_owned();
        set_text("preview-text", &text);
        show("preview-text", true);
    } else {
        show("preview-text", false);
    }

    let can_share = blob_file.as_ref().is_some_and(platform::can_share_file);
    show("share-btn", can_share);
    show("copy-btn", mime::is_text(&file.mime));
    let save: HtmlButtonElement = el("save-btn");
    // テキストはコピーが主操作、保存は副操作
    let _ = save.class_list().toggle_with_force("primary", !mime::is_text(&file.mime));
    save.set_text_content(Some(if is_message {
        "💾 .txt ファイルとして保存"
    } else if mime::is_previewable_image(&file.mime) && can_share {
        "💾 ファイルとして保存"
    } else {
        "💾 保存する"
    }));

    with(|s| {
        s.result_url = url;
        s.result_file = blob_file;
    });
    show("result", true);
    el::<HtmlElement>("result").scroll_into_view();
}

fn save() {
    let (url, name) = with(|s| (s.result_url.clone(), s.receiver.file().map(|f| f.name.clone())));
    if let (Some(url), Some(name)) = (url, name) {
        platform::download_url(&url, &name);
    }
}

fn share() {
    let Some((file, name)) = with(|s| s.result_file.clone().zip(s.receiver.file().map(|f| f.name.clone()))) else {
        return;
    };
    spawn_local(async move {
        if let Err(e) = platform::share_file(&file, &name).await {
            dom::toast(&format!("共有できませんでした: {e}"), true);
        }
    });
}
