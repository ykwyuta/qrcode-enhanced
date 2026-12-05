//! カラーコードの位置検出 (黒枠の四隅を求める)。
//!
//! 1. 輝度を局所平均と比べて「暗い」画素を抽出 (照明ムラに強い適応 2 値化)
//! 2. 連結成分のうち、画像端に触れず画像中央を囲む最大のものを黒枠とみなす
//! 3. 対角方向の極値点からおおよその四隅を求める
//! 4. 各辺に沿って白→黒の境界をサブピクセルで探し、直線を当てはめ、その交点を四隅とする

/// RGB(A) 画像への参照。`stride` は 1 画素のバイト数 (3 = RGB, 4 = RGBA)。
#[derive(Clone, Copy)]
pub struct ImageView<'a> {
    pub width: usize,
    pub height: usize,
    pub data: &'a [u8],
    pub stride: usize,
}

impl<'a> ImageView<'a> {
    pub fn rgb(width: usize, height: usize, data: &'a [u8]) -> Self {
        ImageView { width, height, data, stride: 3 }
    }
    pub fn rgba(width: usize, height: usize, data: &'a [u8]) -> Self {
        ImageView { width, height, data, stride: 4 }
    }

    fn is_valid(&self) -> bool {
        self.width >= 32 && self.height >= 32 && self.data.len() >= self.width * self.height * self.stride
    }

    #[inline]
    fn px(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * self.stride;
        [self.data[i], self.data[i + 1], self.data[i + 2]]
    }

    /// (x, y) を中心とする (2r+1)² 画素の平均色。画像外なら None。
    pub fn mean_rgb(&self, x: f32, y: f32, r: isize) -> Option<[u8; 3]> {
        let cx = x.round() as isize;
        let cy = y.round() as isize;
        if cx - r < 0 || cy - r < 0 || cx + r >= self.width as isize || cy + r >= self.height as isize {
            return None;
        }
        let mut s = [0u32; 3];
        for yy in cy - r..=cy + r {
            for xx in cx - r..=cx + r {
                let p = self.px(xx as usize, yy as usize);
                s[0] += p[0] as u32;
                s[1] += p[1] as u32;
                s[2] += p[2] as u32;
            }
        }
        let k = ((2 * r + 1) * (2 * r + 1)) as u32;
        Some([(s[0] / k) as u8, (s[1] / k) as u8, (s[2] / k) as u8])
    }

