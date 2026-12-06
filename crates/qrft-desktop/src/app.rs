//! デスクトップ (Windows) アプリの UI。送信 (QR 表示) と受信 (カメラ読み取り) の 2 モード。

use crate::camera::{CamMsg, CameraWorker, list_cameras};
use egui::{Color32, ColorImage, RichText, TextureHandle, TextureOptions, Vec2};
use nokhwa::utils::CameraIndex;
use qrft_core::colorcode::{self, GRID_PRESETS, Palette};
use qrft_core::symbol::{CodeKind, CodeSpec, Symbol};
use qrft_core::{
    CHUNK_PRESETS, DEFAULT_CHUNK_SIZE, PushOutcome, ReceivedFile, Receiver, ReceiverError, Sender, SenderOptions,
    human_size, image_opt, mime,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(PartialEq, Eq, Clone, Copy)]
enum Mode {
    Send,
    Recv,
}

struct Loaded {
    name: String,
    mime: String,
    data: Vec<u8>,
}

struct Shown {
    file: ReceivedFile,
    image: Option<TextureHandle>,
    text: Option<String>,
    saved_to: Option<PathBuf>,
}

pub struct App {
    mode: Mode,
    message: Option<(String, bool, Instant)>,

    // ---- 送信 ----
    loaded: Option<Loaded>,
    /// テキスト入力モード (false ならファイル)
    text_mode: bool,
    text: String,
    /// テキスト変更後、再構築を待っている時刻 (入力中の連続再圧縮を避ける)
    text_dirty: Option<Instant>,
    kind: CodeKind,
    chunk: usize,
    /// カラーコードのグリッドサイズ
    grid: usize,
    /// 誤り訂正 0=L 1=M 2=Q
    ecc: u8,
    fps: f32,
    shrink: bool,
    shrink_side: u32,
    sender: Option<Sender>,
    summary: String,
    matrices: Vec<Option<Symbol>>,
    /// 現在の送信データを組んだときの設定
    built_spec: Option<CodeSpec>,
    idx: usize,
    shown_idx: Option<usize>,
    playing: bool,
    /// 自動送りか (false = 手動: 受信側の合図を見て人が「次へ」を押す)
    auto: bool,
    last_switch: Instant,
    qr_tex: Option<TextureHandle>,
    fullscreen: bool,

    // ---- 受信 ----
    cameras: Vec<(CameraIndex, String)>,
    cam_sel: usize,
    worker: Option<CameraWorker>,
    cam_desc: String,
    preview: Option<TextureHandle>,
    receiver: Receiver,
    status: (String, Color32),
    /// カメラ映像の上に大きく出す合図 (例: 「✅ #3 受信 — 送信側で「次へ」」)
    banner: (String, Color32),
    decode_ms: f32,
    flash: Option<(Color32, Instant)>,
    result: Option<Shown>,
}

