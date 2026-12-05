//! 高密度カラーコード (独自フォーマット "QFC1")。
//!
//! QR コードが 1 モジュール = 1 ビット (白/黒) なのに対し、
//! **4 色セル (2 ビット/セル: 黒・赤・シアン・白)** または RGB の各チャンネルを 1 ビットとして使う
//! **8 色セル (3 ビット/セル)** で、同じ面積に約 2〜3 倍の情報を載せる。
//!
//! ```text
//! ┌──────────────────────────┐  白の余白 (QUIET = 3 モジュール)
//! │ ████████████████████████ │  黒枠 (BORDER = 2 モジュール): 位置検出用
//! │ ██┌──────────────────┐██ │
//! │ ██│ N×N の色セル       │██ │  各セル 2〜3 ビット (4 色 / 8 色)
//! │ ██└──────────────────┘██ │
//! │ ████████████████████████ │
//! └──────────────────────────┘
//! ```
//!
//! ## 明るさ・色かぶりへの耐性
//! - 各セルの色を擬似乱数で XOR 攪拌 (whitening) し、どの領域でも各チャンネルの 0/1 がほぼ半々になるようにする
//! - 受信側は 8×8 セルのタイルごと・チャンネルごとに 2 クラス分割 (大津法と同等の 2-means) でしきい値を決める
//!   → 画面の明暗ムラ・ホワイトバランス・色かぶりに局所的に追従する (基準色パッチ不要)
//! - さらにチャンネル間の混色を線形モデルで推定して打ち消し (`unmix`)、各色の実際の観測値に最も近い色へ
//!   割り当て直す (`refine_centroids`)
//!
//! ## 位置検出
//! 黒枠の外周 4 辺に直線を当てはめて四隅を求め、射影変換 (ホモグラフィ) で各セル中心を標本化する。
//! 制約: コード全体がカメラ画像内に収まり、傾きはおおむね ±30° 以内。90° 単位の回転と鏡像は自動判別する。
//!
//! ## 符号化
//! - 先頭 16 バイト: ヘッダ (マジック・版・グリッドサイズ・誤り訂正レベル・データ長) + RS パリティ 8 バイト
//! - 続いてデータを最大 255 バイトの Reed-Solomon ブロックに分割し、バイト単位でインターリーブ

mod detect;

use crate::rs;
pub use detect::{ImageView, Quad};

/// 黒枠の太さ (モジュール)
pub const BORDER: usize = 2;
/// 白い余白の幅 (モジュール)
pub const QUIET: usize = 3;
/// 色数 (1 セルあたりのビット数)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Palette {
    /// 4 色 (2 ビット/セル): 色の差が大きく、読み取りが安定する
    Four,
    /// 8 色 (3 ビット/セル): 高密度
    Eight,
}

impl Palette {
    pub fn bits(self) -> usize {
        match self {
            Palette::Four => 2,
            Palette::Eight => 3,
        }
    }
    fn magic(self) -> u8 {
        match self {
            Palette::Four => 0xC4,
            Palette::Eight => 0xC5,
        }
    }
    /// セル値 → PALETTE の番号
    fn color_index(self, v: u8) -> u8 {
        match self {
            Palette::Eight => v,
            // 2 ビットをそれぞれチャンネルの組に割り当てる
            Palette::Four => {
                (if v & 1 != 0 { FOUR_GROUPS[0] } else { 0 }) | (if v & 2 != 0 { FOUR_GROUPS[1] } else { 0 })
            }
        }
    }
}

/// 4 色モードで各ビットが点灯させるチャンネル (bit0=R, bit1=G, bit2=B のマスク)。
/// R と G+B → 黒・赤・シアン・白 (明るさも 0 / 0.3 / 0.7 / 1 と等間隔に近い)
const FOUR_GROUPS: [u8; 2] = [0b001, 0b110];
const VERSION: u8 = 1;
const HEADER_DATA: usize = 8;
const HEADER_PARITY: usize = 8;
const HEADER_BYTES: usize = HEADER_DATA + HEADER_PARITY;