    fn luma(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.width * self.height);
        for i in 0..self.width * self.height {
            let j = i * self.stride;
            let (r, g, b) = (self.data[j] as u32, self.data[j + 1] as u32, self.data[j + 2] as u32);
            out.push(((r * 77 + g * 150 + b * 29) >> 8) as u8);
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

/// 黒枠外周の四隅 (画像上の 左上, 右上, 右下, 左下) と、レンズ歪みなどによる辺の曲がり。
#[derive(Debug, Clone, Copy)]
pub struct Quad {
    pub corners: [Pt; 4],
    /// 各辺 (上, 右, 下, 左) の射影変換からのずれ: 法線方向 n と、辺上の位置 t∈[0,1] に対する 2 次式 c0 + c1 t + c2 t²
    warp: Option<[(Pt, [f32; 3]); 4]>,
}

impl Quad {
    pub fn mean_side(&self) -> f32 {
        let c = &self.corners;
        (0..4).map(|i| dist(c[i], c[(i + 1) % 4])).sum::<f32>() / 4.0
    }

    /// 単位正方形 (u,v) ∈ [0,1]² → 画像座標 の射影変換。
    pub fn homography(&self) -> Homography {
        Homography::square_to_quad(&self.corners)
    }

    /// 単位正方形 (u,v) → 画像座標。射影変換に、4 辺の曲がりから Coons パッチで補間した補正を加える。
    pub fn mapper(&self) -> impl Fn(f32, f32) -> (f32, f32) + '_ {
        let h = self.homography();
        move |u, v| {
            let (x, y) = h.apply(u, v);
            match &self.warp {
                None => (x, y),
                Some(w) => {
                    let d = |side: usize, t: f32| -> (f32, f32) {
                        let (n, c) = &w[side];
                        let o = c[0] + c[1] * t + c[2] * t * t;
                        (n.x * o, n.y * o)
                    };
                    // 各辺の t の向き: 上 (u), 右 (v), 下 (1-u), 左 (1-v)
                    let top = d(0, u);
                    let right = d(1, v);
                    let bottom = d(2, 1.0 - u);
                    let left = d(3, 1.0 - v);
                    let c00 = add(d(0, 0.0), d(3, 1.0));
                    let c10 = add(d(0, 1.0), d(1, 0.0));
                    let c11 = add(d(1, 1.0), d(2, 0.0));
                    let c01 = add(d(2, 1.0), d(3, 0.0));
                    let mut dx = (1.0 - v) * top.0 + v * bottom.0 + (1.0 - u) * left.0 + u * right.0;
                    let mut dy = (1.0 - v) * top.1 + v * bottom.1 + (1.0 - u) * left.1 + u * right.1;
                    // 角は 2 辺からの寄与が重なるので双一次補間で差し引く (角の補正値は 2 辺の和の半分)
                    dx -= 0.5
                        * ((1.0 - u) * (1.0 - v) * c00.0
                            + u * (1.0 - v) * c10.0
                            + u * v * c11.0
                            + (1.0 - u) * v * c01.0);
                    dy -= 0.5
                        * ((1.0 - u) * (1.0 - v) * c00.1
                            + u * (1.0 - v) * c10.1
                            + u * v * c11.1
                            + (1.0 - u) * v * c01.1);
                    (x + dx, y + dy)
                }
            }
        }
    }
}

fn add(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    (a.0 + b.0, a.1 + b.1)
}

fn dist(a: Pt, b: Pt) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

/// 射影変換 (3×3, h22 = 1)。
#[derive(Debug, Clone, Copy)]
pub struct Homography {
    m: [f32; 9],
}

impl Homography {
    /// Heckbert の単位正方形→四角形の公式。(0,0)→q0, (1,0)→q1, (1,1)→q2, (0,1)→q3
    pub fn square_to_quad(q: &[Pt; 4]) -> Homography {
        let (x0, y0, x1, y1, x2, y2, x3, y3) = (q[0].x, q[0].y, q[1].x, q[1].y, q[2].x, q[2].y, q[3].x, q[3].y);
        let sx = x0 - x1 + x2 - x3;
        let sy = y0 - y1 + y2 - y3;
        let dx1 = x1 - x2;
        let dx2 = x3 - x2;
        let dy1 = y1 - y2;
        let dy2 = y3 - y2;
        let den = dx1 * dy2 - dx2 * dy1;
        if (sx.abs() < 1e-6 && sy.abs() < 1e-6) || den.abs() < 1e-9 {
            // 平行四辺形 (アフィン)
            return Homography { m: [x1 - x0, x3 - x0, x0, y1 - y0, y3 - y0, y0, 0.0, 0.0, 1.0] };
        }
        let g = (sx * dy2 - dx2 * sy) / den;
        let h = (dx1 * sy - sx * dy1) / den;
        Homography { m: [x1 - x0 + g * x1, x3 - x0 + h * x3, x0, y1 - y0 + g * y1, y3 - y0 + h * y3, y0, g, h, 1.0] }
    }

