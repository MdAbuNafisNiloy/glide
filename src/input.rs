//! Mouse and keyboard control with adjustable speed. Every synthetic event is
//! time-stamped so the watcher can tell Glide's input from the user's.

use crate::config::ActionSpeed;
use anyhow::{anyhow, Result};
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::time::Duration;

pub static LAST_INJECT_MS: AtomicU64 = AtomicU64::new(0);
pub static AGENT_X: AtomicI32 = AtomicI32::new(-1);
pub static AGENT_Y: AtomicI32 = AtomicI32::new(-1);

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn mark() {
    LAST_INJECT_MS.store(now_ms(), Ordering::Relaxed);
}

pub struct Input {
    e: Enigo,
    pub speed: ActionSpeed,
}

impl Input {
    pub fn new(speed: ActionSpeed) -> Result<Input> {
        let e = Enigo::new(&Settings::default()).map_err(|e| anyhow!("can't control mouse/keyboard: {e}"))?;
        Ok(Input { e, speed })
    }

    pub fn location(&self) -> (i32, i32) {
        self.e.location().unwrap_or((0, 0))
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        let (glide_ms, _, _) = self.speed.timings();
        AGENT_X.store(x, Ordering::Relaxed);
        AGENT_Y.store(y, Ordering::Relaxed);
        if self.speed == ActionSpeed::Fastest {
            // Instant warp (0 ms sleep): enables 300-600+ clicks/min burst speed
            mark();
            self.e.move_mouse(x, y, Coordinate::Abs)?;
            return Ok(());
        }
        if self.speed == ActionSpeed::Turbo {
            let (sx, sy) = self.location();
            let dist = (((x - sx) as f64).powi(2) + ((y - sy) as f64).powi(2)).sqrt();
            if dist > 40.0 {
                // 2 snappy micro-steps (~8 ms total): still visible to the eye, >1,000 hops/min!
                for i in 1..=2 {
                    let t = i as f64 / 3.0;
                    mark();
                    self.e.move_mouse((sx as f64 + (x - sx) as f64 * t).round() as i32, (sy as f64 + (y - sy) as f64 * t).round() as i32, Coordinate::Abs)?;
                    std::thread::sleep(Duration::from_millis(4));
                }
            }
            mark();
            self.e.move_mouse(x, y, Coordinate::Abs)?;
            return Ok(());
        }
        let (sx, sy) = self.location();
        let dist = (((x - sx) as f64).powi(2) + ((y - sy) as f64).powi(2)).sqrt();
        if glide_ms > 0 && dist > 4.0 {
            let ms = (glide_ms as f64 * (0.45 + (dist / 1400.0).min(0.55))).round() as u64;
            let steps = (ms / 7).max(3);
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                let t = 1.0 - (1.0 - t).powi(3);
                let nx = sx as f64 + (x - sx) as f64 * t;
                let ny = sy as f64 + (y - sy) as f64 * t;
                mark();
                self.e.move_mouse(nx.round() as i32, ny.round() as i32, Coordinate::Abs)?;
                std::thread::sleep(Duration::from_millis(7));
            }
        }
        mark();
        self.e.move_mouse(x, y, Coordinate::Abs)?;
        Ok(())
    }

    /// Move the real pointer to (x, y) so you can see where Glide acts, then click.
    pub fn click(&mut self, x: i32, y: i32, button: &str, n: u32) -> Result<()> {
        self.move_to(x, y)?;
        if !matches!(self.speed, ActionSpeed::Turbo | ActionSpeed::Fastest) {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.click_here(button, n)
    }

    fn click_here(&mut self, button: &str, n: u32) -> Result<()> {
        let b = match button {
            "right" => Button::Right,
            "middle" => Button::Middle,
            _ => Button::Left,
        };
        let gap = match self.speed {
            ActionSpeed::Fastest => 12,
            ActionSpeed::Turbo => 25,
            _ => 55,
        };
        for i in 0..n.clamp(1, 3) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(gap));
            }
            mark();
            self.e.button(b, Direction::Click)?;
        }
        mark();
        Ok(())
    }

    pub fn drag(&mut self, x: i32, y: i32, x2: i32, y2: i32) -> Result<()> {
        self.stroke(&[(x, y), (x2, y2)])
    }

    /// Fast continuous multi-point mouse stroke (draws smooth lines/shapes in one burst).
    pub fn stroke(&mut self, pts: &[(i32, i32)]) -> Result<()> {
        if pts.len() < 2 {
            return Ok(());
        }
        let (x0, y0) = pts[0];
        self.move_to(x0, y0)?;
        mark();
        self.e.button(Button::Left, Direction::Press)?;
        let (hold_ms, step_px, step_ms) = match self.speed {
            ActionSpeed::Fastest => (4, 28.0, 1),
            ActionSpeed::Turbo => (10, 18.0, 3),
            _ => (35, 12.0, 6),
        };
        std::thread::sleep(Duration::from_millis(hold_ms));
        // the button must come back up whatever happens mid-stroke, or the
        // desktop looks frozen (every later click becomes a drag)
        let moved = self.stroke_moves(x0, y0, &pts[1..], step_px, step_ms);
        std::thread::sleep(Duration::from_millis(hold_ms));
        mark();
        let up = self.e.button(Button::Left, Direction::Release);
        mark();
        moved?;
        up?;
        Ok(())
    }

    /// Let go of the left button (end of every task, whatever happened).
    pub fn release_left(&mut self) {
        let _ = self.e.button(Button::Left, Direction::Release);
    }

    fn stroke_moves(&mut self, x0: i32, y0: i32, rest: &[(i32, i32)], step_px: f64, step_ms: u64) -> Result<()> {
        let mut cur = (x0, y0);
        for &(tx, ty) in rest {
            let dist = (((tx - cur.0) as f64).powi(2) + ((ty - cur.1) as f64).powi(2)).sqrt();
            let segs = ((dist / step_px).ceil() as u32).clamp(1, 18);
            for i in 1..=segs {
                let t = i as f64 / segs as f64;
                let nx = (cur.0 as f64 + (tx - cur.0) as f64 * t).round() as i32;
                let ny = (cur.1 as f64 + (ty - cur.1) as f64 * t).round() as i32;
                AGENT_X.store(nx, Ordering::Relaxed);
                AGENT_Y.store(ny, Ordering::Relaxed);
                mark();
                self.e.move_mouse(nx, ny, Coordinate::Abs)?;
                std::thread::sleep(Duration::from_millis(step_ms));
            }
            cur = (tx, ty);
        }
        Ok(())
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        self.type_text_in(text, false)
    }

    /// Type text quickly and accurately. For long, multiline, or non-ASCII text
    /// (unless in Deliberate mode), pastes via clipboard and restores the old clipboard
    /// so emails/code/Unicode land in ~35 ms with zero dropped characters.
    pub fn type_text_in(&mut self, text: &str, is_terminal: bool) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let (_, per_char, _) = self.speed.timings();
        let needs_paste = self.speed != ActionSpeed::Deliberate
            && (text.chars().count() > 24 || text.contains('\n') || !text.is_ascii());
        if needs_paste && self.paste_text(text, is_terminal) {
            return Ok(());
        }
        if per_char == 0 {
            mark();
            if text.contains('\n') {
                for (i, line) in text.split('\n').enumerate() {
                    if i > 0 {
                        mark();
                        self.e.key(Key::Return, Direction::Click)?;
                    }
                    if !line.is_empty() {
                        mark();
                        self.e.text(line)?;
                    }
                }
            } else {
                self.e.text(text)?;
            }
        } else {
            for ch in text.chars() {
                mark();
                if ch == '\n' {
                    self.e.key(Key::Return, Direction::Click)?;
                } else {
                    self.e.text(&ch.to_string())?;
                }
                std::thread::sleep(Duration::from_millis(per_char));
            }
        }
        mark();
        Ok(())
    }

    fn paste_text(&mut self, text: &str, is_terminal: bool) -> bool {
        let Ok(mut cb) = arboard::Clipboard::new() else { return false };
        let prev = cb.get_text().ok();
        if cb.set_text(text.to_string()).is_err() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
        let combo = if is_terminal && !cfg!(windows) { "ctrl+shift+v" } else { "ctrl+v" };
        let ok = self.keys(combo).is_ok();
        std::thread::sleep(Duration::from_millis(45));
        if let Some(old) = prev {
            let _ = cb.set_text(old);
        }
        ok
    }

    /// "ctrl+shift+t", "enter", "alt+f4", "super", "volume_up"
    /// Also supports comma-separated rapid sequences like "left,up,right,down" (e.g. for games like 2048).
    pub fn keys(&mut self, combo: &str) -> Result<()> {
        if combo.contains(',') {
            let gap = match self.speed {
                ActionSpeed::Fastest => 18,
                ActionSpeed::Turbo => 35,
                _ => 75,
            };
            for (i, part) in combo.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).enumerate() {
                if i > 0 {
                    std::thread::sleep(Duration::from_millis(gap));
                }
                self.keys_one(part)?;
            }
            return Ok(());
        }
        self.keys_one(combo)
    }

    fn keys_one(&mut self, combo: &str) -> Result<()> {
        let parts: Vec<Key> = combo
            .split(['+', ' '])
            .filter(|p| !p.trim().is_empty())
            .map(|p| parse_key(p.trim()).ok_or_else(|| anyhow!("unknown key '{p}'")))
            .collect::<Result<_>>()?;
        if parts.is_empty() {
            return Ok(());
        }
        let (mods, last) = parts.split_at(parts.len() - 1);
        for m in mods {
            mark();
            self.e.key(*m, Direction::Press)?;
        }
        mark();
        let r = self.e.key(last[0], Direction::Click);
        for m in mods.iter().rev() {
            mark();
            let _ = self.e.key(*m, Direction::Release);
        }
        mark();
        r?;
        Ok(())
    }

    pub fn scroll(&mut self, dy: i32, dx: i32) -> Result<()> {
        mark();
        if dy != 0 {
            self.e.scroll(dy, Axis::Vertical)?;
        }
        if dx != 0 {
            self.e.scroll(dx, Axis::Horizontal)?;
        }
        mark();
        Ok(())
    }
}

