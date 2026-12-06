//! 送信モード: ファイルを選ぶ、またはテキストを入力して、連続 QR コードを全画面表示する。

use crate::dom::{self, el, on, set_html, set_text, show};
use crate::platform;
use qrft_core::colorcode::{self, GRID_PRESETS, Palette};
use qrft_core::symbol::{CodeKind, CodeSpec, Symbol};
use qrft_core::{CHUNK_PRESETS, DEFAULT_CHUNK_SIZE, Sender, SenderOptions, human_size, image_opt, mime};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::{Clamped, JsCast};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    CanvasRenderingContext2d, Event, HtmlCanvasElement, HtmlElement, HtmlInputElement, HtmlSelectElement, ImageData,
    KeyboardEvent,
};

struct Loaded {
    name: String,
    mime: String,
    data: Vec<u8>,
    preview_url: Option<String>,
}

#[derive(Default)]
struct State {
    loaded: Option<Loaded>,
    /// テキスト入力モードか (false ならファイル)
    text_mode: bool,
    /// テキスト入力の再構築を遅延させるタイマー
    text_timer: i32,
    sender: Option<Rc<Sender>>,
    cache: Vec<Option<Symbol>>,
    spec: Option<CodeSpec>,
    idx: usize,
    playing: bool,
    /// 自動送りか (false = 手動: 受信側の合図を見て人が「次へ」を押す)
    auto: bool,
    fps: u32,
    timer: Option<i32>,
    wake: Option<JsValue>,
    player_open: bool,
    /// 再構築要求の世代番号 (古い非同期処理の結果を捨てるため)
    generation: u32,
    /// 概要表示のうち速度に依存しない部分
    summary_base: String,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State { fps: 2, ..Default::default() });
    static TICK: RefCell<Option<Closure<dyn FnMut()>>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

