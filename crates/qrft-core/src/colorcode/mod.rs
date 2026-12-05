//! 高密度カラーコード (独自フォーマット "QFC1")。
//!
//! QR コードが 1 モジュール = 1 ビット (白/黒) なのに対し、
//! RGB の各チャンネルを独立した 1 ビットとして使う **8 色セル (3 ビット/セル)** で、
//! 同じ面積に約 3 倍の情報を載せる。
//!
//! ```text
//! ┌──────────────────────────┐  白の余白 (QUIET = 3 モジュール)
//! │ ████████████████████████ │  黒枠 (BORDER = 2 モジュール): 位置検出用
//! │ ██┌──────────────────┐██ │
//! │ ██│ N×N の色セル       │██ │  各セル 3 ビット (R,G,B ∈ {0,255})
//! │ ██└──────────────────┘██ │
//! │ ████████████████████████ │
//! └──────────────────────────┘
//! ```
//!
//! ## 明るさ・色かぶりへの耐性
//! - 各セルの色を擬似乱数で XOR 攪拌 (whitening) し、どの領域でも各チャンネルの 0/1 がほぼ半々になるようにする
//! - 受信側は 8×8 セルのタイルごと・チャンネルごとに 2 クラス分割 (大津法と同等の 2-means) でしきい値を決める
//!   → 画面の明暗ムラ・ホワイトバランス・色かぶりに局所的に追従する (基準色パッチ不要)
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
/// 1 セルあたりのビット数
pub const BITS_PER_CELL: usize = 3;

const MAGIC: u8 = 0xC5;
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

/// 生成されたカラーコード (N×N セル, 値は 0..8 のパレット番号)。
#[derive(Debug, Clone)]
pub struct ColorCode {
    pub n: usize,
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

/// セル番号ごとの攪拌値 (0..8)。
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
fn block_layout(n: usize, ecc: Ecc) -> Vec<(usize, usize)> {
    let total = (n * n * BITS_PER_CELL) / 8;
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
pub fn capacity(n: usize, ecc: Ecc) -> usize {
    block_layout(n, ecc).iter().map(|(l, p)| l - p).sum()
}

/// データをカラーコードに変換する。
pub fn encode(data: &[u8], n: usize, ecc: Ecc) -> Result<ColorCode, String> {
    if !GRID_SIZES.contains(&n) {
        return Err(format!("未対応のグリッドサイズです: {n}"));
    }
    let cap = capacity(n, ecc);
    if data.len() > cap {
        return Err(format!("データが大きすぎます ({} > {cap} バイト)", data.len()));
    }

    // ヘッダ
    let mut header = vec![MAGIC, VERSION, (n / 4) as u8, ecc as u8];
    header.extend_from_slice(&(data.len() as u32).to_le_bytes());
    let hp = rs::encode(&header, HEADER_PARITY);
    header.extend(hp);

    // データブロック
    let layout = block_layout(n, ecc);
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

    // 3 ビットずつセルへ
    let ncell = n * n;
    let mut cells = vec![0u8; ncell];
    let mut bitpos = 0usize;
    for (i, cell) in cells.iter_mut().enumerate() {
        let mut v = 0u8;
        for _ in 0..BITS_PER_CELL {
            let byte = stream.get(bitpos / 8).copied().unwrap_or(0);
            let bit = (byte >> (7 - bitpos % 8)) & 1;
            v = (v << 1) | bit;
            bitpos += 1;
        }
        *cell = v ^ whiten(i);
    }
    Ok(ColorCode { n, cells })
}

/// 読み取り結果の詳細 (デバッグ・表示用)。
#[derive(Debug, Clone)]
pub struct Decoded {
    pub data: Vec<u8>,
    pub n: usize,
    /// 訂正したバイト数
    pub corrected: usize,
    pub quad: Quad,
}

/// カメラ画像からカラーコードを探して読み取る。
pub fn decode(img: &ImageView) -> Option<Decoded> {
    let quad = detect::find_code(img)?;
    // 推定されるモジュールの大きさから、明らかにありえないグリッドサイズを除外
    let side = quad.mean_side();
    for &n in GRID_SIZES {
        let module_px = side / (n + 2 * BORDER) as f32;
        if module_px < 1.6 {
            continue;
        }
        let Some(levels) = sample_levels(img, &quad, n) else { continue };
        // ボケによる隣接セルのにじみ (α) を順に仮定して判定し直す
        for (i, &alpha) in ISI_ALPHAS.iter().enumerate() {
            let grid = classify(&levels, n, alpha);
            match decode_grid(&grid, n) {
                Some((data, corrected)) => return Some(Decoded { data, n, corrected, quad }),
                // ヘッダすら読めない (グリッドサイズ違い) なら他の α は試さない
                None if i == 0 && !header_found(&grid, n) => break,
                None => {}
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

/// 正規化レベルを 3 ビット値に判定する。`alpha > 0` なら、一度判定した上下左右の値から
/// にじみ分を差し引いて判定し直す (判定帰還型の符号間干渉除去)。
fn classify(levels: &[[f32; 3]], n: usize, alpha: f32) -> Vec<u8> {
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

fn read_bytes(grid: &[u8], n: usize, orient: usize, start_byte: usize, nbytes: usize) -> Vec<u8> {
    let mut out = vec![0u8; nbytes];
    let bit0 = start_byte * 8;
    for (k, byte) in out.iter_mut().enumerate() {
        let mut v = 0u8;
        for b in 0..8 {
            let bit = bit0 + k * 8 + b;
            let cell = bit / BITS_PER_CELL;
            if cell >= n * n {
                return Vec::new();
            }
            let sym = grid[oriented_index(n, orient, cell / n, cell % n)] ^ whiten(cell);
            let shift = BITS_PER_CELL - 1 - bit % BITS_PER_CELL;
            v = (v << 1) | ((sym >> shift) & 1);
        }
        *byte = v;
    }
    out
}

/// いずれかの向きでヘッダが読めるか (グリッドサイズが正しいかの目安)。
fn header_found(grid: &[u8], n: usize) -> bool {
    (0..8).any(|orient| {
        let mut h = read_bytes(grid, n, orient, 0, HEADER_BYTES);
        h.len() == HEADER_BYTES
            && rs::decode(&mut h, HEADER_PARITY).is_some()
            && h[0] == MAGIC
            && h[1] == VERSION
            && h[2] as usize * 4 == n
    })
}

fn decode_grid(grid: &[u8], n: usize) -> Option<(Vec<u8>, usize)> {
    for orient in 0..8 {
        let mut header = read_bytes(grid, n, orient, 0, HEADER_BYTES);
        if header.len() != HEADER_BYTES {
            return None;
        }
        let Some(hc) = rs::decode(&mut header, HEADER_PARITY) else { continue };
        if header[0] != MAGIC || header[1] != VERSION || header[2] as usize * 4 != n {
            continue;
        }
        let Some(ecc) = Ecc::from_u8(header[3]) else { continue };
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        if len > capacity(n, ecc) {
            continue;
        }

        let layout = block_layout(n, ecc);
        let body_len: usize = layout.iter().map(|b| b.0).sum();
        let stream = read_bytes(grid, n, orient, HEADER_BYTES, body_len);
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
