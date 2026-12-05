//! カメラ取り込み + QR 解析スレッド (nokhwa: Windows では Media Foundation)。

use nokhwa::Camera;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::Instant;

/// 解析時の長辺の上限 (px)
const ANALYZE_MAX: usize = 1280;
/// プレビューの長辺の上限 (px)
const PREVIEW_MAX: usize = 640;

pub enum CamMsg {
    Opened(String),
    Frame { preview: egui::ColorImage, codes: Vec<Vec<u8>>, decode_ms: f32 },
    Error(String),
}

pub struct CameraWorker {
    stop: Arc<AtomicBool>,
    pub rx: Receiver<CamMsg>,
    handle: Option<JoinHandle<()>>,
}

pub fn list_cameras() -> Result<Vec<(CameraIndex, String)>, String> {
    let backend = nokhwa::native_api_backend().ok_or("この OS ではカメラ API を利用できません")?;
    let list = nokhwa::query(backend).map_err(|e| e.to_string())?;
    Ok(list.into_iter().map(|c| (c.index().clone(), c.human_name())).collect())
}

impl CameraWorker {
    pub fn start(index: CameraIndex, ctx: egui::Context) -> CameraWorker {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(2);
        let stop2 = stop.clone();
        let handle = std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                if let Err(e) = run(index, &tx, &stop2, &ctx) {
                    let _ = tx.send(CamMsg::Error(e));
                    ctx.request_repaint();
                }
            })
            .ok();
        CameraWorker { stop, rx, handle }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for CameraWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn open(index: &CameraIndex) -> Result<Camera, String> {
    // 1080p 付近を優先。だめなら何でもよいので開く。
    let tries = [
        RequestedFormatType::Closest(CameraFormat::new(Resolution::new(1920, 1080), FrameFormat::MJPEG, 30)),
        RequestedFormatType::Closest(CameraFormat::new(Resolution::new(1280, 720), FrameFormat::YUYV, 30)),
        RequestedFormatType::AbsoluteHighestFrameRate,
        RequestedFormatType::None,
    ];
    let mut last = String::new();
    for t in tries {
        match Camera::new(index.clone(), RequestedFormat::new::<RgbFormat>(t)) {
            Ok(mut cam) => match cam.open_stream() {
                Ok(()) => return Ok(cam),
                Err(e) => last = e.to_string(),
            },
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("カメラを開けません: {last}"))
}

fn run(index: CameraIndex, tx: &SyncSender<CamMsg>, stop: &AtomicBool, ctx: &egui::Context) -> Result<(), String> {
    let mut cam = open(&index)?;
    let fmt = cam.camera_format();
    let _ = tx.send(CamMsg::Opened(format!(
        "{} ({} {}fps {})",
        cam.info().human_name(),
        fmt.resolution(),
        fmt.frame_rate(),
        fmt.format()
    )));
    let mut errors = 0;
    while !stop.load(Ordering::Relaxed) {
        let buf = match cam.frame() {
            Ok(b) => b,
            Err(e) => {
                errors += 1;
                if errors > 50 {
                    return Err(format!("フレームを取得できません: {e}"));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
        };
        errors = 0;
        let res = buf.resolution();
        let (w, h) = (res.width() as usize, res.height() as usize);
        let Some(luma) = to_luma(buf.buffer(), w, h, buf.source_frame_format()) else { continue };

        let t0 = Instant::now();
        let (aw, ah, alum) = downscale(&luma, w, h, ANALYZE_MAX);
        let codes = qrft_core::qr::decode_luma(aw, ah, &alum);
        let decode_ms = t0.elapsed().as_secs_f32() * 1000.0;

        let (pw, ph, plum) = downscale(&luma, w, h, PREVIEW_MAX);
        let preview = egui::ColorImage::from_gray([pw, ph], &plum);
        match tx.try_send(CamMsg::Frame { preview, codes, decode_ms }) {
            Ok(()) => {}
            Err(TrySendError::Full(CamMsg::Frame { codes, decode_ms, preview })) if !codes.is_empty() => {
                // 読み取れた QR は取りこぼさない
                if tx.send(CamMsg::Frame { preview, codes, decode_ms }).is_err() {
                    break;
                }
            }
            Err(TrySendError::Disconnected(_)) => break,
            Err(_) => {}
        }
        ctx.request_repaint();
    }
    let _ = cam.stop_stream();
    Ok(())
}

/// カメラのピクセル形式から輝度 (グレースケール) を取り出す。
fn to_luma(buf: &[u8], w: usize, h: usize, fmt: FrameFormat) -> Option<Vec<u8>> {
    let n = w * h;
    match fmt {
        FrameFormat::GRAY => buf.get(..n).map(<[u8]>::to_vec),
        FrameFormat::YUYV => {
            if buf.len() < n * 2 {
                return None;
            }
            Some(buf[..n * 2].iter().step_by(2).copied().collect())
        }
        FrameFormat::NV12 => buf.get(..n).map(<[u8]>::to_vec),
        FrameFormat::RAWRGB | FrameFormat::RAWBGR => {
            if buf.len() < n * 3 {
                return None;
            }
            Some(
                buf[..n * 3]
                    .chunks_exact(3)
                    .map(|p| ((p[0] as u32 + 2 * p[1] as u32 + p[2] as u32) / 4) as u8)
                    .collect(),
            )
        }
        FrameFormat::MJPEG => {
            let img = image::load_from_memory_with_format(buf, image::ImageFormat::Jpeg).ok()?;
            let g = img.to_luma8();
            if g.width() as usize != w || g.height() as usize != h {
                return None;
            }
            Some(g.into_raw())
        }
    }
}

/// 面積平均で長辺が `max` 以下になるよう縮小する。
fn downscale(src: &[u8], w: usize, h: usize, max: usize) -> (usize, usize, Vec<u8>) {
    let f = w.max(h).div_ceil(max).max(1);
    if f == 1 {
        return (w, h, src.to_vec());
    }
    let (ow, oh) = (w / f, h / f);
    let mut out = vec![0u8; ow * oh];
    let area = (f * f) as u32;
    for oy in 0..oh {
        for ox in 0..ow {
            let mut s = 0u32;
            for dy in 0..f {
                let row = (oy * f + dy) * w + ox * f;
                s += src[row..row + f].iter().map(|&v| v as u32).sum::<u32>();
            }
            out[oy * ow + ox] = (s / area) as u8;
        }
    }
    (ow, oh, out)
}