pub fn init() {
    // チャンクサイズの選択肢
    let sel: HtmlSelectElement = el("opt-chunk");
    for (size, label) in CHUNK_PRESETS {
        let o = dom::doc().create_element("option").unwrap();
        o.set_text_content(Some(&format!("{label} — {size} B/枚")));
        let _ = o.set_attribute("value", &size.to_string());
        if *size == DEFAULT_CHUNK_SIZE {
            let _ = o.set_attribute("selected", "");
        }
        let _ = sel.append_child(&o);
    }
    let sel: HtmlSelectElement = el("opt-grid");
    for (n, _) in GRID_PRESETS {
        let o = dom::doc().create_element("option").unwrap();
        let _ = o.set_attribute("value", &n.to_string());
        if *n == colorcode::DEFAULT_GRID {
            let _ = o.set_attribute("selected", "");
        }
        let _ = sel.append_child(&o);
    }

    TICK.with(|t| {
        *t.borrow_mut() = Some(Closure::<dyn FnMut()>::new(|| {
            let len = with(|s| s.sender.as_ref().map(|x| x.len()).unwrap_or(0));
            if len > 0 {
                with(|s| s.idx = (s.idx + 1) % len);
                draw();
            }
        }));
    });

    on("file-input", "change", |_| {
        let input: HtmlInputElement = el("file-input");
        if let Some(file) = input.files().and_then(|f| f.get(0)) {
            spawn_local(load_file(file));
        }
    });

    on("src-file", "click", |_| set_text_mode(false));
    on("src-text", "click", |_| set_text_mode(true));
    on("text-input", "input", |_| {
        update_text_count();
        // 入力のたびに圧縮し直さないよう少し待ってから再構築
        let prev = with(|s| s.text_timer);
        if prev != 0 {
            dom::window().clear_timeout_with_handle(prev);
        }
        let id = dom::set_timeout(350, schedule_rebuild);
        with(|s| s.text_timer = id);
    });
    on("text-clear", "click", |_| {
        el::<web_sys::HtmlTextAreaElement>("text-input").set_value("");
        update_text_count();
        schedule_rebuild();
    });
    on("text-paste", "click", |_| {
        spawn_local(async {
            match platform::read_clipboard_text().await {
                Some(t) if !t.is_empty() => {
                    let ta: web_sys::HtmlTextAreaElement = el("text-input");
                    let cur = ta.value();
                    ta.set_value(&if cur.is_empty() { t } else { format!("{cur}{t}") });
                    update_text_count();
                    schedule_rebuild();
                }
                Some(_) => dom::toast("クリップボードが空です", false),
                None => dom::toast("クリップボードを読み取れません。長押しで貼り付けてください", true),
            }
        });
    });

    for id in ["opt-chunk", "opt-grid", "opt-ecc", "opt-image", "opt-shrink-size"] {
        on(id, "change", |_| schedule_rebuild());
    }
    on("opt-kind", "change", |_| {
        update_kind_rows();
        schedule_rebuild();
    });
    on("opt-advance", "change", |_| {
        let v = el::<HtmlSelectElement>("opt-advance").value();
        set_auto(v == "auto");
    });
    on("opt-fps", "input", |_| {
        let v: HtmlInputElement = el("opt-fps");
        let fps = v.value().parse().unwrap_or(6);
        set_fps(fps);
    });
    update_shrink_row();
    update_kind_rows();

    on("send-start", "click", |_| open_player());
    on("player-close", "click", |_| close_player());
    on("pl-auto", "click", |_| {
        let a = with(|s| s.auto);
        set_auto(!a);
    });
    on("pl-prev", "click", |_| step(-1));
    on("pl-next", "click", |_| step(1));
    on("pl-slower", "click", |_| {
        let f = with(|s| s.fps);
        set_fps(f.saturating_sub(1).max(1));
    });
    on("pl-faster", "click", |_| {
        let f = with(|s| s.fps);
        set_fps((f + 1).min(10));
    });
    // QR をタップ: 手動なら次へ、自動なら一時停止/再開
    on("qr-wrap", "click", |_| {
        if with(|s| s.auto) {
            toggle_play();
        } else {
            step(1);
        }
    });

    dom::on_target(&dom::window(), "keydown", |e: Event| {
        if !with(|s| s.player_open) {
            return;
        }
        let k: KeyboardEvent = e.unchecked_into();
        match k.key().as_str() {
            " " if with(|s| s.auto) => toggle_play(),
            " " | "Enter" | "ArrowRight" | "PageDown" => step(1),
            "ArrowLeft" | "PageUp" | "Backspace" => step(-1),
            "ArrowUp" | "+" => set_fps((with(|s| s.fps) + 1).min(10)),
            "ArrowDown" | "-" => set_fps(with(|s| s.fps).saturating_sub(1).max(1)),
            "Escape" => close_player(),
            _ => return,
        }
        k.prevent_default();
    });
    dom::on_target(&dom::window(), "resize", |_| {
        if with(|s| s.player_open) {
            draw();
        }
    });
    // 画面復帰時に Wake Lock を取り直す (非表示になると自動解除されるため)
    dom::on_target(&dom::doc(), "visibilitychange", |_| {
        if with(|s| s.player_open) && dom::doc().visibility_state() == web_sys::VisibilityState::Visible {
            spawn_local(async {
                let w = platform::request_wake_lock().await;
                with(|s| s.wake = w);
            });
        }
    });
}

async fn load_file(file: web_sys::File) {
    set_text("send-summary", "読み込み中…");
    show("send-summary", true);
    let buf = match JsFuture::from(file.array_buffer()).await {
        Ok(b) => b,
        Err(e) => {
            dom::toast(&format!("ファイルを読み込めませんでした: {}", platform::err_text(&e)), true);
            return;
        }
    };
    let data = js_sys::Uint8Array::new(&buf).to_vec();
    let name = file.name();
    let mut mime_s = file.type_();
    if mime_s.is_empty() {
        mime_s = mime::guess_mime(&name).to_string();
    }

    let preview_url =
        if mime_s.starts_with("image/") { web_sys::Url::create_object_url_with_blob(&file).ok() } else { None };
    with(|s| {
        if let Some(old) = s.loaded.as_ref().and_then(|l| l.preview_url.clone()) {
            let _ = web_sys::Url::revoke_object_url(&old);
        }
    });

    let mut info = format!(
        "<b>{}</b><br>{} · {}",
        dom::escape_html(&name),
        human_size(data.len() as u64),
        dom::escape_html(&mime_s)
    );
    if let Some(u) = &preview_url {
        info.push_str(&format!("<img class=\"thumb\" src=\"{u}\" alt=\"\">"));
    }
    set_html("file-info", &info);
    show("file-info", true);

    with(|s| s.loaded = Some(Loaded { name, mime: mime_s, data, preview_url }));
    update_shrink_row();
    rebuild().await;
}

fn set_text_mode(on: bool) {
    with(|s| s.text_mode = on);
    let _ = el::<HtmlElement>("src-file").class_list().toggle_with_force("on", !on);
    let _ = el::<HtmlElement>("src-text").class_list().toggle_with_force("on", on);
    show("src-text-card", on);
    show("src-file-card", !on);
    if on {
        let ta: HtmlElement = el("text-input");
        let _ = ta.focus();
    }
    schedule_rebuild();
}