    /// 逆変換 (画像座標 → (u, v))。
    pub fn inverse(&self) -> Option<Homography> {
        let m = &self.m;
        let det = m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6])
            + m[2] * (m[3] * m[7] - m[4] * m[6]);
        if det.abs() < 1e-12 {
            return None;
        }
        let inv = [
            (m[4] * m[8] - m[5] * m[7]) / det,
            (m[2] * m[7] - m[1] * m[8]) / det,
            (m[1] * m[5] - m[2] * m[4]) / det,
            (m[5] * m[6] - m[3] * m[8]) / det,
            (m[0] * m[8] - m[2] * m[6]) / det,
            (m[2] * m[3] - m[0] * m[5]) / det,
            (m[3] * m[7] - m[4] * m[6]) / det,
            (m[1] * m[6] - m[0] * m[7]) / det,
            (m[0] * m[4] - m[1] * m[3]) / det,
        ];
        let k = inv[8];
        Some(Homography { m: inv.map(|v| v / k) })
    }

    pub fn apply(&self, u: f32, v: f32) -> (f32, f32) {
        let m = &self.m;
        let w = m[6] * u + m[7] * v + 1.0;
        ((m[0] * u + m[1] * v + m[2]) / w, (m[3] * u + m[4] * v + m[5]) / w)
    }
}

struct Comp {
    count: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    touches_edge: bool,
    // 対角方向の極値点: min(x+y), max(x-y), max(x+y), min(x-y)
    ext: [(isize, usize, usize); 4],
}

/// カラーコードの黒枠を探す。
pub fn find_code(img: &ImageView) -> Option<Quad> {
    if !img.is_valid() {
        return None;
    }
    let (w, h) = (img.width, img.height);
    let luma = img.luma();

    // 積分画像で局所平均を求め、平均より十分暗い画素を「暗」とする
    let mut integ = vec![0u32; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0u32;
        for x in 0..w {
            row += luma[y * w + x] as u32;
            integ[(y + 1) * (w + 1) + x + 1] = integ[y * (w + 1) + x + 1] + row;
        }
    }
    let win = (w.max(h) / 10).max(8);
    let mut dark = vec![false; w * h];
    for y in 0..h {
        let ya = y.saturating_sub(win);
        let yb = (y + win + 1).min(h);
        for x in 0..w {
            let xa = x.saturating_sub(win);
            let xb = (x + win + 1).min(w);
            let sum = integ[yb * (w + 1) + xb] + integ[ya * (w + 1) + xa]
                - integ[ya * (w + 1) + xb]
                - integ[yb * (w + 1) + xa];
            let area = ((xb - xa) * (yb - ya)) as u32;
            let l = luma[y * w + x] as u32;
            // l < 0.75 * mean かつ 一定以上の差
            dark[y * w + x] = l * 4 * area < sum * 3 && l * area + 12 * area < sum;
        }
    }

    // 連結成分 (4 近傍)
    let mut label = vec![u32::MAX; w * h];
    let mut comps: Vec<Comp> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..w * h {
        if !dark[start] || label[start] != u32::MAX {
            continue;
        }
        let id = comps.len() as u32;
        let mut c = Comp {
            count: 0,
            x0: usize::MAX,
            y0: usize::MAX,
            x1: 0,
            y1: 0,
            touches_edge: false,
            ext: [(isize::MAX, 0, 0), (isize::MIN, 0, 0), (isize::MIN, 0, 0), (isize::MAX, 0, 0)],
        };
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            c.count += 1;
            c.x0 = c.x0.min(x);
            c.x1 = c.x1.max(x);
            c.y0 = c.y0.min(y);
            c.y1 = c.y1.max(y);
            if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                c.touches_edge = true;
            }
            let (s, d) = (x as isize + y as isize, x as isize - y as isize);
            if s < c.ext[0].0 {
                c.ext[0] = (s, x, y);
            }
            if d > c.ext[1].0 {
                c.ext[1] = (d, x, y);
            }
            if s > c.ext[2].0 {
                c.ext[2] = (s, x, y);
            }
            if d < c.ext[3].0 {
                c.ext[3] = (d, x, y);
            }
            let mut push = |j: usize| {
                if dark[j] && label[j] == u32::MAX {
                    label[j] = id;
                    stack.push(j);
                }
            };
            if x > 0 {
                push(i - 1);
            }
            if x + 1 < w {
                push(i + 1);
            }
            if y > 0 {
                push(i - w);
            }
            if y + 1 < h {
                push(i + w);
            }
        }
        comps.push(c);
    }

    // 候補: 画像端に触れず、十分大きく、画像中央付近を囲むもの (大きい順に試す)
    let (cx, cy) = (w / 2, h / 2);
    let min_side = w.min(h) / 5;
    let mut cands: Vec<&Comp> = comps
        .iter()
        .filter(|c| {
            !c.touches_edge
                && c.x1 - c.x0 >= min_side
                && c.y1 - c.y0 >= min_side
                && c.x0 < cx
                && c.x1 > cx
                && c.y0 < cy
                && c.y1 > cy
                && c.count > (c.x1 - c.x0) * 4
        })
        .collect();
    cands.sort_by_key(|c| std::cmp::Reverse((c.x1 - c.x0) * (c.y1 - c.y0)));

    for c in cands.into_iter().take(3) {
        let approx = c.ext.map(|(_, x, y)| Pt { x: x as f32 + 0.5, y: y as f32 + 0.5 });
        if let Some(q) = refine(&luma, w, h, approx) {
            return Some(q);
        }
    }
    None
}

