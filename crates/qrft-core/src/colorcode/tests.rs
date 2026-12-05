//! カラーコードのテスト。カメラ撮影を模擬した画像 (射影歪み・ボケ・明るさムラ・色かぶり・ノイズ) で検証する。

use super::detect::{Homography, Pt};
use super::*;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
    fn f(&mut self) -> f32 {
        self.next() as f32 / u32::MAX as f32 * 65536.0 % 1.0
    }
    #[allow(dead_code)]
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * (self.next() % 10_000) as f32 / 10_000.0
    }
}

fn payload(len: usize, seed: u64) -> Vec<u8> {
    let mut r = Rng(seed | 1);
    (0..len).map(|_| r.next() as u8).collect()
}

#[derive(Clone, Copy)]
struct Cam {
    size: usize,
    /// コード (余白込み) が画像に占める割合
    fill: f32,
    angle_deg: f32,
    /// 台形歪みの強さ
    persp: f32,
    blur: bool,
    /// 明るさ (左端, 右端) の倍率
    light: (f32, f32),
    /// チャンネルごとの倍率 (色かぶり)
    cast: [f32; 3],
    /// 彩度の低下 (0 = そのまま)
    desat: f32,
    noise: f32,
    /// 追加のボケ (ボックスブラーを何回かけるか、半径 px)
    defocus: (usize, usize),
    /// 色差の間引き (YUV420 相当なら 2)
    chroma_sub: usize,
    /// 樽型歪み係数
    barrel: f32,
    /// チャンネル間の混ざり
    crosstalk: f32,
}

impl Default for Cam {
    fn default() -> Self {
        Cam {
            size: 900,
            fill: 0.8,
            angle_deg: 0.0,
            persp: 0.0,
            blur: false,
            light: (1.0, 1.0),
            cast: [1.0, 1.0, 1.0],
            desat: 0.0,
            noise: 0.0,
            defocus: (0, 0),
            chroma_sub: 1,
            barrel: 0.0,
            crosstalk: 0.0,
        }
    }
}