fn text_value() -> String {
    el::<web_sys::HtmlTextAreaElement>("text-input").value()
}

fn update_text_count() {
    let t = text_value();
    set_text("text-count", &format!("{} 文字 · {}", t.chars().count(), human_size(t.len() as u64)));
}

/// 現在の送信元 (ファイル または 入力テキスト) を (名前, MIME, データ) で返す。
fn current_source() -> Option<(String, String, Vec<u8>)> {
    if with(|s| s.text_mode) {
        let t = text_value();
        if t.is_empty() {
            return None;
        }
        let d = js_sys::Date::new_0();
        let stamp = format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            d.get_full_year(),
            d.get_month() + 1,
            d.get_date(),
            d.get_hours(),
            d.get_minutes(),
            d.get_seconds()
        );
        Some((mime::message_file_name(&stamp), mime::MESSAGE_MIME.to_string(), t.into_bytes()))
    } else {
        with(|s| s.loaded.as_ref().map(|l| (l.name.clone(), l.mime.clone(), l.data.clone())))
    }
}

fn is_shrinkable(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/webp" | "image/bmp")
}

/// 「縮小して送る」が選ばれているか (既定は「そのまま送る」= 無変換)。
fn shrink_selected() -> bool {
    el::<HtmlSelectElement>("opt-image").value() == "shrink"
}

fn update_shrink_row() {
    let is_img = with(|s| !s.text_mode && s.loaded.as_ref().map(|l| is_shrinkable(&l.mime)).unwrap_or(false));
    show("opt-image-row", is_img);
    show("opt-shrink-size-row", is_img && shrink_selected());
}

fn schedule_rebuild() {
    update_shrink_row();
    spawn_local(rebuild());
}

fn selected_kind() -> CodeKind {
    match el::<HtmlSelectElement>("opt-kind").value().as_str() {
        "color4" => CodeKind::Color(Palette::Four),
        "color8" => CodeKind::Color(Palette::Eight),
        _ => CodeKind::Qr,
    }
}

fn update_kind_rows() {
    let pal = match selected_kind() {
        CodeKind::Color(p) => Some(p),
        CodeKind::Qr => None,
    };
    show("opt-chunk-row", pal.is_none());
    show("opt-grid-row", pal.is_some());
    show("opt-color-note", pal.is_some());
    // 細かさの選択肢に、色数に応じた容量を表示
    if let Some(p) = pal {
        let sel = el::<HtmlSelectElement>("opt-grid");
        for (i, (n, label)) in GRID_PRESETS.iter().enumerate() {
            if let Some(o) = sel.item(i as u32) {
                let cap = colorcode::capacity(*n, colorcode::Ecc::Low, p);
                o.set_text_content(Some(&format!("{label} — {n}×{n} / 最大 {cap} B/枚")));
            }
        }
    }
}

fn selected_spec() -> CodeSpec {
    let ecc = el::<HtmlSelectElement>("opt-ecc").value().parse().unwrap_or(0);
    let kind = selected_kind();
    let size = match kind {
        CodeKind::Qr => el::<HtmlSelectElement>("opt-chunk").value().parse().unwrap_or(DEFAULT_CHUNK_SIZE),
        CodeKind::Color(_) => el::<HtmlSelectElement>("opt-grid").value().parse().unwrap_or(colorcode::DEFAULT_GRID),
    };
    CodeSpec { kind, ecc, size }
}