impl App {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        App {
            mode: Mode::Send,
            message: None,
            loaded: None,
            text_mode: false,
            text: String::new(),
            text_dirty: None,
            kind: CodeKind::Qr,
            chunk: DEFAULT_CHUNK_SIZE,
            grid: colorcode::DEFAULT_GRID,
            ecc: 0,
            fps: 2.0,
            auto: false,
            shrink: false,
            shrink_side: 1280,
            sender: None,
            summary: String::new(),
            matrices: Vec::new(),
            built_spec: None,
            idx: 0,
            shown_idx: None,
            playing: false,
            last_switch: Instant::now(),
            qr_tex: None,
            fullscreen: false,
            cameras: Vec::new(),
            cam_sel: 0,
            worker: None,
            cam_desc: String::new(),
            preview: None,
            receiver: Receiver::new(),
            status: ("カメラを開始してください".into(), Color32::GRAY),
            banner: (String::new(), Color32::GRAY),
            decode_ms: 0.0,
            flash: None,
            result: None,
        }
    }

    fn notify(&mut self, msg: impl Into<String>, err: bool) {
        self.message = Some((msg.into(), err, Instant::now()));
    }

    // =========================== 送信 ===========================

    fn load_path(&mut self, path: PathBuf) {
        match std::fs::read(&path) {
            Ok(data) => {
                let name =
                    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file.bin".into());
                self.load_bytes(name, data);
            }
            Err(e) => self.notify(format!("ファイルを読み込めません: {e}"), true),
        }
    }

    fn load_bytes(&mut self, name: String, data: Vec<u8>) {
        let m = mime::guess_mime(&name).to_string();
        self.loaded = Some(Loaded { name, mime: m, data });
        self.text_mode = false;
        self.rebuild();
    }

    /// 現在の送信元 (ファイル または 入力テキスト)。
    fn source(&self) -> Option<Loaded> {
        if self.text_mode {
            if self.text.is_empty() {
                return None;
            }
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs().to_string())
                .unwrap_or_default();
            Some(Loaded {
                name: mime::message_file_name(&stamp),
                mime: mime::MESSAGE_MIME.to_string(),
                data: self.text.as_bytes().to_vec(),
            })
        } else {
            self.loaded.as_ref().map(|l| Loaded { name: l.name.clone(), mime: l.mime.clone(), data: l.data.clone() })
        }
    }

    fn rebuild(&mut self) {
        self.text_dirty = None;
        let Some(l) = self.source() else {
            self.sender = None;
            self.matrices.clear();
            self.playing = false;
            self.qr_tex = None;
            self.shown_idx = None;
            return;
        };
        let l = &l;
        let mut note = String::new();
        let shrunk = if self.shrink && is_shrinkable(&l.mime) {
            let s = image_opt::shrink_image(&l.name, &l.data, self.shrink_side, 82);
            note = match &s {
                Some(s) => format!(
                    "画像を縮小: {}×{} / {} → {}\n",
                    s.width,
                    s.height,
                    human_size(l.data.len() as u64),
                    human_size(s.data.len() as u64)
                ),
                None => "画像は縮小しても小さくならないため元のまま送ります\n".into(),
            };
            s
        } else {
            if l.mime.starts_with("image/") && !self.text_mode {
                note = if is_shrinkable(&l.mime) && l.data.len() > 1024 * 1024 {
                    "画像をそのまま (無変換で) 送ります。枚数を減らすには「縮小して送る」を選んでください\n".into()
                } else {
                    "画像をそのまま (無変換で) 送ります\n".into()
                };
            }
            None
        };
        let (name, m, data) = match &shrunk {
            Some(s) => (s.name.as_str(), s.mime.as_str(), s.data.as_slice()),
            None => (l.name.as_str(), l.mime.as_str(), l.data.as_slice()),
        };
        let nonce = Instant::now().elapsed().subsec_nanos()
            ^ std::process::id().rotate_left(16)
            ^ std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let spec = self.spec();
        let sender =
            Sender::new(name, m, data, &SenderOptions { chunk_size: spec.chunk_size(), compress: true, nonce });
        // 実際に最も大きいフレームでバージョンを見積もる (短いテキストなら小さな QR になる)
        let max_frame = sender.frames().iter().map(Vec::len).max().unwrap_or(0);
        let ver = spec.describe(max_frame);
        let packed = if sender.header.is_deflated() {
            format!("圧縮後 {}", human_size(sender.header.packed_size))
        } else {
            format!("{} (圧縮効果なし)", human_size(sender.header.packed_size))
        };
        self.summary = format!("{note}{packed} → コード {} 枚 ({ver})", sender.len());
        self.matrices = vec![None; sender.len()];
        self.built_spec = Some(spec);
        self.sender = Some(sender);
        self.idx = 0;
        self.shown_idx = None;
    }

    fn spec(&self) -> CodeSpec {
        let size = if matches!(self.kind, CodeKind::Color(_)) { self.grid } else { self.chunk };
        CodeSpec { kind: self.kind, ecc: self.ecc, size }
    }

    fn matrix(&mut self, idx: usize) -> Option<Symbol> {
        let sender = self.sender.as_ref()?;
        let spec = self.built_spec?;
        if self.matrices[idx].is_none() {
            match spec.encode(sender.frame(idx)) {
                Ok(m) => self.matrices[idx] = Some(m),
                Err(e) => {
                    self.playing = false;
                    self.notify(format!("コードを生成できません: {e}"), true);
                    return None;
                }
            }
        }
        self.matrices[idx].clone()
    }

    fn update_qr_texture(&mut self, ctx: &egui::Context) {
        if self.shown_idx == Some(self.idx) && self.qr_tex.is_some() {
            return;
        }
        let Some(m) = self.matrix(self.idx) else { return };
        let (n, rgba) = m.render_rgba(1);
        let img = ColorImage::from_rgba_unmultiplied([n, n], &rgba);
        match &mut self.qr_tex {
            Some(t) => t.set(img, TextureOptions::NEAREST),
            None => self.qr_tex = Some(ctx.load_texture("qr", img, TextureOptions::NEAREST)),
        }
        self.shown_idx = Some(self.idx);
    }

    fn send_side(&mut self, ui: &mut egui::Ui) {
        ui.heading("送信 (QR 表示)");
        ui.add_space(4.0);
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |=
                ui.selectable_value(&mut self.text_mode, false, RichText::new("📁 ファイル").size(15.0)).changed();
            changed |= ui.selectable_value(&mut self.text_mode, true, RichText::new("✏ テキスト").size(15.0)).changed();
        });
        ui.add_space(4.0);

        if self.text_mode {
            let resp = ui.add(
                egui::TextEdit::multiline(&mut self.text)
                    .hint_text("送信するテキストを入力 (メモ・URL・設定値など)")
                    .desired_rows(8)
                    .desired_width(f32::INFINITY),
            );
            if resp.changed() {
                self.text_dirty = Some(Instant::now());
            }
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} 文字 · {}",
                        self.text.chars().count(),
                        human_size(self.text.len() as u64)
                    ))
                    .small()
                    .weak(),
                );
                if ui.small_button("クリア").clicked() {
                    self.text.clear();
                    changed = true;
                }
            });
        } else {
            if ui.add_sized([ui.available_width(), 36.0], egui::Button::new("📁 ファイルを選択…")).clicked()
                && let Some(p) = rfd::FileDialog::new().set_title("送信するファイル").pick_file()
            {
                self.load_path(p);
            }
            ui.label(RichText::new("またはウィンドウにドラッグ＆ドロップ").small().weak());
            ui.add_space(6.0);

            if let Some(l) = &self.loaded {
                ui.group(|ui| {
                    ui.label(RichText::new(&l.name).strong());
                    ui.label(format!("{} · {}", human_size(l.data.len() as u64), l.mime));
                });
            }
        }
        // 入力が 0.35 秒止まったら再構築
        if let Some(t) = self.text_dirty {
            let wait = Duration::from_millis(350);
            if t.elapsed() >= wait {
                changed = true;
            } else {
                ui.ctx().request_repaint_after(wait - t.elapsed());
            }
        }
        ui.separator();

        ui.label("コードの種類");
        ui.horizontal(|ui| {
            changed |= ui.selectable_value(&mut self.kind, CodeKind::Qr, "QR (白黒・互換)").changed();
            changed |= ui.selectable_value(&mut self.kind, CodeKind::Color(Palette::Four), "カラー 4 色").changed();
            changed |= ui.selectable_value(&mut self.kind, CodeKind::Color(Palette::Eight), "カラー 8 色").changed();
        });
        ui.label(
            RichText::new(match self.kind {
                CodeKind::Qr => "白黒。どのカメラでも読みやすい",
                CodeKind::Color(Palette::Four) => "QR の約 2 倍。色の崩れに強い",
                CodeKind::Color(Palette::Eight) => "QR の約 3 倍。最高密度",
            })
            .small()
            .weak(),
        );
        if let CodeKind::Color(pal) = self.kind {
            ui.label("カラーコードの細かさ");
            egui::ComboBox::from_id_salt("grid")
                .width(ui.available_width())
                .selected_text(format!("{0}×{0} セル", self.grid))
                .show_ui(ui, |ui| {
                    for (n, label) in GRID_PRESETS {
                        let cap = colorcode::capacity(*n, colorcode::Ecc::Low, pal);
                        changed |= ui
                            .selectable_value(&mut self.grid, *n, format!("{label} — {n}×{n} / 最大 {cap} B/枚"))
                            .changed();
                    }
                });
            ui.label(
                RichText::new("画面の明るさを最大にし、コード全体 (黒枠) を正面から映してください").small().weak(),
            );
        } else {
            ui.label("QR の大きさ (1 枚あたりのデータ量)");
            egui::ComboBox::from_id_salt("chunk")
                .width(ui.available_width())
                .selected_text(format!("{} B/枚", self.chunk))
                .show_ui(ui, |ui| {
                    for (size, label) in CHUNK_PRESETS {
                        changed |=
                            ui.selectable_value(&mut self.chunk, *size, format!("{label} — {size} B/枚")).changed();
                    }
                });
        }
        ui.label("誤り訂正レベル");
        ui.horizontal(|ui| {
            for (lv, label) in [(0u8, "L"), (1, "M"), (2, "Q")] {
                changed |= ui.selectable_value(&mut self.ecc, lv, label).changed();
            }
        });
        ui.label("QR の切り替え方");
        ui.horizontal(|ui| {
            if ui.selectable_value(&mut self.auto, false, "手動 (推奨)").clicked() {
                self.playing = false;
            }
            ui.selectable_value(&mut self.auto, true, "自動");
        });
        if self.auto {
            ui.label("自動送りの速度 (枚/秒)");
            ui.add(egui::Slider::new(&mut self.fps, 1.0..=10.0).step_by(1.0));
        } else {
            ui.label(RichText::new("受信側に「✅ 受信」と出たら「次へ」で切り替えます").small().weak());
        }

        let is_img = !self.text_mode && self.loaded.as_ref().is_some_and(|l| is_shrinkable(&l.mime));
        if is_img {
            ui.label("画像の送り方");
            ui.horizontal(|ui| {
                changed |= ui.selectable_value(&mut self.shrink, false, "そのまま (無変換)").changed();
                changed |= ui.selectable_value(&mut self.shrink, true, "縮小して送る (JPEG)").changed();
            });
            if self.shrink {
                egui::ComboBox::from_id_salt("shrink").selected_text(format!("長辺 {} px", self.shrink_side)).show_ui(
                    ui,
                    |ui| {
                        for s in [800u32, 1280, 1920, 2560] {
                            changed |= ui.selectable_value(&mut self.shrink_side, s, format!("長辺 {s} px")).changed();
                        }
                    },
                );
            }
        }
        if changed {
            self.rebuild();
        }

        if let Some(s) = &self.sender {
            let len = s.len();
            ui.separator();
            ui.label(&self.summary);
            if self.auto {
                ui.label(format!("1 周 約 {:.0} 秒", (len as f32 / self.fps).ceil()));
                ui.add_space(6.0);
                let label = if self.playing { "⏸ 一時停止" } else { "▶ 自動送り開始" };
                if ui
                    .add_sized([ui.available_width(), 40.0], egui::Button::new(RichText::new(label).size(18.0)))
                    .clicked()
                {
                    self.playing = !self.playing;
                    self.last_switch = Instant::now();
                }
            }
            ui.horizontal(|ui| {
                if ui.button("◀ 戻る").clicked() {
                    self.step(-1);
                }
                if ui.button("次へ ▶").clicked() {
                    self.step(1);
                }
                if ui.button("⟲ 先頭").clicked() {
                    self.idx = 0;
                    self.last_switch = Instant::now();
                }
            });
            if ui.button(if self.fullscreen { "全画面を解除 (F11)" } else { "全画面 (F11)" }).clicked() {
                self.fullscreen = !self.fullscreen;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            }
            let keys = if self.auto {
                "Space: 再生/停止  ←→: 前後  ↑↓: 速度"
            } else {
                "Space / Enter / →: 次へ  ←: 戻る  QR クリック: 次へ"
            };
            ui.label(RichText::new(keys).small().weak());
        }
    }

    /// 前後のコードへ移動する (自動送り中は間隔をリセット)。
    fn step(&mut self, d: i64) {
        let Some(len) = self.sender.as_ref().map(|s| s.len() as i64) else { return };
        self.idx = (self.idx as i64 + d).rem_euclid(len) as usize;
        self.last_switch = Instant::now();
    }

    fn send_central(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Some(len) = self.sender.as_ref().map(|s| s.len()) else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("送信するファイルを選択するか、テキストを入力してください").size(20.0).weak());
            });
            return;
        };

        // キーボード操作 (テキスト入力中は除く)
        if !ctx.egui_wants_keyboard_input() {
            let (next, prev, space, up, down) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowRight)
                        || i.key_pressed(egui::Key::Enter)
                        || i.key_pressed(egui::Key::PageDown),
                    i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::PageUp),
                    i.key_pressed(egui::Key::Space),
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowDown),
                )
            });
            if space {
                if self.auto {
                    self.playing = !self.playing;
                    self.last_switch = Instant::now();
                } else {
                    self.step(1);
                }
            }
            if next {
                self.step(1);
            }
            if prev {
                self.step(-1);
            }
            if self.auto && up {
                self.fps = (self.fps + 1.0).min(10.0);
            }
            if self.auto && down {
                self.fps = (self.fps - 1.0).max(1.0);
            }
        }

        // 自動送り
        if self.auto && self.playing {
            let period = Duration::from_secs_f32(1.0 / self.fps.max(1.0));
            let el = self.last_switch.elapsed();
            if el >= period {
                self.idx = (self.idx + 1) % len;
                self.last_switch = Instant::now();
                ctx.request_repaint_after(period);
            } else {
                ctx.request_repaint_after(period - el);
            }
        }
        self.update_qr_texture(&ctx);

        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
        let footer_h = 150.0;
        let side = (rect.width().min(rect.height() - footer_h) - 16.0).max(64.0);
        let mut clicked_qr = false;
        let mut next = false;
        let mut prev = false;
        ui.vertical_centered(|ui| {
            ui.add_space(((rect.height() - footer_h - side) / 2.0).max(4.0));
            if let Some(tex) = &self.qr_tex {
                let resp = ui.add(egui::Image::from_texture((tex.id(), Vec2::splat(side))).sense(egui::Sense::click()));
                clicked_qr = resp.clicked();
            }
            let label = if self.idx == 0 {
                format!("#0 (情報) / {}", len - 1)
            } else {
                format!("#{} / {}", self.idx, len - 1)
            };
            ui.label(RichText::new(label).size(26.0).strong().color(Color32::BLACK));
            ui.add(egui::ProgressBar::new((self.idx + 1) as f32 / len as f32).desired_height(6.0));
            let last = self.idx + 1 == len;
            let hint = if self.auto {
                if self.playing {
                    "自動で切り替え中 — QR クリックで一時停止"
                } else {
                    "一時停止中 — QR クリックで再開"
                }
            } else if last {
                "最後のコードです。受信側で完了を確認してください"
            } else {
                "受信側に「✅ 受信」と出たら「次へ」(または QR をクリック / Space)"
            };
            ui.label(RichText::new(hint).color(Color32::DARK_GRAY));
            ui.horizontal(|ui| {
                let w = ui.available_width();
                let next_w = (w * 0.45).clamp(160.0, 360.0);
                let back_w = 110.0;
                ui.add_space(((w - next_w - back_w - 8.0) / 2.0).max(0.0));
                prev = ui.add_sized([back_w, 48.0], egui::Button::new(RichText::new("◀ 戻る").size(17.0))).clicked();
                let next_label = if last { "最初に戻る ↺" } else { "次へ ▶" };
                next = ui
                    .add_sized(
                        [next_w, 48.0],
                        egui::Button::new(RichText::new(next_label).size(20.0).strong().color(Color32::WHITE))
                            .fill(Color32::from_rgb(22, 163, 74)),
                    )
                    .clicked();
            });
        });
        if clicked_qr {
            if self.auto {
                self.playing = !self.playing;
                self.last_switch = Instant::now();
            } else {
                self.step(1);
            }
        }
        if next {
            self.step(1);
        }
        if prev {
            self.step(-1);
        }
    }

    // =========================== 受信 ===========================

    fn refresh_cameras(&mut self) {
        match list_cameras() {
            Ok(list) => {
                if list.is_empty() {
                    self.notify("カメラが見つかりません", true);
                }
                self.cameras = list;
                self.cam_sel = self.cam_sel.min(self.cameras.len().saturating_sub(1));
            }
            Err(e) => self.notify(format!("カメラ一覧を取得できません: {e}"), true),
        }
    }

    fn start_camera(&mut self, ctx: &egui::Context) {
        if self.cameras.is_empty() {
            self.refresh_cameras();
        }
        let Some((idx, _)) = self.cameras.get(self.cam_sel).cloned() else { return };
        self.stop_camera();
        self.worker = Some(CameraWorker::start(idx, ctx.clone()));
        self.status = ("カメラを起動しています…".into(), Color32::GRAY);
        self.set_waiting_banner();
    }

    fn stop_camera(&mut self) {
        if let Some(mut w) = self.worker.take() {
            w.stop();
        }
        self.cam_desc.clear();
    }

    fn poll_camera(&mut self, ctx: &egui::Context) {
        let mut msgs = Vec::new();
        if let Some(w) = &self.worker {
            while let Ok(m) = w.rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            match m {
                CamMsg::Opened(desc) => {
                    self.cam_desc = desc;
                    self.status = if self.receiver.total() == 0 {
                        ("QR コードをカメラに向けてください".into(), Color32::GRAY)
                    } else {
                        ("続きを読み取っています".into(), Color32::GRAY)
                    };
                }
                CamMsg::Error(e) => {
                    self.notify(e.clone(), true);
                    self.status = (e, Color32::LIGHT_RED);
                    self.worker = None;
                }
                CamMsg::Frame { preview, codes, decode_ms } => {
                    self.decode_ms = self.decode_ms * 0.8 + decode_ms * 0.2;
                    match &mut self.preview {
                        Some(t) => t.set(preview, TextureOptions::LINEAR),
                        None => self.preview = Some(ctx.load_texture("cam", preview, TextureOptions::LINEAR)),
                    }
                    for c in codes {
                        self.handle_code(&c, ctx);
                        if self.result.is_some() {
                            break;
                        }
                    }
                }
            }
        }
    }

    fn handle_code(&mut self, bytes: &[u8], ctx: &egui::Context) {
        let ok = Color32::from_rgb(22, 163, 74);
        let warn = Color32::from_rgb(217, 119, 6);
        let result = self.receiver.push(bytes);
        let last = self.receiver.total().saturating_sub(1);
        let expected = self.receiver.expected();
        match result {
            Ok(PushOutcome::Started { .. }) => {
                self.flash = Some((ok, Instant::now()));
                self.status = ("受信中…".into(), ok);
                self.banner = (format!("✅ #0 (情報) 受信 — 送信側で「次へ」を押してください (次: #1 / {last})"), ok);
            }
            Ok(PushOutcome::Accepted { seq, .. }) => {
                self.flash = Some((ok, Instant::now()));
                self.status = ("受信中…".into(), ok);
                self.banner =
                    (format!("✅ #{seq} 受信 — 送信側で「次へ」を押してください (次: #{} / {last})", seq + 1), ok);
            }
            Ok(PushOutcome::Completed) => {
                self.stop_camera();
                if let Some(file) = self.receiver.file().cloned() {
                    self.show_result(file, ctx);
                }
                self.status = ("受信完了 — SHA-256 検証済み".into(), ok);
                self.banner.0.clear();
            }
            Ok(PushOutcome::OutOfOrder { expected, got }) => {
                self.flash = Some((warn, Instant::now()));
                let (s, b) = if expected == 0 {
                    (
                        format!("先頭 (情報) の QR を待っています… (#{got} を検出)"),
                        format!("⚠ #{got} が映っています — 送信側で最初のコード #0 (情報) を表示してください"),
                    )
                } else {
                    (
                        format!("#{expected} を待っています… (#{got} を検出)"),
                        format!("⚠ #{got} が映っています — 送信側で「戻る」を押して #{expected} を表示してください"),
                    )
                };
                self.status = (s, warn);
                self.banner = (b, warn);
            }
            Ok(PushOutcome::Duplicate { seq }) if seq + 1 < expected => {
                self.banner =
                    (format!("#{seq} は受信済みです — 送信側で「次へ」を押して #{expected} を表示してください"), warn);
            }
            Ok(PushOutcome::OtherSession) => {
                self.status = ("別のファイルの QR です (切り替えるには「やり直す」)".into(), warn);
            }
            Ok(_) => {}
            Err(ReceiverError::Frame(qrft_core::FrameError::BadMagic)) => {
                self.status = ("このアプリの QR コードではありません".into(), warn);
            }
            Err(ReceiverError::Frame(_)) => {}
            Err(e) => {
                self.notify(format!("受信に失敗しました: {e}。最初からやり直します"), true);
                self.set_waiting_banner();
            }
        }
    }

    /// まだ何も受け取っていない時 / 再開時の案内。
    fn set_waiting_banner(&mut self) {
        let total = self.receiver.total();
        let text = if total == 0 {
            "送信側で最初のコード #0 (情報) を表示してください".to_string()
        } else {
            let e = self.receiver.expected();
            format!("送信側で #{e} を表示してください ({e} / {total} 受信済み)")
        };
        self.banner = (text, Color32::from_rgb(30, 41, 59));
    }

    fn show_result(&mut self, file: ReceivedFile, ctx: &egui::Context) {
        let image = if mime::is_previewable_image(&file.mime) {
            image::load_from_memory(&file.data).ok().map(|img| {
                let img = img.thumbnail(1600, 1600).to_rgba8();
                let ci =
                    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                ctx.load_texture("result", ci, TextureOptions::LINEAR)
            })
        } else {
            None
        };
        // メッセージは全文、テキストファイルは先頭のみ表示
        let limit = if mime::is_message(&file.mime) { file.data.len() } else { file.data.len().min(20_000) };
        let text = mime::is_text(&file.mime).then(|| String::from_utf8_lossy(&file.data[..limit]).into_owned());
        self.result = Some(Shown { file, image, text, saved_to: None });
    }

    fn save_result(&mut self) {
        let Some(r) = &mut self.result else { return };
        let dialog = rfd::FileDialog::new().set_title("保存先").set_file_name(&r.file.name);
        if let Some(path) = dialog.save_file() {
            match std::fs::write(&path, &r.file.data) {
                Ok(()) => {
                    r.saved_to = Some(path.clone());
                    self.notify(format!("保存しました: {}", path.display()), false);
                }
                Err(e) => self.notify(format!("保存に失敗しました: {e}"), true),
            }
        }
    }

    fn reset_receive(&mut self) {
        self.receiver.reset();
        self.result = None;
        self.status = ("QR コードをカメラに向けてください".into(), Color32::GRAY);
        self.set_waiting_banner();
    }

    fn recv_side(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.heading("受信 (カメラ読み取り)");
        ui.add_space(4.0);
        if self.cameras.is_empty() && self.worker.is_none() {
            ui.horizontal(|ui| {
                if ui.button("🔍 カメラを検索").clicked() {
                    self.refresh_cameras();
                }
            });
        } else {
            egui::ComboBox::from_id_salt("cam")
                .width(ui.available_width())
                .selected_text(self.cameras.get(self.cam_sel).map(|c| c.1.as_str()).unwrap_or("-"))
                .show_ui(ui, |ui| {
                    for (i, (_, name)) in self.cameras.iter().enumerate() {
                        ui.selectable_value(&mut self.cam_sel, i, name);
                    }
                });
        }
        ui.add_space(4.0);
        if self.worker.is_none() {
            if ui
                .add_sized([ui.available_width(), 40.0], egui::Button::new(RichText::new("📷 カメラ開始").size(18.0)))
                .clicked()
            {
                if self.result.is_some() {
                    self.reset_receive();
                }
                self.start_camera(&ctx);
            }
        } else if ui.add_sized([ui.available_width(), 32.0], egui::Button::new("■ 停止")).clicked() {
            self.stop_camera();
            self.status = ("停止中 (受信済みの分は保持されています)".into(), Color32::GRAY);
        }
        if !self.cam_desc.is_empty() {
            ui.label(RichText::new(&self.cam_desc).small().weak());
        }
        ui.separator();

        ui.label(RichText::new(&self.status.0).color(self.status.1).strong());
        let total = self.receiver.total();
        if total > 0 {
            if let Some(h) = self.receiver.header() {
                ui.label(format!("{} ({})", h.name, human_size(h.original_size)));
            }
            ui.add(egui::ProgressBar::new(self.receiver.progress()).text(format!(
                "{} / {}",
                self.receiver.received(),
                total
            )));
        }
        if self.worker.is_some() {
            ui.label(RichText::new(format!("解析 {:.0} ms/枚", self.decode_ms)).small().weak());
        }
        ui.add_space(6.0);
        if ui.button("↺ やり直す").clicked() {
            self.reset_receive();
        }
    }

    fn recv_central(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.result.is_some() {
            self.result_view(ui);
            return;
        }
        let Some(tex) = &self.preview else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("「カメラ開始」を押して、スマートフォン等に表示した QR コードを映してください")
                        .size(18.0)
                        .weak(),
                );
            });
            return;
        };
        // 下に合図を出す分の高さを空けておく
        let avail = ui.available_size() - Vec2::new(0.0, 90.0);
        let ts = tex.resolution_vec2();
        let scale = (avail.x / ts.x).min(avail.y / ts.y);
        let size = ts * scale;
        ui.vertical_centered(|ui| {
            let r = ui.add(egui::Image::from_texture((tex.id(), size)));
            if let Some((c, t)) = self.flash
                && t.elapsed() < Duration::from_millis(250)
            {
                ui.painter().rect_stroke(r.rect, 4.0, egui::Stroke::new(6.0, c), egui::StrokeKind::Inside);
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            // 合図を映像のすぐ下に大きく表示 (QR を隠さないように重ねない)
            if self.worker.is_some() && !self.banner.0.is_empty() {
                ui.add_space(8.0);
                egui::Frame::new().fill(self.banner.1).corner_radius(12.0).inner_margin(12.0).show(ui, |ui| {
                    ui.set_width(size.x - 24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(&self.banner.0).size(22.0).strong().color(Color32::WHITE));
                    });
                });
            }
        });
    }

    fn result_view(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        let mut again = false;
        let Some(r) = &self.result else { return };
        let is_message = mime::is_message(&r.file.mime);
        let mut copied = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            if is_message {
                ui.heading("💬 テキストを受信");
                let chars = r.text.as_deref().map(|t| t.chars().count()).unwrap_or(0);
                ui.label(format!("{chars} 文字 · {} · SHA-256 検証済み", human_size(r.file.data.len() as u64)));
            } else {
                ui.heading("✅ 受信完了");
                ui.label(RichText::new(&r.file.name).size(18.0).strong());
                ui.label(format!("{} · {} · SHA-256 検証済み", human_size(r.file.data.len() as u64), r.file.mime));
            }
            if let Some(p) = &r.saved_to {
                ui.label(RichText::new(format!("保存先: {}", p.display())).color(Color32::from_rgb(34, 197, 94)));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if r.text.is_some()
                    && ui.add(egui::Button::new(RichText::new("📋 テキストをコピー").size(18.0))).clicked()
                {
                    ui.ctx().copy_text(String::from_utf8_lossy(&r.file.data).into_owned());
                    copied = true;
                }
                let save_label =
                    if is_message { "💾 .txt として保存…" } else { "💾 名前を付けて保存…" };
                save = ui.add(egui::Button::new(RichText::new(save_label).size(18.0))).clicked();
                again = ui.add(egui::Button::new(RichText::new("📷 続けて受信").size(18.0))).clicked();
            });
            ui.add_space(8.0);
            if let Some(tex) = &r.image {
                let ts = tex.resolution_vec2();
                let w = ui.available_width().min(ts.x);
                ui.add(egui::Image::from_texture((tex.id(), ts * (w / ts.x))));
            }
            if let Some(t) = &r.text {
                let mut view = t.as_str();
                let edit = egui::TextEdit::multiline(&mut view).desired_width(f32::INFINITY);
                ui.add(if is_message { edit.font(egui::TextStyle::Body) } else { edit.code_editor() });
            }
        });
        if copied {
            self.notify("クリップボードにコピーしました", false);
        }
        if save {
            self.save_result();
        }
        if again {
            let ctx = ui.ctx().clone();
            self.reset_receive();
            self.start_camera(&ctx);
        }
    }
}