/// 受信側が試すグリッドサイズ (送信側もこの中から選ぶ)。
pub const GRID_SIZES: &[usize] = &[32, 48, 64, 80, 96, 112, 128];

/// 送信側 UI のプリセット (グリッドサイズ, 説明)。
pub const GRID_PRESETS: &[(usize, &str)] = &[
    (48, "小 (読み取りやすい)"),
    (64, "中 (標準)"),
    (80, "大"),
    (96, "特大"),
    (128, "最大 (明るく正面から撮れる環境向け)"),
];

pub const DEFAULT_GRID: usize = 64;

/// 誤り訂正の強さ (パリティの割合)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ecc {
    /// 約 15%
    Low = 0,
    /// 約 25%
    Medium = 1,
    /// 約 40%
    High = 2,
}

impl Ecc {
    fn ratio(self) -> f32 {
        match self {
            Ecc::Low => 0.15,
            Ecc::Medium => 0.25,
            Ecc::High => 0.40,
        }
    }
    fn from_u8(v: u8) -> Option<Ecc> {
        match v {
            0 => Some(Ecc::Low),
            1 => Some(Ecc::Medium),
            2 => Some(Ecc::High),
            _ => None,
        }
    }
}

/// 8 色パレット。インデックスのビット (b2,b1,b0) = (B,G,R)。
pub const PALETTE: [[u8; 3]; 8] = [
    [0, 0, 0],       // 0 黒
    [255, 0, 0],     // 1 赤
    [0, 255, 0],     // 2 緑
    [255, 255, 0],   // 3 黄
    [0, 0, 255],     // 4 青
    [255, 0, 255],   // 5 マゼンタ
    [0, 255, 255],   // 6 シアン
    [255, 255, 255], // 7 白
];

/// 生成されたカラーコード (N×N セル, 値は 0..8 の PALETTE 番号)。
#[derive(Debug, Clone)]
pub struct ColorCode {
    pub n: usize,
    pub palette: Palette,
    pub cells: Vec<u8>,
}

impl ColorCode {
    /// 黒枠込みの一辺のモジュール数。
    pub fn size_modules(&self) -> usize {
        self.n + 2 * BORDER
    }

    /// 余白込みの一辺のモジュール数。
    pub fn size_with_quiet(&self) -> usize {
        self.size_modules() + 2 * QUIET
    }

    /// RGBA 画像として描画する (`scale` px/モジュール, 余白込み)。
    pub fn render_rgba(&self, scale: usize) -> (usize, Vec<u8>) {
        let m = self.size_with_quiet();
        let n = m * scale;
        let mut buf = vec![255u8; n * n * 4];
        for my in 0..m {
            for mx in 0..m {
                let rgb = self.module_rgb(mx, my);
                if rgb == [255, 255, 255] {
                    continue;
                }
                for py in my * scale..(my + 1) * scale {
                    for px in mx * scale..(mx + 1) * scale {
                        let i = (py * n + px) * 4;
                        buf[i..i + 3].copy_from_slice(&rgb);
                    }
                }
            }
        }
        (n, buf)
    }

    /// 余白込み座標 (mx, my) のモジュールの色。
    pub fn module_rgb(&self, mx: usize, my: usize) -> [u8; 3] {
        let s = self.size_modules();
        let (x, y) = (mx as isize - QUIET as isize, my as isize - QUIET as isize);
        if x < 0 || y < 0 || x >= s as isize || y >= s as isize {
            return [255, 255, 255];
        }
        let (x, y) = (x as usize, y as usize);
        if x < BORDER || y < BORDER || x >= s - BORDER || y >= s - BORDER {
            return [0, 0, 0];
        }
        PALETTE[self.cells[(y - BORDER) * self.n + (x - BORDER)] as usize]
    }
}

/// セル番号ごとの攪拌値 (0..8, 使うビット数でマスクする)。
#[inline]
fn whiten(idx: usize) -> u8 {
    let mut x = (idx as u32).wrapping_add(0x9E37_79B9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x & 7) as u8
}