async fn rebuild() {
    let generation = with(|s| {
        s.generation += 1;
        s.generation
    });
    let start_btn: web_sys::HtmlButtonElement = el("send-start");
    let Some((name, mime_s, data)) = current_source() else {
        // 送るものが無い (テキスト未入力など)
        with(|s| {
            s.sender = None;
            s.cache.clear();
        });
        start_btn.set_disabled(true);
        show("send-summary", false);
        return;
    };
    start_btn.set_disabled(true);
    set_text("send-summary", "QR コードを準備しています…");
    show("send-summary", true);
    dom::sleep(30).await; // 表示を更新させる

    let spec = selected_spec();
    let chunk = spec.chunk_size();
    let shrink = shrink_selected() && is_shrinkable(&mime_s);
    let max_side: u32 = el::<HtmlSelectElement>("opt-shrink-size").value().parse().unwrap_or(1280);

    let mut note = String::new();
    let (send_name, send_mime, send_data) = if shrink {
        match image_opt::shrink_image(&name, &data, max_side, 82) {
            Some(s) => {
                note = format!(
                    "画像を縮小: {}×{} / {} → <b>{}</b><br>",
                    s.width,
                    s.height,
                    human_size(data.len() as u64),
                    human_size(s.data.len() as u64)
                );
                (s.name, s.mime, s.data)
            }
            None => {
                note = "画像は縮小しても小さくならないため元のまま送ります<br>".into();
                (name, mime_s, data)
            }
        }
    } else {
        if mime_s.starts_with("image/") && !with(|s| s.text_mode) {
            note = if is_shrinkable(&mime_s) && data.len() > 1024 * 1024 {
                "画像をそのまま (無変換で) 送ります。枚数を減らすには「縮小して送る」を選んでください<br>".into()
            } else {
                "画像をそのまま (無変換で) 送ります<br>".into()
            };
        }
        (name, mime_s, data)
    };

    let sender = Sender::new(
        &send_name,
        &send_mime,
        &send_data,
        &SenderOptions { chunk_size: chunk, compress: true, nonce: platform::random_u32() },
    );
    if with(|s| s.generation) != generation {
        return; // より新しい再構築が走っている
    }

    let frames = sender.len();
    // 実際に最も大きいフレームでバージョンを見積もる (短いテキストなら小さな QR になる)
    let max_frame = sender.frames().iter().map(Vec::len).max().unwrap_or(0);
    let ver = spec.describe(max_frame);
    let packed = sender.header.packed_size;
    let compress_note = if sender.header.is_deflated() {
        format!("圧縮後 <b>{}</b>", human_size(packed))
    } else {
        format!("<b>{}</b> (圧縮効果なし)", human_size(packed))
    };
    with(|s| {
        s.summary_base = format!("{note}{compress_note} → コード <b>{frames}</b> 枚 ({ver})");
        s.cache = vec![None; frames];
        s.sender = Some(Rc::new(sender));
        s.spec = Some(spec);
        s.idx = 0;
    });
    render_summary();
    start_btn.set_disabled(false);
}

fn render_summary() {
    let (base, frames, fps, auto) =
        with(|s| (s.summary_base.clone(), s.sender.as_ref().map(|x| x.len()).unwrap_or(0), s.fps.max(1), s.auto));
    if frames == 0 {
        return;
    }
    let how = if auto {
        format!("自動送り: 1 周 約 <b>{:.0}</b> 秒 ({fps} 枚/秒)", (frames as f64 / fps as f64).ceil())
    } else {
        "手動送り: 受信側に「✅ 受信」と出たら「次へ」を押します".to_string()
    };
    set_html("send-summary", &format!("{base}<br>{how}"));
}

fn open_player() {
    if with(|s| s.sender.is_none()) {
        return;
    }
    let name = with(|s| s.sender.as_ref().unwrap().header.name.clone());
    set_text("player-name", &name);
    show("player", true);
    with(|s| {
        s.player_open = true;
        s.idx = 0;
    });
    platform::request_fullscreen(&el::<web_sys::Element>("player"));
    spawn_local(async {
        let w = platform::request_wake_lock().await;
        with(|s| s.wake = w);
    });
    // 全画面化でサイズが変わってから描画
    draw();
    dom::set_timeout(250, draw);
    let auto = with(|s| s.auto);
    play(auto);
}

/// 手動送り / 自動送りの切り替え。
fn set_auto(on: bool) {
    with(|s| s.auto = on);
    el::<HtmlSelectElement>("opt-advance").set_value(if on { "auto" } else { "manual" });
    show("opt-fps-row", on);
    let open = with(|s| s.player_open);
    play(on && open);
    render_summary();
}

pub fn close_player() {
    if !with(|s| s.player_open) {
        return;
    }
    play(false);
    let wake = with(|s| {
        s.player_open = false;
        s.wake.take()
    });
    platform::release_wake_lock(wake);
    platform::exit_fullscreen();
    show("player", false);
}

fn play(on: bool) {
    let (old, fps) = with(|s| {
        s.playing = on;
        (s.timer.take(), s.fps)
    });
    if let Some(id) = old {
        dom::window().clear_interval_with_handle(id);
    }
    if on {
        let id = TICK.with(|t| {
            let t = t.borrow();
            let f = t.as_ref().unwrap().as_ref().unchecked_ref();
            dom::window().set_interval_with_callback_and_timeout_and_arguments_0(f, (1000 / fps.max(1)) as i32).ok()
        });
        with(|s| s.timer = id);
    }
    update_player_ui();
}