/// カメラで画面を撮影した画像を模擬する。
fn shoot(code: &ColorCode, cam: Cam, seed: u64) -> Vec<u8> {
    let mut rng = Rng(seed * 7919 + 13);
    let w = cam.size;
    let m = code.size_with_quiet() as f32;
    let half = w as f32 * cam.fill / 2.0;
    let (c, s) = (cam.angle_deg.to_radians().cos(), cam.angle_deg.to_radians().sin());
    let ctr = w as f32 / 2.0;
    let mut corners = [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| {
        let (x, y) = (x * half, y * half);
        Pt { x: ctr + x * c - y * s, y: ctr + x * s + y * c }
    });
    // 台形歪み: 上辺を縮める
    for p in corners.iter_mut().take(2) {
        p.x = ctr + (p.x - ctr) * (1.0 - cam.persp);
    }
    let inv = Homography::square_to_quad(&corners).inverse().unwrap();
    let screen_margin = 0.06; // コードの周りにも画面 (白) が少し見える

    let mut img = vec![0f32; w * w * 3];
    let ss = 3; // スーパーサンプリング
    for y in 0..w {
        for x in 0..w {
            let mut acc = [0f32; 3];
            for sy in 0..ss {
                for sx in 0..ss {
                    let fx = x as f32 + (sx as f32 + 0.5) / ss as f32;
                    let fy = y as f32 + (sy as f32 + 0.5) / ss as f32;
                    // 樽型歪み (画像中心からの距離に応じて外側へずらす)
                    let (nx, ny) = ((fx - ctr) / ctr, (fy - ctr) / ctr);
                    let k = 1.0 + cam.barrel * (nx * nx + ny * ny);
                    let (u, v) = inv.apply(ctr + nx * ctr * k, ctr + ny * ctr * k);
                    let rgb = if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                        code.module_rgb((u * m) as usize, (v * m) as usize)
                    } else if u > -screen_margin
                        && u < 1.0 + screen_margin
                        && v > -screen_margin
                        && v < 1.0 + screen_margin
                    {
                        [255, 255, 255]
                    } else {
                        [30, 30, 35] // 画面の外 (暗い背景)
                    };
                    for k in 0..3 {
                        acc[k] += rgb[k] as f32;
                    }
                }
            }
            for k in 0..3 {
                img[(y * w + x) * 3 + k] = acc[k] / (ss * ss) as f32;
            }
        }
    }
    if cam.blur {
        let src = img.clone();
        for y in 1..w - 1 {
            for x in 1..w - 1 {
                for k in 0..3 {
                    let mut s = 0.0;
                    for dy in 0..3 {
                        for dx in 0..3 {
                            s += src[((y + dy - 1) * w + x + dx - 1) * 3 + k];
                        }
                    }
                    img[(y * w + x) * 3 + k] = s / 9.0;
                }
            }
        }
    }
    // ピンボケ (ボックスブラーの繰り返しでガウスぼかしを近似)
    for _ in 0..cam.defocus.0 {
        let r = cam.defocus.1 as isize;
        for pass in 0..2 {
            let src = img.clone();
            for y in 0..w as isize {
                for x in 0..w as isize {
                    for k in 0..3 {
                        let mut s = 0.0;
                        let mut cnt = 0.0;
                        for d in -r..=r {
                            let (xx, yy) = if pass == 0 { (x + d, y) } else { (x, y + d) };
                            if xx >= 0 && yy >= 0 && xx < w as isize && yy < w as isize {
                                s += src[((yy as usize) * w + xx as usize) * 3 + k];
                                cnt += 1.0;
                            }
                        }
                        img[(y as usize * w + x as usize) * 3 + k] = s / cnt;
                    }
                }
            }
        }
    }
    // チャンネル間の混ざり
    if cam.crosstalk > 0.0 {
        let a = cam.crosstalk;
        for px in img.chunks_exact_mut(3) {
            let (r, g, b) = (px[0], px[1], px[2]);
            px[0] = r * (1.0 - a) + (g * 0.7 + b * 0.3) * a;
            px[1] = g * (1.0 - a) + (r * 0.5 + b * 0.5) * a;
            px[2] = b * (1.0 - a) + (g * 0.7 + r * 0.3) * a;
        }
    }
    // 色差の間引き (Y はそのまま、Cb/Cr をブロック平均)
    if cam.chroma_sub > 1 {
        let c = cam.chroma_sub;
        for by in (0..w).step_by(c) {
            for bx in (0..w).step_by(c) {
                let (mut cb, mut cr, mut cnt) = (0.0f32, 0.0f32, 0.0f32);
                for y in by..(by + c).min(w) {
                    for x in bx..(bx + c).min(w) {
                        let p = &img[(y * w + x) * 3..(y * w + x) * 3 + 3];
                        let yv = 0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2];
                        cb += p[2] - yv;
                        cr += p[0] - yv;
                        cnt += 1.0;
                    }
                }
                let (cb, cr) = (cb / cnt, cr / cnt);
                for y in by..(by + c).min(w) {
                    for x in bx..(bx + c).min(w) {
                        let p = &mut img[(y * w + x) * 3..(y * w + x) * 3 + 3];
                        let yv = 0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2];
                        let r = yv + cr;
                        let b = yv + cb;
                        let g = (yv - 0.299 * r - 0.114 * b) / 0.587;
                        p[0] = r;
                        p[1] = g;
                        p[2] = b;
                    }
                }
            }
        }
    }
    let mut out = vec![0u8; w * w * 3];
    for y in 0..w {
        for x in 0..w {
            let lf = cam.light.0 + (cam.light.1 - cam.light.0) * x as f32 / w as f32;
            let px = &img[(y * w + x) * 3..(y * w + x) * 3 + 3];
            let gray = (px[0] + px[1] + px[2]) / 3.0;
            for k in 0..3 {
                let v = px[k] * (1.0 - cam.desat) + gray * cam.desat;
                let v = v * cam.cast[k] * lf + 12.0 + (rng.f() - 0.5) * 2.0 * cam.noise;
                out[(y * w + x) * 3 + k] = v.clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

fn roundtrip(n: usize, ecc: Ecc, cam: Cam, seed: u64) -> Option<Decoded> {
    let data = payload(capacity(n, ecc, Palette::Eight), seed);
    let code = encode(&data, n, ecc, Palette::Eight).unwrap();
    let img = shoot(&code, cam, seed);
    let d = decode(&ImageView::rgb(cam.size, cam.size, &img))?;
    assert_eq!(d.data, data, "decoded data mismatch");
    Some(d)
}

#[test]
fn capacity_is_much_larger_than_qr() {
    // 同じモジュール数の QR (バージョン 20 = 97 モジュール, L) は 858 バイト
    let c = capacity(96, Ecc::Low, Palette::Eight);
    assert!(c > 858 * 2, "capacity {c}");
    for &n in GRID_SIZES {
        for ecc in [Ecc::Low, Ecc::Medium, Ecc::High] {
            assert!(capacity(n, ecc, Palette::Eight) > 0);
        }
    }
}

#[test]
fn clean_image() {
    for &n in &[32usize, 64, 128] {
        let data = payload(capacity(n, Ecc::Medium, Palette::Eight) / 2, n as u64);
        let code = encode(&data, n, Ecc::Medium, Palette::Eight).unwrap();
        let scale = 900 / code.size_with_quiet();
        let (side, rgba) = code.render_rgba(scale);
        // 余白の外に暗い背景を足す
        let w = side + 40;
        let mut img = vec![20u8; w * w * 4];
        for y in 0..side {
            img[((y + 20) * w + 20) * 4..((y + 20) * w + 20 + side) * 4]
                .copy_from_slice(&rgba[y * side * 4..(y + 1) * side * 4]);
        }
        let d = decode(&ImageView::rgba(w, w, &img)).expect("decode");
        assert_eq!(d.data, data);
        assert_eq!(d.n, n);
        assert_eq!(d.corrected, 0);
    }
}

#[test]
fn rotations_and_mirror() {
    for angle in [90.0f32, 180.0, 270.0, 12.0, -25.0] {
        let cam = Cam { angle_deg: angle, ..Default::default() };
        assert!(roundtrip(48, Ecc::Medium, cam, angle as u64 + 1000).is_some(), "angle {angle}");
    }
    // 鏡像 (インカメラ等)
    let data = payload(100, 5);
    let code = encode(&data, 48, Ecc::Medium, Palette::Eight).unwrap();
    let n = code.n;
    let mut mirrored = code.clone();
    for r in 0..n {
        for c in 0..n {
            mirrored.cells[r * n + c] = code.cells[r * n + (n - 1 - c)];
        }
    }
    let img = shoot(&mirrored, Cam::default(), 5);
    assert_eq!(decode(&ImageView::rgb(900, 900, &img)).unwrap().data, data);
}

#[test]
fn harsh_camera_conditions() {
    let cases = [
        // 暗い + 片側だけ明るい + 色かぶり
        Cam { light: (0.35, 1.0), cast: [1.0, 0.8, 0.6], noise: 10.0, blur: true, ..Default::default() },
        // 傾き + 台形歪み + 彩度低下
        Cam { angle_deg: 8.0, persp: 0.08, desat: 0.35, noise: 8.0, blur: true, ..Default::default() },
        // 暗い画面 (明るさ半分) + 青かぶり
        Cam { light: (0.5, 0.45), cast: [0.7, 0.85, 1.2], noise: 6.0, ..Default::default() },
        // 小さく写っている
        Cam { fill: 0.55, angle_deg: -6.0, blur: true, noise: 5.0, ..Default::default() },
    ];
    for (i, cam) in cases.iter().enumerate() {
        for &n in &[48usize, 64, 80] {
            let d = roundtrip(n, Ecc::Medium, *cam, (i * 100 + n) as u64);
            assert!(d.is_some(), "case {i} n {n} failed");
        }
    }
}

#[test]
fn rejects_non_code_images() {
    let mut rng = Rng(99);
    let img: Vec<u8> = (0..400 * 400 * 3).map(|_| rng.next() as u8).collect();
    assert!(decode(&ImageView::rgb(400, 400, &img)).is_none());
    let white = vec![255u8; 300 * 300 * 3];
    assert!(decode(&ImageView::rgb(300, 300, &white)).is_none());
}

/// 条件をランダムに厳しくしたときの成功率と処理時間 (`cargo test --release -- --ignored --nocapture stress`)。
#[test]
#[ignore]
fn stress() {
    let pals: Vec<Palette> = match std::env::var("PAL").as_deref() {
        Ok("4") => vec![Palette::Four],
        Ok("8") => vec![Palette::Eight],
        _ => vec![Palette::Four, Palette::Eight],
    };
    for &n in &[48usize, 64, 80, 96, 112, 128] {
        for (pal, ecc) in pals.iter().flat_map(|&p| [(p, Ecc::Low), (p, Ecc::Medium)]) {
            let mut ok = 0;
            let mut corrected = 0;
            let mut time = 0.0;
            let trials = 10;
            for t in 0..trials {
                let mut r = Rng(1000 + t as u64 * 31 + n as u64);
                let cam = Cam {
                    size: 960,
                    fill: r.range(0.6, 0.9),
                    angle_deg: r.range(-20.0, 20.0),
                    persp: r.range(0.0, 0.1),
                    blur: r.next().is_multiple_of(2),
                    light: (r.range(0.35, 1.0), r.range(0.35, 1.0)),
                    cast: [r.range(0.7, 1.15), r.range(0.7, 1.15), r.range(0.7, 1.15)],
                    desat: r.range(0.0, 0.4),
                    noise: r.range(0.0, 14.0),
                    // 実機に近い劣化: モジュール幅の 3〜4 割程度のボケ・色差間引き・樽型歪み・混色
                    defocus: (2, ((960.0 * 0.75 / (n + 10) as f32) * r.range(0.15, 0.3)).round() as usize),
                    chroma_sub: 2,
                    barrel: r.range(0.0, 0.03),
                    crosstalk: r.range(0.05, 0.25),
                };
                let data = payload(capacity(n, ecc, pal), t as u64);
                let code = encode(&data, n, ecc, pal).unwrap();
                let img = shoot(&code, cam, t as u64);
                let t0 = std::time::Instant::now();
                let d = decode(&ImageView::rgb(cam.size, cam.size, &img));
                time += t0.elapsed().as_secs_f64() * 1000.0;
                if let Some(d) = d {
                    assert_eq!(d.data, data);
                    ok += 1;
                    corrected += d.corrected;
                }
            }
            println!(
                "n={n:3} {pal:?} {ecc:?}: 容量 {:5} B  成功 {ok}/{trials}  平均訂正 {:.1} B  平均 {:.1} ms",
                capacity(n, ecc, pal),
                corrected as f32 / ok.max(1) as f32,
                time / trials as f64
            );
        }
    }
}

#[test]
#[ignore]
fn diagnose() {
    let n = 96;
    for (label, barrel, defocus, cross) in
        [("基準", 0.0, 0.25, 0.0), ("樽型 2%", 0.02, 0.25, 0.0), ("ボケ強", 0.0, 0.4, 0.0), ("混色", 0.0, 0.25, 0.25)]
    {
        let mut ok = 0;
        let mut corr = 0;
        for t in 0..8u64 {
            let cam = Cam {
                size: 960,
                fill: 0.75,
                defocus: (2, ((960.0 * 0.75 / (n + 10) as f32) * defocus).round() as usize),
                chroma_sub: 2,
                barrel,
                crosstalk: cross,
                noise: 6.0,
                ..Default::default()
            };
            if let Some(d) = roundtrip(n, Ecc::Low, cam, t + 77) {
                ok += 1;
                corr += d.corrected;
            }
        }
        println!("{label}: 成功 {ok}/8  訂正 {corr}");
    }
}

#[test]
#[ignore]
fn diagnose_failures() {
    for &n in &[96usize, 128] {
        for t in 0..10 {
            let mut r = Rng(1000 + t as u64 * 31 + n as u64);
            let cam = Cam {
                size: 960,
                fill: r.range(0.6, 0.9),
                angle_deg: r.range(-20.0, 20.0),
                persp: r.range(0.0, 0.1),
                blur: r.next().is_multiple_of(2),
                light: (r.range(0.35, 1.0), r.range(0.35, 1.0)),
                cast: [r.range(0.7, 1.15), r.range(0.7, 1.15), r.range(0.7, 1.15)],
                desat: r.range(0.0, 0.4),
                noise: r.range(0.0, 14.0),
                defocus: (2, ((960.0 * 0.75 / (n + 10) as f32) * r.range(0.15, 0.3)).round() as usize),
                chroma_sub: 2,
                barrel: r.range(0.0, 0.03),
                crosstalk: r.range(0.05, 0.25),
            };
            let data = payload(capacity(n, Ecc::Low, Palette::Eight), t as u64);
            let code = encode(&data, n, Ecc::Low, Palette::Eight).unwrap();
            let img = shoot(&code, cam, t as u64);
            let view = ImageView::rgb(cam.size, cam.size, &img);
            let ok = decode(&view).is_some();
            let Some(q) = detect::find_code(&view) else {
                println!(
                    "n={n} t={t}: 検出失敗 fill={:.2} angle={:.1} barrel={:.3}",
                    cam.fill, cam.angle_deg, cam.barrel
                );
                continue;
            };
            let lv = sample_levels(&view, &q, n).unwrap();
            let errs: Vec<usize> = ISI_ALPHAS
                .iter()
                .map(|&a| classify(&lv, n, a, Palette::Eight).iter().zip(&code.cells).filter(|(x, y)| x != y).count())
                .collect();
            println!(
                "n={n} t={t}: ok={ok} セル誤り {:?} / {} module={:.1}px blur_r={} barrel={:.3} light={:.2},{:.2} noise={:.0} desat={:.2} xt={:.2}",
                errs,
                n * n,
                q.mean_side() / (n + 4) as f32,
                cam.defocus.1,
                cam.barrel,
                cam.light.0,
                cam.light.1,
                cam.noise,
                cam.desat,
                cam.crosstalk
            );
        }
    }
}

/// 色が崩れる条件 (彩度低下・混色・色かぶり・ノイズ) での 4 色 / 8 色の比較
/// (`cargo test --release -- --ignored --nocapture color_stress`)。
#[test]
#[ignore]
fn color_stress() {
    for &(desat, xt, noise) in &[(0.4f32, 0.25f32, 14.0f32), (0.55, 0.32, 20.0), (0.65, 0.38, 26.0), (0.75, 0.45, 32.0)]
    {
        for &n in &[64usize, 80] {
            for pal in [Palette::Four, Palette::Eight] {
                let (mut ok, trials) = (0, 12);
                for t in 0..trials {
                    let mut r = Rng(5000 + t as u64 * 17 + n as u64);
                    let cam = Cam {
                        size: 960,
                        fill: r.range(0.7, 0.9),
                        angle_deg: r.range(-10.0, 10.0),
                        persp: r.range(0.0, 0.05),
                        blur: true,
                        light: (r.range(0.4, 1.0), r.range(0.4, 1.0)),
                        cast: [r.range(0.6, 1.2), r.range(0.6, 1.2), r.range(0.6, 1.2)],
                        desat,
                        noise,
                        defocus: (2, ((960.0 * 0.8 / (n + 10) as f32) * 0.2).round() as usize),
                        chroma_sub: 2,
                        barrel: 0.0,
                        crosstalk: xt,
                    };
                    let data = payload(capacity(n, Ecc::Medium, pal), t as u64);
                    let code = encode(&data, n, Ecc::Medium, pal).unwrap();
                    let img = shoot(&code, cam, t as u64);
                    if let Some(d) = decode(&ImageView::rgb(cam.size, cam.size, &img)) {
                        assert_eq!(d.data, data);
                        ok += 1;
                    }
                }
                println!("desat {desat} 混色 {xt} ノイズ {noise}: n={n} {pal:?} 成功 {ok}/{trials}");
            }
        }
    }
}