/// RS ブロック構成: (ブロック長, パリティ長) の列。
fn block_layout(n: usize, ecc: Ecc, pal: Palette) -> Vec<(usize, usize)> {
    let total = (n * n * pal.bits()) / 8;
    let body = total.saturating_sub(HEADER_BYTES);
    if body == 0 {
        return Vec::new();
    }
    let nb = body.div_ceil(255);
    let base = body / nb;
    let extra = body % nb;
    (0..nb)
        .map(|i| {
            let len = base + usize::from(i < extra);
            let mut p = ((len as f32 * ecc.ratio()).round() as usize).max(2);
            if p % 2 == 1 {
                p += 1;
            }
            (len, p.min(len - 1))
        })
        .collect()
}

/// グリッドサイズと誤り訂正レベルから、1 コードに入るデータのバイト数。
pub fn capacity(n: usize, ecc: Ecc, pal: Palette) -> usize {
    block_layout(n, ecc, pal).iter().map(|(l, p)| l - p).sum()
}

/// データをカラーコードに変換する。
pub fn encode(data: &[u8], n: usize, ecc: Ecc, pal: Palette) -> Result<ColorCode, String> {
    if !GRID_SIZES.contains(&n) {
        return Err(format!("未対応のグリッドサイズです: {n}"));
    }
    let cap = capacity(n, ecc, pal);
    if data.len() > cap {
        return Err(format!("データが大きすぎます ({} > {cap} バイト)", data.len()));
    }

    // ヘッダ
    let mut header = vec![pal.magic(), VERSION, (n / 4) as u8, ecc as u8];
    header.extend_from_slice(&(data.len() as u32).to_le_bytes());
    let hp = rs::encode(&header, HEADER_PARITY);
    header.extend(hp);

    // データブロック
    let layout = block_layout(n, ecc, pal);
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(layout.len());
    let mut off = 0;
    for &(len, p) in &layout {
        let k = len - p;
        let mut d = vec![0u8; k];
        let take = data.len().saturating_sub(off).min(k);
        if take > 0 {
            d[..take].copy_from_slice(&data[off..off + take]);
        }
        off += k;
        let par = rs::encode(&d, p);
        d.extend(par);
        blocks.push(d);
    }

    // バイト列: ヘッダ + インターリーブしたブロック
    let mut stream = header;
    let maxlen = layout.iter().map(|b| b.0).max().unwrap_or(0);
    for k in 0..maxlen {
        for b in &blocks {
            if k < b.len() {
                stream.push(b[k]);
            }
        }
    }

    // 2〜3 ビットずつセルへ
    let ncell = n * n;
    let mut cells = vec![0u8; ncell];
    let mut bitpos = 0usize;
    let mask = (1u8 << pal.bits()) - 1;
    for (i, cell) in cells.iter_mut().enumerate() {
        let mut v = 0u8;
        for _ in 0..pal.bits() {
            let byte = stream.get(bitpos / 8).copied().unwrap_or(0);
            let bit = (byte >> (7 - bitpos % 8)) & 1;
            v = (v << 1) | bit;
            bitpos += 1;
        }
        *cell = pal.color_index(v ^ (whiten(i) & mask));
    }
    Ok(ColorCode { n, palette: pal, cells })
}

/// 読み取り結果の詳細 (デバッグ・表示用)。
#[derive(Debug, Clone)]
pub struct Decoded {
    pub data: Vec<u8>,
    pub n: usize,
    pub palette: Palette,
    /// 訂正したバイト数
    pub corrected: usize,
    pub quad: Quad,
}

/// カメラ画像からカラーコードを探して読み取る。
pub fn decode(img: &ImageView) -> Option<Decoded> {
    decode_hinted(img, None)
}

