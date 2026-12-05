//! GF(256) 上の Reed-Solomon 符号 (Pure Rust 実装)。
//!
//! - 原始多項式 0x11d, 生成元 α = 2, 生成多項式の根 α^0 .. α^(p-1)
//! - 符号語は `[データ..., パリティ...]` の順 (先頭が最高次の係数)
//! - パリティ p バイトで最大 p/2 バイトの誤りを訂正できる

struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
}

const fn build_gf() -> Gf {
    let mut exp = [0u8; 512];
    let mut log = [0u8; 256];
    let mut x: u16 = 1;
    let mut i = 0;
    while i < 255 {
        exp[i] = x as u8;
        log[x as usize] = i as u8;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= 0x11d;
        }
        i += 1;
    }
    while i < 512 {
        exp[i] = exp[i - 255];
        i += 1;
    }
    Gf { exp, log }
}

static GF: Gf = build_gf();

#[inline]
fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 { 0 } else { GF.exp[GF.log[a as usize] as usize + GF.log[b as usize] as usize] }
}

#[inline]
fn div(a: u8, b: u8) -> u8 {
    debug_assert!(b != 0);
    if a == 0 { 0 } else { GF.exp[(GF.log[a as usize] as usize + 255 - GF.log[b as usize] as usize) % 255] }
}

#[inline]
fn pow_a(e: usize) -> u8 {
    GF.exp[e % 255]
}

/// 低次から並べた多項式を x で評価する。
fn eval_low(p: &[u8], x: u8) -> u8 {
    let mut y = 0u8;
    for &c in p.iter().rev() {
        y = mul(y, x) ^ c;
    }
    y
}

/// 生成多項式 (高次から)。
fn generator(p: usize) -> Vec<u8> {
    let mut g = vec![1u8];
    for i in 0..p {
        // g *= (x - α^i)
        let r = pow_a(i);
        let mut ng = vec![0u8; g.len() + 1];
        for (j, &c) in g.iter().enumerate() {
            ng[j] ^= c;
            ng[j + 1] ^= mul(c, r);
        }
        g = ng;
    }
    g
}

/// `data` に対するパリティ `parity` バイトを計算する。
pub fn encode(data: &[u8], parity: usize) -> Vec<u8> {
    assert!(data.len() + parity <= 255, "RS block too long");
    let g = generator(parity);
    let mut rem = vec![0u8; parity];
    for &d in data {
        let f = d ^ rem[0];
        rem.rotate_left(1);
        rem[parity - 1] = 0;
        if f != 0 {
            for (r, &gc) in rem.iter_mut().zip(&g[1..]) {
                *r ^= mul(gc, f);
            }
        }
    }
    rem
}

/// 符号語 (`[データ, パリティ]`) をその場で訂正する。訂正したバイト数を返す。訂正不能なら `None`。
pub fn decode(cw: &mut [u8], parity: usize) -> Option<usize> {
    let n = cw.len();
    if parity == 0 {
        return Some(0);
    }
    if n > 255 || parity >= n {
        return None;
    }
    // シンドローム S_i = r(α^i) (r は cw[0] が最高次)
    let mut synd = vec![0u8; parity];
    let mut any = false;
    for (i, s) in synd.iter_mut().enumerate() {
        let x = pow_a(i);
        let mut y = 0u8;
        for &c in cw.iter() {
            y = mul(y, x) ^ c;
        }
        *s = y;
        any |= y != 0;
    }
    if !any {
        return Some(0);
    }

    // Berlekamp-Massey で誤り位置多項式 Λ (低次から) を求める
    let mut c = vec![1u8];
    let mut b = vec![1u8];
    let mut l = 0usize;
    let mut m = 1usize;
    let mut bb = 1u8;
    for k in 0..parity {
        let mut d = synd[k];
        for i in 1..=l.min(c.len() - 1) {
            d ^= mul(c[i], synd[k - i]);
        }
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = div(d, bb);
        let mut nc = c.clone();
        if nc.len() < b.len() + m {
            nc.resize(b.len() + m, 0);
        }
        for (i, &bv) in b.iter().enumerate() {
            nc[i + m] ^= mul(coef, bv);
        }
        if 2 * l <= k {
            b = c;
            l = k + 1 - l;
            bb = d;
            m = 1;
        } else {
            m += 1;
        }
        c = nc;
    }
    while c.len() > 1 && *c.last().unwrap() == 0 {
        c.pop();
    }
    let lambda = c;
    if lambda.len() - 1 != l || l == 0 || 2 * l > parity {
        return None;
    }

    // Ω = S(x)Λ(x) mod x^p
    let mut omega = vec![0u8; parity];
    for (i, &s) in synd.iter().enumerate() {
        for (j, &lv) in lambda.iter().enumerate() {
            if i + j < parity {
                omega[i + j] ^= mul(s, lv);
            }
        }
    }
    // Λ'(x) (形式微分: 奇数次の項のみ残る)
    let deriv: Vec<u8> = lambda.iter().enumerate().skip(1).map(|(i, &v)| if i % 2 == 1 { v } else { 0 }).collect();

    // Chien 探索 + Forney
    let mut found = 0;
    for d in 0..n {
        let xinv = pow_a(255 - d % 255);
        if eval_low(&lambda, xinv) != 0 {
            continue;
        }
        let den = eval_low(&deriv, xinv);
        if den == 0 {
            return None;
        }
        let e = mul(pow_a(d), div(eval_low(&omega, xinv), den));
        cw[n - 1 - d] ^= e;
        found += 1;
    }
    if found != l {
        return None;
    }
    // 検証
    for i in 0..parity {
        let x = pow_a(i);
        let mut y = 0u8;
        for &cv in cw.iter() {
            y = mul(y, x) ^ cv;
        }
        if y != 0 {
            return None;
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as u32
        }
    }

    #[test]
    fn corrects_up_to_half_parity() {
        let mut rng = Rng(0x1234_5678_9abc);
        for trial in 0..300 {
            let parity = [2usize, 4, 8, 16, 32, 64][trial % 6];
            let len = 1 + (rng.next() as usize) % (255 - parity);
            let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            let mut cw = data.clone();
            cw.extend(encode(&data, parity));
            let orig = cw.clone();
            let nerr = (rng.next() as usize) % (parity / 2 + 1);
            let mut pos: Vec<usize> = Vec::new();
            while pos.len() < nerr {
                let p = rng.next() as usize % cw.len();
                if !pos.contains(&p) {
                    pos.push(p);
                }
            }
            for &p in &pos {
                cw[p] ^= 1 + (rng.next() % 255) as u8;
            }
            assert_eq!(decode(&mut cw, parity), Some(nerr), "trial {trial}");
            assert_eq!(cw, orig);
        }
    }

    #[test]
    fn detects_too_many_errors_mostly() {
        let mut rng = Rng(42);
        let mut miscorrect = 0;
        for _ in 0..200 {
            let data: Vec<u8> = (0..100).map(|_| rng.next() as u8).collect();
            let mut cw = data.clone();
            cw.extend(encode(&data, 16));
            for p in 0..20 {
                cw[p * 5] ^= 0x5a;
            }
            if decode(&mut cw, 16).is_some() {
                miscorrect += 1;
            }
        }
        assert!(miscorrect < 5, "miscorrect {miscorrect}");
    }
}