#[inline]
fn bilinear(l: &[u8], w: usize, h: usize, x: f32, y: f32) -> Option<f32> {
    if x < 0.0 || y < 0.0 || x >= (w - 1) as f32 || y >= (h - 1) as f32 {
        return None;
    }
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let p = |xx: usize, yy: usize| l[yy * w + xx] as f32;
    Some(
        p(x0, y0) * (1.0 - fx) * (1.0 - fy)
            + p(x0 + 1, y0) * fx * (1.0 - fy)
            + p(x0, y0 + 1) * (1.0 - fx) * fy
            + p(x0 + 1, y0 + 1) * fx * fy,
    )
}

/// 各辺の白→黒境界に直線を当てはめ、四隅を精密化する。
fn refine(l: &[u8], w: usize, h: usize, approx: [Pt; 4]) -> Option<Quad> {
    let q = Quad { corners: approx, warp: None };
    let side = q.mean_side();
    // 形の妥当性 (極端に歪んだ四角形は除外)
    for i in 0..4 {
        let s = dist(approx[i], approx[(i + 1) % 4]);
        if s < side * 0.5 || s > side * 1.6 {
            return None;
        }
    }
    let center =
        Pt { x: approx.iter().map(|p| p.x).sum::<f32>() / 4.0, y: approx.iter().map(|p| p.y).sum::<f32>() / 4.0 };

    let mut lines = [(Pt { x: 0.0, y: 0.0 }, Pt { x: 0.0, y: 0.0 }); 4];
    let mut side_pts: [Vec<Pt>; 4] = Default::default();
    let mut normals = [Pt { x: 0.0, y: 0.0 }; 4];
    let search = (side * 0.035).max(3.0);
    for i in 0..4 {
        let (p0, p1) = (approx[i], approx[(i + 1) % 4]);
        let (dx, dy) = ((p1.x - p0.x) / side, (p1.y - p0.y) / side);
        let len = (dx * dx + dy * dy).sqrt();
        let (dx, dy) = (dx / len, dy / len);
        // 内向き法線
        let mut nx = -dy;
        let mut ny = dx;
        let mid = Pt { x: (p0.x + p1.x) / 2.0, y: (p0.y + p1.y) / 2.0 };
        if (center.x - mid.x) * nx + (center.y - mid.y) * ny < 0.0 {
            nx = -nx;
            ny = -ny;
        }

        let mut pts: Vec<Pt> = Vec::new();
        const K: usize = 40;
        for k in 0..K {
            let t = 0.1 + 0.8 * (k as f32 + 0.5) / K as f32;
            let base = Pt { x: p0.x + (p1.x - p0.x) * t, y: p0.y + (p1.y - p0.y) * t };
            // プロファイル (外→内)
            let steps = (search * 4.0) as usize;
            let mut prof: Vec<f32> = Vec::with_capacity(steps + 1);
            let mut ok = true;
            for sidx in 0..=steps {
                let s = -search + 2.0 * search * sidx as f32 / steps as f32;
                match bilinear(l, w, h, base.x + nx * s, base.y + ny * s) {
                    Some(v) => prof.push(v),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let lo = prof.iter().cloned().fold(f32::MAX, f32::min);
            let hi = prof.iter().cloned().fold(f32::MIN, f32::max);
            if hi - lo < 25.0 {
                continue;
            }
            let thr = (lo + hi) / 2.0;
            // s = 0 に最も近い 白→黒 (外→内) の交差
            let mut best: Option<(f32, f32)> = None;
            for j in 0..steps {
                if prof[j] >= thr && prof[j + 1] < thr {
                    let f = (prof[j] - thr) / (prof[j] - prof[j + 1]);
                    let s = -search + 2.0 * search * (j as f32 + f) / steps as f32;
                    if best.is_none_or(|(bs, _)| s.abs() < bs.abs()) {
                        best = Some((s, 0.0));
                    }
                }
            }
            if let Some((s, _)) = best {
                pts.push(Pt { x: base.x + nx * s, y: base.y + ny * s });
            }
        }
        if pts.len() < K / 3 {
            return None;
        }
        let mut line = fit_line(&pts)?;
        // 外れ値を除いて再当てはめ
        let resid: Vec<f32> = pts.iter().map(|p| line_dist(&line, *p)).collect();
        let mut sorted = resid.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let med = sorted[sorted.len() / 2];
        let lim = (med * 2.5).max(0.8);
        let inl: Vec<Pt> = pts.iter().zip(&resid).filter(|(_, r)| **r <= lim).map(|(p, _)| *p).collect();
        if inl.len() >= K / 4 {
            line = fit_line(&inl)?;
        }
        lines[i] = line;
        side_pts[i] = pts;
        normals[i] = Pt { x: nx, y: ny };
    }

    // 辺 i と辺 i-1 の交点が角 i
    let mut corners = [Pt { x: 0.0, y: 0.0 }; 4];
    for i in 0..4 {
        corners[i] = intersect(&lines[(i + 3) % 4], &lines[i])?;
        if dist(corners[i], approx[i]) > side * 0.1 {
            return None;
        }
    }
    let mut quad = Quad { corners, warp: None };
    // 辺の曲がり (レンズ歪み) を推定: 2 回反復して角の位置も補正する
    for _ in 0..2 {
        let Some(w) = fit_warp(&quad, &side_pts, &normals) else { break };
        // 角 i は 辺 i-1 の終点 (t=1) と 辺 i の始点 (t=0)
        let mut nc = quad.corners;
        for i in 0..4 {
            let (na, ca) = &w[(i + 3) % 4];
            let (nb, cb) = &w[i];
            let oa = ca[0] + ca[1] + ca[2];
            let ob = cb[0];
            nc[i] = Pt { x: nc[i].x + na.x * oa + nb.x * ob, y: nc[i].y + na.y * oa + nb.y * ob };
        }
        quad = Quad { corners: nc, warp: None };
    }
    quad.warp = fit_warp(&quad, &side_pts, &normals);
    Some(quad)
}

/// 各辺の境界点と射影変換の辺とのずれ (法線方向) を、辺上の位置 t の 2 次式で近似する。
fn fit_warp(quad: &Quad, side_pts: &[Vec<Pt>; 4], normals: &[Pt; 4]) -> Option<[(Pt, [f32; 3]); 4]> {
    let h = quad.homography();
    let inv = h.inverse()?;
    let side = quad.mean_side();
    let mut out = [(Pt { x: 0.0, y: 0.0 }, [0f32; 3]); 4];
    for i in 0..4 {
        let n = normals[i];
        let mut samples: Vec<(f32, f32)> = Vec::with_capacity(side_pts[i].len());
        for p in &side_pts[i] {
            let (u, v) = inv.apply(p.x, p.y);
            // 辺上のパラメータと、辺上の対応点
            let (t, eu, ev) = match i {
                0 => (u, u, 0.0),
                1 => (v, 1.0, v),
                2 => (1.0 - u, u, 1.0),
                _ => (1.0 - v, 0.0, v),
            };
            let (ex, ey) = h.apply(eu, ev);
            let off = (p.x - ex) * n.x + (p.y - ey) * n.y;
            samples.push((t, off));
        }
        let mut c = fit_quadratic(&samples)?;
        // 外れ値を除いて再当てはめ
        let res: Vec<f32> = samples.iter().map(|&(t, o)| (o - (c[0] + c[1] * t + c[2] * t * t)).abs()).collect();
        let mut sorted = res.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let lim = (sorted[sorted.len() / 2] * 2.5).max(0.6);
        let inl: Vec<(f32, f32)> = samples.iter().zip(&res).filter(|(_, r)| **r <= lim).map(|(s, _)| *s).collect();
        if inl.len() >= 8 {
            c = fit_quadratic(&inl)?;
        }
        // 補正量が不自然に大きい場合は使わない
        if (0..=4).any(|k| {
            let t = k as f32 / 4.0;
            (c[0] + c[1] * t + c[2] * t * t).abs() > side * 0.06
        }) {
            return None;
        }
        out[i] = (n, c);
    }
    Some(out)
}

/// 最小二乗で y = c0 + c1 t + c2 t² を当てはめる。
fn fit_quadratic(s: &[(f32, f32)]) -> Option<[f32; 3]> {
    if s.len() < 3 {
        return None;
    }
    let mut a = [[0f64; 4]; 3];
    for &(t, y) in s {
        let (t, y) = (t as f64, y as f64);
        let p = [1.0, t, t * t];
        for r in 0..3 {
            for c in 0..3 {
                a[r][c] += p[r] * p[c];
            }
            a[r][3] += p[r] * y;
        }
    }
    // ガウスの消去法
    for col in 0..3 {
        let piv = (col..3).max_by(|&i, &j| a[i][col].abs().partial_cmp(&a[j][col].abs()).unwrap())?;
        if a[piv][col].abs() < 1e-9 {
            return None;
        }
        a.swap(col, piv);
        let pivot = a[col];
        for (r, row) in a.iter_mut().enumerate() {
            if r != col {
                let f = row[col] / pivot[col];
                for (x, p) in row.iter_mut().zip(pivot.iter()).skip(col) {
                    *x -= f * p;
                }
            }
        }
    }
    Some([(a[0][3] / a[0][0]) as f32, (a[1][3] / a[1][1]) as f32, (a[2][3] / a[2][2]) as f32])
}

/// 点群に直線 (点, 単位方向) を主成分分析で当てはめる。
fn fit_line(p: &[Pt]) -> Option<(Pt, Pt)> {
    if p.len() < 2 {
        return None;
    }
    let n = p.len() as f32;
    let mx = p.iter().map(|q| q.x).sum::<f32>() / n;
    let my = p.iter().map(|q| q.y).sum::<f32>() / n;
    let (mut sxx, mut sxy, mut syy) = (0.0f32, 0.0f32, 0.0f32);
    for q in p {
        let (dx, dy) = (q.x - mx, q.y - my);
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    let theta = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    Some((Pt { x: mx, y: my }, Pt { x: theta.cos(), y: theta.sin() }))
}

fn line_dist(l: &(Pt, Pt), p: Pt) -> f32 {
    let (c, d) = l;
    ((p.x - c.x) * d.y - (p.y - c.y) * d.x).abs()
}

fn intersect(a: &(Pt, Pt), b: &(Pt, Pt)) -> Option<Pt> {
    let (p, r) = a;
    let (q, s) = b;
    let den = r.x * s.y - r.y * s.x;
    if den.abs() < 1e-4 {
        return None;
    }
    let t = ((q.x - p.x) * s.y - (q.y - p.y) * s.x) / den;
    Some(Pt { x: p.x + r.x * t, y: p.y + r.y * t })
}