fn is_shrinkable(m: &str) -> bool {
    matches!(m, "image/png" | "image/jpeg" | "image/webp" | "image/bmp")
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // ドラッグ＆ドロップ
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(f) = dropped.into_iter().next() {
            self.mode = Mode::Send;
            let path = f.path().to_path_buf();
            if path.is_file() {
                self.load_path(path);
            } else {
                match f.bytes() {
                    Ok(b) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "file.bin".into());
                        self.load_bytes(name, b);
                    }
                    Err(e) => self.notify(format!("ファイルを読み込めません: {e}"), true),
                }
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }

        self.poll_camera(&ctx);

        if !self.fullscreen {
            egui::Panel::top("top").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("QR File Transfer");
                    ui.add_space(16.0);
                    let prev = self.mode;
                    ui.selectable_value(&mut self.mode, Mode::Send, RichText::new("📤 送信 (QR 表示)").size(16.0));
                    ui.selectable_value(&mut self.mode, Mode::Recv, RichText::new("📷 受信 (読み取り)").size(16.0));
                    if prev != self.mode {
                        self.playing = false;
                        if self.mode == Mode::Send {
                            self.stop_camera();
                        }
                    }
                    if let Some((m, err, t)) = &self.message
                        && t.elapsed() < Duration::from_secs(6)
                    {
                        ui.add_space(16.0);
                        ui.label(RichText::new(m).color(if *err { Color32::LIGHT_RED } else { Color32::LIGHT_GREEN }));
                        ctx.request_repaint_after(Duration::from_secs(1));
                    }
                });
            });
            egui::Panel::left("side").resizable(true).default_size(300.0).show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| match self.mode {
                    Mode::Send => self.send_side(ui),
                    Mode::Recv => self.recv_side(ui),
                });
            });
        }

        egui::CentralPanel::default_margins().show(ui, |ui| match self.mode {
            Mode::Send => self.send_central(ui),
            Mode::Recv => self.recv_central(ui),
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_camera();
    }
}