/// `hint` (直前に読めたグリッドサイズ) を先に試す版。連続読み取りで速くなる。
pub fn decode_hinted(img: &ImageView, hint: Option<usize>) -> Option<Decoded> {
    let quad = detect::find_code(img)?;
    // 推定されるモジュールの大きさから、明らかにありえないグリッドサイズを除外
    let side = quad.mean_side();
    let order: Vec<usize> = hint.into_iter().chain(GRID_SIZES.iter().copied().filter(|&n| Some(n) != hint)).collect();
    for n in order {
        let module_px = side / (n + 2 * BORDER) as f32;
        if module_px < 1.6 {
            continue;
        }
        let Some(levels) = sample_levels(img, &quad, n) else { continue };
        for pal in [Palette::Four, Palette::Eight] {
            // 混色・彩度低下をタイルごとの線形モデルで取り除き、ビットごとのレベルにする
            // まず簡易版 (全体モデルのみ) でヘッダが読めるか確かめ、グリッドサイズ・色数違いを早く除外する
            let quick = refine_centroids(&levels, &unmix(&levels, n, pal, 2), n, pal);
            if !header_found(&classify(&quick, n, 0.0, pal), n, pal) {
                continue;
            }
            let bl = refine_centroids(&levels, &unmix(&levels, n, pal, UNMIX_ITERS), n, pal);
            // ボケによる隣接セルのにじみ (α) を順に仮定して判定し直す
            for &alpha in ISI_ALPHAS {
                let grid = classify(&bl, n, alpha, pal);
                if let Some((data, corrected)) = decode_grid(&grid, n, pal) {
                    return Some(Decoded { data, n, palette: pal, corrected, quad });
                }
            }
        }
    }
    None
}

/// 隣接セルのにじみ係数の候補 (0 = 補正なし)。
const ISI_ALPHAS: &[f32] = &[0.0, 0.07, 0.13, 0.19];

/// 各セルを標本化し、タイルごと・チャンネルごとの 2-means で
/// 「0 のレベル = 0.0, 1 のレベル = 1.0」に正規化した値を返す (明るさ・色かぶりの吸収)。
fn sample_levels(img: &ImageView, quad: &Quad, n: usize) -> Option<Vec<[f32; 3]>> {
    let s = (n + 2 * BORDER) as f32;
    let map = quad.mapper();
    let module_px = quad.mean_side() / s;
    let r = ((module_px * 0.18).floor() as isize).clamp(0, 3);
    let mut rgb = vec![[0u8; 3]; n * n];
    for row in 0..n {
        for col in 0..n {
            let u = (BORDER as f32 + col as f32 + 0.5) / s;
            let v = (BORDER as f32 + row as f32 + 0.5) / s;
            let (x, y) = map(u, v);
            rgb[row * n + col] = img.mean_rgb(x, y, r)?;
        }
    }

    // タイル (8×8 セル) ごと・チャンネルごとの 2 クラスの中心。周囲 1 タイルを含めて推定する。
    const T: usize = 8;
    let nt = n.div_ceil(T);
    let mut centers = vec![[(0f32, 255f32); 3]; nt * nt];
    let mut buf: Vec<u8> = Vec::with_capacity(9 * T * T);
    for ty in 0..nt {
        for tx in 0..nt {
            for (ch, slot) in centers[ty * nt + tx].iter_mut().enumerate() {
                buf.clear();
                let r0 = (ty * T).saturating_sub(T);
                let r1 = ((ty + 2) * T).min(n);
                let c0 = (tx * T).saturating_sub(T);
                let c1 = ((tx + 2) * T).min(n);
                for row in r0..r1 {
                    for col in c0..c1 {
                        buf.push(rgb[row * n + col][ch]);
                    }
                }
                *slot = two_means(&buf);
            }
        }
    }

    let mut out = vec![[0f32; 3]; n * n];
    for row in 0..n {
        for col in 0..n {
            let c = &centers[(row / T) * nt + col / T];
            let v = rgb[row * n + col];
            for ch in 0..3 {
                let (lo, hi) = c[ch];
                out[row * n + col][ch] = (v[ch] as f32 - lo) / (hi - lo).max(8.0);
            }
        }
    }
    Some(out)
}

/// ビット空間のレベル (`unmix` の出力) をセル値に判定する。
fn classify(bl: &[[f32; 3]], n: usize, alpha: f32, pal: Palette) -> Vec<u8> {
    let g = classify3(bl, n, alpha);
    match pal {
        Palette::Eight => g,
        Palette::Four => g.into_iter().map(|v| v & 3).collect(),
    }
}

