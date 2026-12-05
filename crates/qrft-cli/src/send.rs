//! 送信: 連続コードをターミナルに表示する (上下 2 画素を 1 文字 "▀" + 前景色/背景色で描く)。

use crate::{CodeOpts, Payload, build_sender, summary};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::{cursor, execute, terminal};
use qrft_core::colorcode::{BORDER, GRID_PRESETS, QUIET};
use qrft_core::frame::FRAME_OVERHEAD;
use qrft_core::qr;
use qrft_core::symbol::{CodeKind, CodeSpec, Symbol};
use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

/// 上下に確保する行数 (見出し 1 行 + 案内 2 行)
const CHROME_ROWS: usize = 3;

/// 端末を元に戻すためのガード (パニック時も復元する)。
struct TermGuard;

impl TermGuard {
    fn enter() -> Result<TermGuard, String> {
        terminal::enable_raw_mode().map_err(|e| format!("端末を設定できません: {e}"))?;
        execute!(std::io::stdout(), terminal::EnterAlternateScreen, cursor::Hide).map_err(|e| e.to_string())?;
        Ok(TermGuard)
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

/// コード (余白込みモジュール数 m) を端末に描くときの拡大率。収まらなければ None。
fn fit_scale(m: usize, cols: usize, rows: usize) -> Option<usize> {
    let avail_rows = rows.saturating_sub(CHROME_ROWS);
    (1..=16).rev().find(|&k| k * m <= cols && (k * m).div_ceil(2) <= avail_rows)
}

/// 設定から、表示するコードの一辺のモジュール数 (余白込み) を見積もる。
fn modules_for(spec: CodeSpec, p: &Payload) -> Option<usize> {
    match spec.kind {
        CodeKind::Qr => {
            // ヘッダフレーム (名前・MIME・ハッシュ入り) とデータフレームの大きい方
            let max_len = (spec.size + FRAME_OVERHEAD).max(FRAME_OVERHEAD + 60 + p.name.len() + p.mime.len());
            let ec = [qr::EcLevel::L, qr::EcLevel::M, qr::EcLevel::Q][spec.ecc.min(2) as usize];
            qr::version_for(max_len, ec).map(|v| 17 + 4 * v as usize + 8)
        }
        CodeKind::Color(_) => Some(spec.size + 2 * BORDER + 2 * QUIET),
    }
}

pub fn run(p: &Payload, code: &CodeOpts, auto: Option<f32>) -> Result<(), String> {
    if !std::io::stdout().is_terminal() {
        return Err("send はターミナルで実行してください (画像に書き出すには export を使います)".into());
    }
    let (cols, rows) = terminal::size().map_err(|e| format!("端末の大きさを取得できません: {e}"))?;
    let (cols, rows) = (cols as usize, rows as usize);

    // サイズ指定が無ければ、端末に収まる最大のプリセットを選ぶ
    let spec = match code.size {
        Some(_) => code.spec(0)?,
        None => {
            let candidates: Vec<usize> = match code.kind() {
                CodeKind::Qr => qrft_core::CHUNK_PRESETS.iter().rev().map(|(s, _)| *s).chain([120, 60]).collect(),
                CodeKind::Color(_) => GRID_PRESETS.iter().rev().map(|(n, _)| *n).chain([32]).collect(),
            };
            let mut found = None;
            for s in candidates {
                let spec = code.spec(s)?;
                if modules_for(spec, p).is_some_and(|m| fit_scale(m, cols, rows).is_some()) {
                    found = Some(spec);
                    break;
                }
            }
            found.ok_or_else(|| {
                format!(
                    "端末 ({cols}×{rows}) が小さすぎてコードを表示できません。ウィンドウを大きくするか文字を小さくしてください"
                )
            })?
        }
    };
    if let Some(m) = modules_for(spec, p)
        && fit_scale(m, cols, rows).is_none()
    {
        return Err(format!(
            "このサイズのコードは {m}×{} 文字以上の端末が必要です (現在 {cols}×{rows})。--size を小さくするか、端末を大きくしてください",
            m.div_ceil(2) + CHROME_ROWS
        ));
    }

    let sender = build_sender(p, spec);
    let info = summary(p, &sender, spec);
    let mut symbols: Vec<Option<Symbol>> = vec![None; sender.len()];
    let mut idx = 0usize;
    let mut fps = auto.unwrap_or(2.0).clamp(0.2, 30.0);
    let mut playing = auto.is_some();
    let mut last_switch = Instant::now();
    let mut dirty = true;
    let mut note = String::new();

    let _guard = TermGuard::enter()?;
    loop {
        if dirty {
            if symbols[idx].is_none() {
                symbols[idx] = Some(spec.encode(sender.frame(idx))?);
            }
            draw(symbols[idx].as_ref().unwrap(), idx, sender.len(), &info, playing, fps, &note)?;
            dirty = false;
        }
        let timeout = if playing {
            Duration::from_secs_f32(1.0 / fps).saturating_sub(last_switch.elapsed())
        } else {
            Duration::from_secs(3600)
        };
        if !event::poll(timeout).map_err(|e| e.to_string())? {
            if playing {
                idx = (idx + 1) % sender.len();
                last_switch = Instant::now();
                dirty = true;
            }
            continue;
        }
        match event::read().map_err(|e| e.to_string())? {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                note.clear();
                let len = sender.len();
                match k.code {
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Right | KeyCode::PageDown | KeyCode::Char('n') => {
                        idx = (idx + 1) % len;
                        last_switch = Instant::now();
                    }
                    KeyCode::Left | KeyCode::PageUp | KeyCode::Backspace | KeyCode::Char('p') => {
                        idx = (idx + len - 1) % len;
                        last_switch = Instant::now();
                    }
                    KeyCode::Home | KeyCode::Char('0') => idx = 0,
                    KeyCode::Char('a') => {
                        playing = !playing;
                        last_switch = Instant::now();
                    }
                    KeyCode::Char('+') | KeyCode::Up => fps = (fps + 1.0).min(30.0),
                    KeyCode::Char('-') | KeyCode::Down => fps = (fps - 1.0).max(1.0),
                    _ => note = "Space/Enter/→: 次へ  ←: 戻る  a: 自動送り  q: 終了".into(),
                }
                dirty = true;
            }
            Event::Resize(..) => dirty = true,
            _ => {}
        }
    }
    Ok(())
}

fn draw(sym: &Symbol, idx: usize, len: usize, info: &str, playing: bool, fps: f32, note: &str) -> Result<(), String> {
    let (cols, rows) = terminal::size().map_err(|e| e.to_string())?;
    let (cols, rows) = (cols as usize, rows as usize);
    let m = sym.size_with_quiet();
    let mut out = String::with_capacity(cols * rows * 24);
    out.push_str("\x1b[0m\x1b[2J\x1b[H");
    let last = len - 1;
    let label = if idx == 0 { format!("#0 (情報) / {last}") } else { format!("#{idx} / {last}") };
    out.push_str(&format!("\x1b[1m{label}\x1b[0m  {}", truncate(info, cols.saturating_sub(label.len() + 4))));

    let Some(k) = fit_scale(m, cols, rows) else {
        out.push_str(&format!(
            "\r\n\r\n端末が小さすぎます ({cols}×{rows})。{m}×{} 文字以上にしてください。",
            m.div_ceil(2) + CHROME_ROWS
        ));
        return flush(&out);
    };
    let (_, rgba) = sym.render_rgba(1);
    let px = |x: usize, y: usize| -> [u8; 3] {
        let (mx, my) = (x / k, y / k);
        if my >= m {
            return [255, 255, 255];
        }
        let i = (my * m + mx) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2]]
    };
    let w = m * k;
    let h = w.div_ceil(2);
    let left = (cols - w) / 2;
    let top = 1 + (rows - CHROME_ROWS - h) / 2;
    for ty in 0..h {
        out.push_str(&format!("\x1b[{};{}H", top + ty + 1, left + 1));
        let mut prev: Option<([u8; 3], [u8; 3])> = None;
        for x in 0..w {
            let (a, b) = (px(x, ty * 2), px(x, ty * 2 + 1));
            if prev != Some((a, b)) {
                out.push_str(&format!("\x1b[38;2;{};{};{};48;2;{};{};{}m", a[0], a[1], a[2], b[0], b[1], b[2]));
                prev = Some((a, b));
            }
            out.push('▀');
        }
        out.push_str("\x1b[0m");
    }
    let mode = if playing { format!("自動送り {fps:.0} 枚/秒 (a: 停止)") } else { "手動送り".into() };
    let hint = if note.is_empty() {
        if idx == last && !playing {
            "最後のコードです。受信側で完了を確認してください  (←: 戻る  q: 終了)".to_string()
        } else {
            "受信側に ✅ が出たら Space / Enter / → で次へ   ←: 戻る  a: 自動送り  q: 終了".to_string()
        }
    } else {
        note.to_string()
    };
    out.push_str(&format!("\x1b[{};1H{}", rows - 1, truncate(&mode, cols)));
    out.push_str(&format!("\x1b[{};1H{}", rows, truncate(&hint, cols)));
    flush(&out)
}