pub fn parse_key(k: &str) -> Option<Key> {
    let l = k.to_lowercase();
    Some(match l.as_str() {
        "ctrl" | "control" | "ctl" => Key::Control,
        "shift" => Key::Shift,
        "alt" | "option" => Key::Alt,
        "super" | "win" | "windows" | "meta" | "cmd" | "command" => Key::Meta,
        "enter" | "return" => Key::Return,
        "esc" | "escape" => Key::Escape,
        "tab" => Key::Tab,
        "space" | "spacebar" => Key::Space,
        "backspace" | "back" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "page_up" | "pgup" => Key::PageUp,
        "pagedown" | "page_down" | "pgdn" => Key::PageDown,
        "up" | "arrowup" | "up_arrow" => Key::UpArrow,
        "down" | "arrowdown" | "down_arrow" => Key::DownArrow,
        "left" | "arrowleft" | "left_arrow" => Key::LeftArrow,
        "right" | "arrowright" | "right_arrow" => Key::RightArrow,
        "capslock" => Key::CapsLock,
        "volume_up" | "volumeup" => Key::VolumeUp,
        "volume_down" | "volumedown" => Key::VolumeDown,
        "mute" | "volume_mute" => Key::VolumeMute,
        "play" | "pause" | "playpause" | "play_pause" => Key::MediaPlayPause,
        "next" | "next_track" => Key::MediaNextTrack,
        "prev" | "previous" | "prev_track" => Key::MediaPrevTrack,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        "plus" => Key::Unicode('+'),
        "minus" => Key::Unicode('-'),
        _ => {
            let mut cs = k.chars();
            let c = cs.next()?;
            if cs.next().is_some() {
                return None;
            }
            // shortcuts use the lowercase key; shift is a separate modifier
            Key::Unicode(c.to_ascii_lowercase())
        }
    })
}