/// チャンネルごとに正規化したレベルから、各ビットの値 (公称 0 / 1) を推定する。
///
/// カメラでは色が混ざる (隣の色フィルタへの漏れ・彩度低下・色かぶり) ため、観測値は
/// `x = c + Σ_k b_k · e_k` (b_k はセルのビット, e_k はそのビットが点灯させる色の観測ベクトル) という
/// 線形モデルになる。いったん素朴に判定したビットからタイルごとに c, e_k を最小二乗で推定し、
/// その逆変換でビットを求め直す (数回反復)。これでチャンネル間の漏れを打ち消せる。
const UNMIX_ITERS: usize = 5;

/// タイルの色モデル: (オフセット c, ビット推定用の擬似逆行列)
type TileModel = ([f32; 3], [[f32; 3]; 3]);

fn unmix(levels: &[[f32; 3]], n: usize, pal: Palette, iters: usize) -> Vec<[f32; 3]> {
    let k = pal.bits();
    // 初期値: 各ビットに対応するチャンネル (の平均)
    let mut bl = initial_bits(levels, pal);
    for it in 0..iters {
        // 最初は全体で 1 つのモデル (混色はほぼ画面全体で共通なので安定に収束する)、その後タイルごとに細かく合わせる
        let global = it < 2;
        let t_sz = if global { n } else { 8 };
        let nt = n.div_ceil(t_sz);
        // タイルごとの逆変換
        let mut models: Vec<Option<TileModel>> = vec![None; nt * nt];
        for ty in 0..nt {
            for tx in 0..nt {
                let (r0, r1, c0, c1) = if global {
                    (0, n, 0, n)
                } else {
                    (
                        (ty * t_sz).saturating_sub(t_sz),
                        ((ty + 2) * t_sz).min(n),
                        (tx * t_sz).saturating_sub(t_sz),
                        ((tx + 2) * t_sz).min(n),
                    )
                };
                // 正規方程式 (設計 [1, b_0..b_{k-1}]) → 各チャンネル x の係数
                let mut ata = [[0f64; 4]; 4];
                let mut atx = [[0f64; 3]; 4];
                for row in r0..r1 {
                    for col in c0..c1 {
                        let i = row * n + col;
                        let mut d = [1f64; 4];
                        for j in 0..k {
                            d[j + 1] = if bl[i][j] >= 0.5 { 1.0 } else { 0.0 };
                        }
                        for a in 0..=k {
                            for b in 0..=k {
                                ata[a][b] += d[a] * d[b];
                            }
                            for ch in 0..3 {
                                atx[a][ch] += d[a] * levels[i][ch] as f64;
                            }
                        }
                    }
                }
                let Some(w) = solve(&ata, &atx, k + 1) else { continue };
                // w[0] = c, w[1..] = e_k。ビット推定: b = (EᵀE)⁻¹ Eᵀ (x - c)
                let c = [w[0][0] as f32, w[0][1] as f32, w[0][2] as f32];
                let mut ete = [[0f64; 4]; 4];
                for a in 0..k {
                    for b in 0..k {
                        ete[a][b] = (0..3).map(|ch| w[a + 1][ch] * w[b + 1][ch]).sum();
                    }
                }
                // (EᵀE)⁻¹ Eᵀ を 3 列ぶん求める: 単位ベクトルごとに解く
                let mut rhs = [[0f64; 3]; 4];
                for a in 0..k {
                    for ch in 0..3 {
                        rhs[a][ch] = w[a + 1][ch];
                    }
                }
                let Some(p) = solve(&ete, &rhs, k) else { continue };
                // 信号が弱すぎる (色の差がほとんど無い) モデルは使わない
                if (0..k).any(|a| ete[a][a] < 0.005) {
                    continue;
                }
                let mut pinv = [[0f32; 3]; 3];
                for a in 0..k {
                    for ch in 0..3 {
                        pinv[a][ch] = p[a][ch] as f32;
                    }
                }
                models[ty * nt + tx] = Some((c, pinv));
            }
        }
        let mut next = bl.clone();
        for row in 0..n {
            for col in 0..n {
                let Some((c, pinv)) = &models[(row / t_sz) * nt + col / t_sz] else { continue };
                let x = levels[row * n + col];
                let d = [x[0] - c[0], x[1] - c[1], x[2] - c[2]];
                let mut o = [0f32; 3];
                for a in 0..k {
                    o[a] = pinv[a][0] * d[0] + pinv[a][1] * d[1] + pinv[a][2] * d[2];
                }
                next[row * n + col] = o;
            }
        }
        bl = next;
    }
    bl
}