fn toggle_play() {
    let p = with(|s| s.playing);
    play(!p);
}

fn step(d: i32) {
    // 自動送り中なら間隔をリセット (押した直後に勝手に進まないように)
    let playing = with(|s| s.playing);
    if playing {
        play(true);
    }
    let len = with(|s| s.sender.as_ref().map(|x| x.len()).unwrap_or(0)) as i32;
    if len == 0 {
        return;
    }
    with(|s| s.idx = ((s.idx as i32 + d).rem_euclid(len)) as usize);
    draw();
}

fn set_fps(fps: u32) {
    let playing = with(|s| {
        s.fps = fps;
        s.playing
    });
    let input: HtmlInputElement = el("opt-fps");
    input.set_value(&fps.min(10).to_string());
    set_text("opt-fps-out", &fps.to_string());
    if playing {
        play(true);
    }
    update_player_ui();
    render_summary();
}

/// プレーヤーのボタン・案内文を状態に合わせて更新する。
fn update_player_ui() {
    let (fps, playing, auto, idx, len) =
        with(|s| (s.fps, s.playing, s.auto, s.idx, s.sender.as_ref().map(|x| x.len()).unwrap_or(0)));
    let btn: HtmlElement = el("pl-auto");
    btn.set_text_content(Some(match (auto, playing) {
        (false, _) => "⏯ 自動送り: OFF",
        (true, true) => "⏸ 自動送り: ON",
        (true, false) => "▶ 自動送り: 一時停止中",
    }));
    let _ = btn.class_list().toggle_with_force("on", auto);
    show("pl-speed", auto);
    set_text("player-fps", &format!("{fps} 枚/秒"));

    let last = len > 0 && idx + 1 == len;
    set_text("pl-next", if last { "最初に戻る ↺" } else { "次へ ▶" });
    let hint = if auto {
        if playing {
            "自動で切り替え中 — QR をタップで一時停止"
        } else {
            "一時停止中 — QR をタップで再開"
        }
    } else if last {
        "最後のコードです。受信側で完了を確認してください"
    } else {
        "受信側に ✅ が出たら「次へ」(QR タップでも可)"
    };
    set_text("player-hint", hint);
}

/// 現在のフレームをキャンバスに描画する。
fn draw() {
    let Some((sender, idx, spec)) = with(|s| s.sender.clone().zip(s.spec).map(|(x, sp)| (x, s.idx, sp))) else {
        return;
    };
    let matrix = with(|s| s.cache.get(idx).cloned().flatten());
    let matrix = match matrix {
        Some(m) => m,
        None => match spec.encode(sender.frame(idx)) {
            Ok(m) => {
                with(|s| {
                    if let Some(slot) = s.cache.get_mut(idx) {
                        *slot = Some(m.clone());
                    }
                });
                m
            }
            Err(e) => {
                dom::toast(&format!("コードを生成できません: {e}"), true);
                play(false);
                return;
            }
        },
    };

    let wrap: HtmlElement = el("qr-wrap");
    let dpr = dom::window().device_pixel_ratio().max(1.0);
    let avail = (wrap.client_width().min(wrap.client_height()) as f64 - 16.0).max(100.0) * dpr;
    let modules = matrix.size_with_quiet();
    let scale = ((avail / modules as f64).floor() as usize).max(1);
    let (n, rgba) = matrix.render_rgba(scale);

    let canvas: HtmlCanvasElement = el("qr-canvas");
    if canvas.width() != n as u32 {
        canvas.set_width(n as u32);
        canvas.set_height(n as u32);
    }
    let css = format!("{}px", (n as f64 / dpr).floor());
    let st = canvas.style();
    let _ = st.set_property("width", &css);
    let _ = st.set_property("height", &css);
    let ctx: CanvasRenderingContext2d = canvas.get_context("2d").unwrap().unwrap().unchecked_into();
    if let Ok(img) = ImageData::new_with_u8_clamped_array_and_sh(Clamped(&rgba), n as u32, n as u32) {
        let _ = ctx.put_image_data(&img, 0.0, 0.0);
    }

    let len = sender.len();
    let label = if idx == 0 { format!("#0 (情報) / {}", len - 1) } else { format!("#{idx} / {}", len - 1) };
    set_text("player-index", &label);
    update_player_ui();
    let bar: HtmlElement = el("player-bar");
    let _ = bar.style().set_property("width", &format!("{:.1}%", (idx + 1) as f64 * 100.0 / len as f64));
}