fn flush(s: &str) -> Result<(), String> {
    let mut o = std::io::stdout();
    o.write_all(s.as_bytes()).and_then(|_| o.flush()).map_err(|e| e.to_string())
}

/// 表示幅 (全角 = 2) で切り詰める。
fn truncate(s: &str, width: usize) -> String {
    let mut w = 0;
    let mut out = String::new();
    for c in s.chars() {
        let cw = if (c as u32) < 0x1100 { 1 } else { 2 };
        if w + cw > width {
            break;
        }
        w += cw;
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits() {
        assert_eq!(fit_scale(74, 80, 40), Some(1));
        assert_eq!(fit_scale(74, 200, 80), Some(2));
        assert_eq!(fit_scale(100, 80, 40), None);
    }

    #[test]
    fn module_estimate_matches_real_qr() {
        let p = Payload { name: "a.bin".into(), mime: "application/octet-stream".into(), data: vec![7u8; 5000] };
        let spec = CodeSpec { kind: CodeKind::Qr, ecc: 0, size: 250 };
        let s = crate::build_sender(&p, spec);
        let real = (0..s.len()).map(|i| spec.encode(s.frame(i)).unwrap().size_with_quiet()).max().unwrap();
        assert!(modules_for(spec, &p).unwrap() >= real);
    }
}