/// 線形モデルで判定したセル値を初期値に、タイルごとに「各色の実際の観測値 (重心)」を求めて
/// 最も近い色に割り当て直す。白飛び・黒つぶれなど線形でない色の崩れに対応する。
/// 出力はビットごとのソフト値 (0.5 が判定境界) で、`classify` のにじみ補正にそのまま使える。
fn refine_centroids(levels: &[[f32; 3]], bl: &[[f32; 3]], n: usize, pal: Palette) -> Vec<[f32; 3]> {
    let k = pal.bits();
    let nc = 1usize << k;
    let label = |x: &[f32; 3]| -> usize { (0..k).map(|j| usize::from(x[j] >= 0.5) << j).sum() };
    let mut labels: Vec<usize> = bl.iter().map(label).collect();
    let mut out = bl.to_vec();
    const T: usize = 8;
    let nt = n.div_ceil(T);
    for _ in 0..2 {
        let mut cents: Vec<Option<Vec<[f32; 3]>>> = vec![None; nt * nt];
        for ty in 0..nt {
            for tx in 0..nt {
                let r0 = (ty * T).saturating_sub(T);
                let r1 = ((ty + 2) * T).min(n);
                let c0 = (tx * T).saturating_sub(T);
                let c1 = ((tx + 2) * T).min(n);
                let mut sum = vec![[0f32; 3]; nc];
                let mut cnt = vec![0u32; nc];
                for row in r0..r1 {
                    for col in c0..c1 {
                        let i = row * n + col;
                        let l = labels[i];
                        for ch in 0..3 {
                            sum[l][ch] += levels[i][ch];
                        }
                        cnt[l] += 1;
                    }
                }
                if cnt.iter().any(|&c| c < 3) {
                    continue;
                }
                cents[ty * nt + tx] = Some(
                    sum.iter().zip(&cnt).map(|(s, &c)| [s[0] / c as f32, s[1] / c as f32, s[2] / c as f32]).collect(),
                );
            }
        }
        for row in 0..n {
            for col in 0..n {
                let Some(c) = &cents[(row / T) * nt + col / T] else { continue };
                let i = row * n + col;
                let x = levels[i];
                let d: Vec<f32> =
                    c.iter().map(|m| (0..3).map(|ch| (x[ch] - m[ch]).powi(2)).sum::<f32>().sqrt()).collect();
                let best = (0..nc).min_by(|&a, &b| d[a].partial_cmp(&d[b]).unwrap()).unwrap();
                labels[i] = best;
                let mut o = [0f32; 3];
                for (j, oj) in o.iter_mut().enumerate().take(k) {
                    let d0 = (0..nc).filter(|v| v >> j & 1 == 0).map(|v| d[v]).fold(f32::MAX, f32::min);
                    let d1 = (0..nc).filter(|v| v >> j & 1 == 1).map(|v| d[v]).fold(f32::MAX, f32::min);
                    *oj = d0 / (d0 + d1).max(1e-6);
                }
                out[i] = o;
            }
        }
    }
    out
}

/// ガウスの消去法で `a (m×m) · x = b (m×3)` を解く。
fn solve(a: &[[f64; 4]; 4], b: &[[f64; 3]; 4], m: usize) -> Option<[[f64; 3]; 4]> {
    let mut a = *a;
    let mut b = *b;
    for col in 0..m {
        let piv = (col..m).max_by(|&i, &j| a[i][col].abs().partial_cmp(&a[j][col].abs()).unwrap())?;
        if a[piv][col].abs() < 1e-6 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        let (pa, pb) = (a[col], b[col]);
        for (r, (ra, rb)) in a.iter_mut().zip(b.iter_mut()).enumerate().take(m) {
            if r != col {
                let f = ra[col] / pa[col];
                for (x, p) in ra.iter_mut().zip(pa.iter()).take(m).skip(col) {
                    *x -= f * p;
                }
                for (x, p) in rb.iter_mut().zip(pb.iter()) {
                    *x -= f * p;
                }
            }
        }
    }
    let mut x = [[0f64; 3]; 4];
    for r in 0..m {
        for c in 0..3 {
            x[r][c] = b[r][c] / a[r][r];
        }
    }
    Some(x)
}

/// 混色を考えない初期のビットレベル。
fn initial_bits(levels: &[[f32; 3]], pal: Palette) -> Vec<[f32; 3]> {
    match pal {
        Palette::Eight => levels.to_vec(),
        Palette::Four => {
            // 各ビットに対応するチャンネルの組を平均して 1 つのレベルにする (ノイズが減る)
            let group = |x: &[f32; 3], m: u8| -> f32 {
                let (mut s, mut c) = (0.0, 0.0);
                for (ch, v) in x.iter().enumerate() {
                    if m >> ch & 1 != 0 {
                        s += v;
                        c += 1.0;
                    }
                }
                s / c
            };
            let lv: Vec<[f32; 3]> = levels
                .iter()
                .map(|x| {
                    let a = group(x, FOUR_GROUPS[0]);
                    let b = group(x, FOUR_GROUPS[1]);
                    [a, b, 0.0]
                })
                .collect();
            lv
        }
    }
}

/// 正規化レベルを 3 チャンネル独立に 2 値判定する。`alpha > 0` なら、一度判定した上下左右の値から
/// にじみ分を差し引いて判定し直す (判定帰還型の符号間干渉除去)。
fn classify3(levels: &[[f32; 3]], n: usize, alpha: f32) -> Vec<u8> {
    let bits =
        |x: &[f32; 3]| -> u8 { u8::from(x[0] >= 0.5) | (u8::from(x[1] >= 0.5) << 1) | (u8::from(x[2] >= 0.5) << 2) };
    let mut grid: Vec<u8> = levels.iter().map(bits).collect();
    if alpha <= 0.0 {
        return grid;
    }
    for _ in 0..2 {
        let prev = grid.clone();
        for row in 0..n {
            for col in 0..n {
                let mut x = levels[row * n + col];
                let mut cnt = 0.0f32;
                let mut nb = [0f32; 3];
                let mut add = |r: usize, c: usize| {
                    let b = prev[r * n + c];
                    for (ch, v) in nb.iter_mut().enumerate() {
                        *v += ((b >> ch) & 1) as f32;
                    }
                    cnt += 1.0;
                };
                if row > 0 {
                    add(row - 1, col);
                }
                if row + 1 < n {
                    add(row + 1, col);
                }
                if col > 0 {
                    add(row, col - 1);
                }
                if col + 1 < n {
                    add(row, col + 1);
                }
                // 枠に接するセルは外側 (黒枠 = 0) の分も含めて 4 近傍とみなす
                let _ = cnt;
                for ch in 0..3 {
                    // 2-means の中心は「周囲が平均的 (0.5)」な状態の値なので、その差分だけ補正する
                    x[ch] = 0.5 + (x[ch] - 0.5 - alpha * (nb[ch] - 2.0)) / (1.0 - 4.0 * alpha);
                }
                grid[row * n + col] = bits(&x);
            }
        }
    }
    grid
}

/// 1 次元の 2 クラス分割 (2-means)。2 つのクラスの中心 (暗, 明) を返す。
fn two_means(v: &[u8]) -> (f32, f32) {
    if v.is_empty() {
        return (0.0, 255.0);
    }
    let (mut lo, mut hi) = (255u8, 0u8);
    for &x in v {
        lo = lo.min(x);
        hi = hi.max(x);
    }
    let mut t = (lo as f32 + hi as f32) / 2.0;
    let (mut m0, mut m1) = (lo as f32, hi as f32);
    for _ in 0..10 {
        let (mut s0, mut n0, mut s1, mut n1) = (0u32, 0u32, 0u32, 0u32);
        for &x in v {
            if (x as f32) < t {
                s0 += x as u32;
                n0 += 1;
            } else {
                s1 += x as u32;
                n1 += 1;
            }
        }
        if n0 == 0 || n1 == 0 {
            break;
        }
        m0 = s0 as f32 / n0 as f32;
        m1 = s1 as f32 / n1 as f32;
        let nt = (m0 + m1) / 2.0;
        if (nt - t).abs() < 0.25 {
            break;
        }
        t = nt;
    }
    (m0, m1)
}

/// 8 通りの向き (回転 4 × 鏡像 2) で、正規座標 (row, col) → 標本化グリッドの添字。
fn oriented_index(n: usize, orient: usize, row: usize, col: usize) -> usize {
    let (mut r, mut c) = (row, col);
    if orient >= 4 {
        c = n - 1 - c;
    }
    let (r2, c2) = match orient % 4 {
        0 => (r, c),
        1 => (c, n - 1 - r),
        2 => (n - 1 - r, n - 1 - c),
        _ => (n - 1 - c, r),
    };
    r = r2;
    c = c2;
    r * n + c
}

fn read_bytes(grid: &[u8], n: usize, pal: Palette, orient: usize, start_byte: usize, nbytes: usize) -> Vec<u8> {
    let bpc = pal.bits();
    let mask = (1u8 << bpc) - 1;
    let mut out = vec![0u8; nbytes];
    let bit0 = start_byte * 8;
    for (k, byte) in out.iter_mut().enumerate() {
        let mut v = 0u8;
        for b in 0..8 {
            let bit = bit0 + k * 8 + b;
            let cell = bit / bpc;
            if cell >= n * n {
                return Vec::new();
            }
            let sym = grid[oriented_index(n, orient, cell / n, cell % n)] ^ (whiten(cell) & mask);
            let shift = bpc - 1 - bit % bpc;
            v = (v << 1) | ((sym >> shift) & 1);
        }
        *byte = v;
    }
    out
}

/// いずれかの向きでヘッダが読めるか (グリッドサイズが正しいかの目安)。
fn header_found(grid: &[u8], n: usize, pal: Palette) -> bool {
    (0..8).any(|orient| {
        let mut h = read_bytes(grid, n, pal, orient, 0, HEADER_BYTES);
        h.len() == HEADER_BYTES
            && rs::decode(&mut h, HEADER_PARITY).is_some()
            && h[0] == pal.magic()
            && h[1] == VERSION
            && h[2] as usize * 4 == n
    })
}

fn decode_grid(grid: &[u8], n: usize, pal: Palette) -> Option<(Vec<u8>, usize)> {
    for orient in 0..8 {
        let mut header = read_bytes(grid, n, pal, orient, 0, HEADER_BYTES);
        if header.len() != HEADER_BYTES {
            return None;
        }
        let Some(hc) = rs::decode(&mut header, HEADER_PARITY) else { continue };
        if header[0] != pal.magic() || header[1] != VERSION || header[2] as usize * 4 != n {
            continue;
        }
        let Some(ecc) = Ecc::from_u8(header[3]) else { continue };
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        if len > capacity(n, ecc, pal) {
            continue;
        }

        let layout = block_layout(n, ecc, pal);
        let body_len: usize = layout.iter().map(|b| b.0).sum();
        let stream = read_bytes(grid, n, pal, orient, HEADER_BYTES, body_len);
        if stream.len() != body_len {
            return None;
        }
        // デインターリーブ
        let mut blocks: Vec<Vec<u8>> = layout.iter().map(|&(l, _)| Vec::with_capacity(l)).collect();
        let maxlen = layout.iter().map(|b| b.0).max().unwrap_or(0);
        let mut it = stream.into_iter();
        for k in 0..maxlen {
            for (bi, &(l, _)) in layout.iter().enumerate() {
                if k < l {
                    blocks[bi].push(it.next()?);
                }
            }
        }
        let mut data = Vec::with_capacity(len);
        let mut corrected = hc;
        for (b, &(l, p)) in blocks.iter_mut().zip(&layout) {
            corrected += rs::decode(b, p)?;
            data.extend_from_slice(&b[..l - p]);
        }
        data.truncate(len);
        return Some((data, corrected));
    }
    None
}

#[cfg(test)]
mod tests;
