//! The small Glide panel, the see-through overlay (agent cursor, notes,
//! working border), global hotkey, Esc-Esc stop and voice wiring.

use crate::agent::{self, Ev, Shared};
use crate::config::{ActionSpeed, ConfirmLevel, DecisionKind, ModelRef, Price, Provider, Settings, SttEngine, TtsEngine, VoiceMode, Wire};
use crate::keys::{self, KeyEntry, KeyStore};
use crate::proactive::ProactiveEv;
use crate::voice::earcon::{self, Earcon};
use crate::voice::{models, stt, tts::Tts};
use eframe::egui::{self, Color32, RichText};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub static PANEL_FOCUSED: AtomicBool = AtomicBool::new(false);
pub static PANEL_HOVERED: AtomicBool = AtomicBool::new(false);
/// Settings → Behavior: pause while you click or type outside Glide.
pub static PAUSE_ON_USER: AtomicBool = AtomicBool::new(true);
/// True while the configured push-to-talk key is held down.
pub static PTT_HELD: AtomicBool = AtomicBool::new(false);
static PTT_KEY: Mutex<String> = Mutex::new(String::new());


#[derive(Clone)]
enum Line {
    You(String),
    Glide(String),
    Step(String),
    Err(String),
}

#[derive(PartialEq, Clone, Copy)]
enum View {
    Pill,
    Chat,
    Settings,
}

/// Sizes of the shapes (without the shadow margin).
const CLOUD: egui::Vec2 = egui::vec2(60.0, 60.0);
const CHIP_H: f32 = 32.0;
/// The resting island at the top of the screen.
const ISLAND: egui::Vec2 = egui::vec2(124.0, 32.0);
/// The island while a task runs.
const ISLAND_WORK_H: f32 = 40.0;
const ISL_TEXT: Color32 = Color32::from_rgb(236, 240, 250);
const ISL_MUTED: Color32 = Color32::from_rgb(140, 148, 170);
const HUD: egui::Vec2 = egui::vec2(640.0, 72.0);
const REVIEW_H: f32 = 208.0;
const WAIT_H: f32 = 92.0;
const PANEL_H: f32 = 340.0;
/// One row in the command bar's suggestion list.
const SUG_ROW: f32 = 34.0;
/// Width of the navigation column in Settings.
const SIDEBAR_W: f32 = 184.0;
const GAP: f32 = 8.0;
const SETTINGS: egui::Vec2 = egui::vec2(780.0, 600.0);

/// Window size at start (the idle cloud).
pub fn start_size() -> (f32, f32) {
    let m = margin();
    (ISLAND.x + 2.0 * m, ISLAND.y + 2.0 * m)
}

/// The island: a near-black pill with a soft shadow and a thin rim. While
/// `busy`, a light sweeps along its lower edge.
fn paint_island(p: &egui::Painter, r: egui::Rect, t: f32, busy: bool, warn: bool) {
    let rad = r.height() / 2.0;
    if GLASS.load(Ordering::Relaxed) {
        let sh = egui::epaint::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(110) };
        p.add(sh.as_shape(r, rad));
    }
    p.rect_filled(r, rad, Color32::from_rgb(7, 8, 13));
    let rim = if warn { WARN.gamma_multiply(0.8) } else { Color32::from_rgba_unmultiplied(120, 140, 255, 40) };
    p.rect_stroke(r, rad, egui::Stroke::new(1.0, rim), egui::StrokeKind::Inside);
    if busy && !warn {
        // a sweep of light under the island, like a scanner
        let w = r.width() - 2.0 * rad;
        let u = ((t * 0.9) % 1.0) * 2.0;
        let u = if u > 1.0 { 2.0 - u } else { u };
        let cx = r.left() + rad + w * u;
        let y = r.bottom() - 1.0;
        for i in 0..14 {
            let f = i as f32 / 14.0;
            let a = (1.0 - f) * 0.9;
            let half = 4.0 + f * 38.0;
            let col = lerp_c(pal().teal, pal().accent, f).gamma_multiply(a * 0.35);
            p.line_segment([egui::pos2((cx - half).max(r.left() + rad * 0.6), y), egui::pos2((cx + half).min(r.right() - rad * 0.6), y)], egui::Stroke::new(1.4, col));
        }
    }
}

/// The glowing core inside the island: a ring and a bright centre. It
/// spins while working, swells with your voice while listening and pulses
/// while speaking.
fn paint_core(p: &egui::Painter, c: egui::Pos2, r: f32, t: f32, level: f32, listening: bool, speaking: bool, busy: bool, off: bool) {
    let (a, b) = if off { (ISL_MUTED, ISL_MUTED) } else { (pal().teal, pal().accent) };
    let swell = if listening { (level * 60.0).min(1.0) } else { 0.0 };
    let pulse = if speaking { (t * 8.0).sin() * 0.5 + 0.5 } else { (t * 1.8).sin() * 0.5 + 0.5 };
    soft_disc(p, c, r * (2.0 + swell * 0.8), a.gamma_multiply(0.22 + 0.18 * pulse + 0.3 * swell));
    if busy {
        // three short arcs turning around the core
        for k in 0..3 {
            let a0 = t * 5.0 + k as f32 * std::f32::consts::TAU / 3.0;
            let pts: Vec<egui::Pos2> = (0..=8).map(|i| {
                let ang = a0 + i as f32 * 0.11;
                c + egui::vec2(ang.cos(), ang.sin()) * (r + 2.5)
            }).collect();
            p.add(egui::Shape::line(pts, egui::Stroke::new(1.6, lerp_c(a, b, k as f32 / 2.0))));
        }
    } else {
        p.circle_stroke(c, r + 1.5 + swell * 2.5, egui::Stroke::new(1.2, a.gamma_multiply(0.75)));
    }
    grad_circle(p, c, r * (0.62 + 0.12 * pulse), lerp_c(Color32::WHITE, a, 0.35), b, c.y - r, c.y + r);
    soft_disc(p, c, r * 0.45, Color32::from_white_alpha(170));
}

/// What the window looks like right now.
#[derive(PartialEq, Clone, Copy, Debug)]
enum Form {
    /// idle: just the little cloud
    Cloud,
    /// the cloud with a small label under it: listening, done, a note
    Chip,
    /// working: the dark glass task bar
    Hud,
    /// the task bar with a text box (cloud clicked or hotkey)
    Input,
    /// the task bar with the step list under it
    Details,
    Settings,
}

/// A card that drops out under the task bar or island.
#[derive(PartialEq, Clone)]
enum Card {
    Approve(String),
    Waiting(String),
    Reply(agent::ReplyState),
}

impl Card {
    fn width(&self) -> f32 {
        match self {
            Card::Approve(_) | Card::Waiting(_) => HUD.x,
            Card::Reply(rep) => {
                let longest = rep.text.split('\n').map(|l| l.chars().count()).max().unwrap_or(1) as f32;
                let est = longest * (rep.font_size * 0.56) + 46.0;
                est.clamp(290.0, 520.0)
            }
        }
    }

    fn height(&self) -> f32 {
        match self {
            Card::Approve(_) => REVIEW_H,
            Card::Waiting(_) => WAIT_H,
            Card::Reply(rep) => {
                let inner_w = (self.width() - 36.0).max(180.0);
                let chars_per_line = (inner_w / (rep.font_size * 0.55)).max(14.0);
                let mut lines = 0.0f32;
                for para in rep.text.split('\n') {
                    let len = para.chars().count().max(1) as f32;
                    lines += (len / chars_per_line).ceil();
                }
                let title_h = if rep.title.is_empty() { 0.0 } else { 18.0 };
                let body_h = lines * (rep.font_size * 1.38);
                (14.0 + title_h + body_h + 30.0).clamp(66.0, 320.0)
            }
        }
    }
}

/// See-through glass look (set at start when a compositor is running).
pub static GLASS: AtomicBool = AtomicBool::new(false);

/// Room around the shapes for their soft shadow (only with glass).
pub fn margin() -> f32 {
    if GLASS.load(Ordering::Relaxed) {
        16.0
    } else {
        0.0
    }
}

fn lerp_c(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()), f(a.a(), b.a()))
}

/// Cloudy white glass: soft shadow, frosted fill, a cool tint toward the
/// bottom and a hairline edge. `edge` adds a coloured rim (amber for a safety check).
fn paint_body(p: &egui::Painter, r: egui::Rect, radius: f32) {
    paint_glass(p, r, radius, None);
}

fn paint_glass(p: &egui::Painter, r: egui::Rect, radius: f32, edge: Option<Color32>) {
    let glass = GLASS.load(Ordering::Relaxed);
    let t = pal();
    if glass {
        let sh = egui::epaint::Shadow { offset: [0, 7], blur: 24, spread: 0, color: t.shadow };
        p.add(sh.as_shape(r, radius));
        if let Some(e) = edge {
            let glow = egui::epaint::Shadow { offset: [0, 0], blur: 16, spread: 0, color: e.gamma_multiply(0.30) };
            p.add(glow.as_shape(r, radius));
        }
    }
    p.rect_filled(r, radius, if glass { t.fill } else { t.solid });
    // bottom tint, shaped like the body itself (a fan over the rounded outline)
    let rad = radius.min(r.width() / 2.0).min(r.height() / 2.0);
    let y0 = r.top() + r.height() * 0.35;
    let col = |y: f32| if y <= y0 { Color32::TRANSPARENT } else { t.tint_bot.gamma_multiply(((y - y0) / (r.bottom() - y0).max(1.0)).clamp(0.0, 1.0)) };
    let mut mesh = egui::Mesh::default();
    let c = r.center();
    mesh.colored_vertex(c, col(c.y));
    let corners = [
        (egui::pos2(r.right() - rad, r.bottom() - rad), 0.0f32),
        (egui::pos2(r.left() + rad, r.bottom() - rad), 0.25),
        (egui::pos2(r.left() + rad, r.top() + rad), 0.5),
        (egui::pos2(r.right() - rad, r.top() + rad), 0.75),
    ];
    let n = 10;
    for (cc, a0) in corners {
        for i in 0..=n {
            let a = (a0 + 0.25 * i as f32 / n as f32) * std::f32::consts::TAU;
            let q = cc + egui::vec2(a.cos(), a.sin()) * (rad - 0.5).max(0.0);
            mesh.colored_vertex(q, col(q.y));
        }
    }
    let m = mesh.vertices.len() as u32;
    for i in 1..m {
        mesh.add_triangle(0, i, if i + 1 < m { i + 1 } else { 1 });
    }
    p.add(mesh);
    let rim = edge.map(|e| egui::Stroke::new(t.rim_w.max(1.5), e.gamma_multiply(0.9))).unwrap_or(egui::Stroke::new(t.rim_w, t.rim));
    p.rect_stroke(r, radius, rim, egui::StrokeKind::Inside);
    p.rect_stroke(r.shrink(1.5), (radius - 1.5).max(0.0), egui::Stroke::new(1.0, t.rim_in), egui::StrokeKind::Inside);
}

/// A filled circle shaded from `top` to `bot` down the height `y0..y1`.
fn grad_circle(p: &egui::Painter, c: egui::Pos2, r: f32, top: Color32, bot: Color32, y0: f32, y1: f32) {
    let mut m = egui::Mesh::default();
    let col = |y: f32| lerp_c(top, bot, (y - y0) / (y1 - y0).max(1.0));
    m.colored_vertex(c, col(c.y));
    let n = 32;
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let q = c + egui::vec2(a.cos(), a.sin()) * r;
        m.colored_vertex(q, col(q.y));
    }
    for i in 1..=n as u32 {
        m.add_triangle(0, i, i + 1);
    }
    p.add(m);
}

/// A soft radial glow: `col` at the centre fading to nothing at the rim.
fn soft_disc(p: &egui::Painter, c: egui::Pos2, r: f32, col: Color32) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(c, col);
    let n = 36;
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        m.colored_vertex(c + egui::vec2(a.cos(), a.sin()) * r, Color32::TRANSPARENT);
    }
    for i in 1..=n as u32 {
        m.add_triangle(0, i, i + 1);
    }
    p.add(m);
}

/// The Glide orb: a round violet-to-cyan badge with a white paper plane.
/// It breathes when idle, grows a pulsing halo with the mic level while
/// listening, and swaps the plane for moving voice bars while speaking.
fn paint_cloud(p: &egui::Painter, c: egui::Pos2, k: f32, a: f32, t: f32, level: f32, listening: bool, speaking: bool, off: bool) {
    if a <= 0.01 {
        return;
    }
    let breathe = 1.0 + (t * 1.6).sin() * 0.012;
    let k = k * breathe;
    let al = |col: Color32| col.gamma_multiply(a);
    let r = 21.0 * k;
    // glow, and a halo that follows the voice while listening
    let glow = if listening { pal().teal } else { pal().cloud_top };
    soft_disc(p, c + egui::vec2(0.0, 2.5 * k), r * 1.6, al(glow.gamma_multiply(if listening { 0.45 } else { 0.30 })));
    if listening {
        let pulse = (t * 2.4).sin() * 0.5 + 0.5;
        let lr = r + (3.5 + (level * 60.0).min(7.0) + pulse * 1.5) * k;
        p.circle_stroke(c, lr, egui::Stroke::new(1.6 * k, al(pal().teal.gamma_multiply(0.8))));
    }
    let (top, bot) = if off { (Color32::from_rgb(170, 176, 196), Color32::from_rgb(120, 128, 150)) } else { (pal().cloud_top, pal().cloud_bot) };
    grad_circle(p, c, r, al(top), al(bot), c.y - r, c.y + r);
    // a soft highlight high on the left, and a hairline rim
    soft_disc(p, c + egui::vec2(-7.0 * k, -8.0 * k), 13.0 * k, al(Color32::from_rgba_unmultiplied(255, 255, 255, 110)));
    p.circle_stroke(c, r, egui::Stroke::new(1.0, al(Color32::from_rgba_unmultiplied(255, 255, 255, 70))));
    if speaking {
        let base = [6.0, 12.0, 8.0, 12.0, 6.0];
        for (i, b) in base.iter().enumerate() {
            let wob = ((t * 9.0 + i as f32 * 1.3).sin() * 0.5 + 0.5) * 6.0;
            let h = (b + wob) * k * 0.8;
            let x = c.x + (-8.0 + i as f32 * 4.0) * k;
            p.rect_filled(egui::Rect::from_center_size(egui::pos2(x, c.y), egui::vec2(2.6 * k, h)), 1.3 * k, al(Color32::WHITE));
        }
        return;
    }
    paint_plane(p, c, r * 0.0036, al(Color32::WHITE), off);
    if off {
        p.line_segment([c + egui::vec2(-10.0 * k, -10.0 * k), c + egui::vec2(10.0 * k, 10.0 * k)], egui::Stroke::new(2.0 * k, al(Color32::WHITE)));
    }
}

/// The paper plane from the logo, drawn around `c`. `s` maps the logo's
/// 512-unit tile to points (the tile is about 240 units from centre to edge).
fn paint_plane(p: &egui::Painter, c: egui::Pos2, s: f32, white: Color32, dim: bool) {
    let q = |x: f32, y: f32| c + egui::vec2((x - 264.0) * s, (y - 262.0) * s);
    // motion trail
    let trail: Vec<egui::Pos2> = (0..=14)
        .map(|i| {
            let t = i as f32 / 14.0;
            let u = 1.0 - t;
            let x = u * u * u * 84.0 + 3.0 * u * u * t * 150.0 + 3.0 * u * t * t * 196.0 + t * t * t * 226.0;
            let y = u * u * u * 404.0 + 3.0 * u * u * t * 404.0 + 3.0 * u * t * t * 372.0 + t * t * t * 318.0;
            q(x, y)
        })
        .collect();
    p.add(egui::Shape::line(trail, egui::Stroke::new((22.0 * s).max(1.2), white.gamma_multiply(0.55))));
    let lift = if dim { 0.75 } else { 1.0 };
    p.add(egui::Shape::convex_polygon(vec![q(410.0, 112.0), q(236.0, 280.0), q(118.0, 246.0)], white.gamma_multiply(lift), egui::Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![q(410.0, 112.0), q(270.0, 404.0), q(236.0, 280.0)], lerp_c(white, Color32::from_rgb(200, 210, 255), 0.35).gamma_multiply(lift), egui::Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![q(236.0, 280.0), q(270.0, 404.0), q(214.0, 330.0)], lerp_c(white, Color32::from_rgb(150, 165, 245), 0.6).gamma_multiply(lift), egui::Stroke::NONE));
}

/// Elapsed-time ring: a faint track and a gradient arc that sweeps once a minute.
fn paint_ring(p: &egui::Painter, c: egui::Pos2, r: f32, secs: f32) {
    p.circle_stroke(c, r, egui::Stroke::new(3.5, pal().tint(34)));
    let frac = (secs % 60.0) / 60.0;
    let n = (64.0 * frac).ceil().max(2.0) as usize;
    let a0 = -std::f32::consts::FRAC_PI_2;
    for i in 0..n {
        let f0 = i as f32 / n as f32 * frac;
        let f1 = (i + 1) as f32 / n as f32 * frac;
        let (b0, b1) = (a0 + f0 * std::f32::consts::TAU, a0 + f1 * std::f32::consts::TAU);
        let col = lerp_c(pal().teal, pal().accent, f0 / frac.max(0.01));
        p.line_segment([c + egui::vec2(b0.cos(), b0.sin()) * r, c + egui::vec2(b1.cos(), b1.sin()) * r], egui::Stroke::new(3.5, col));
    }
    let s = secs as u32;
    p.text(c, egui::Align2::CENTER_CENTER, format!("{:02}:{:02}", s / 60, s % 60), egui::FontId::proportional(12.5), pal().text);
}

/// A row of thin bars: the mic level while listening, a ripple while Glide speaks,
/// a calm line otherwise.
fn paint_wave(p: &egui::Painter, r: egui::Rect, levels: &std::collections::VecDeque<f32>, t: f32, mode: u8) {
    let n = 18;
    let step = r.width() / n as f32;
    for i in 0..n {
        let x = r.left() + step * (i as f32 + 0.5);
        let env = 1.0 - ((i as f32 - (n as f32 - 1.0) / 2.0).abs() / (n as f32 / 2.0)).powf(1.6);
        let v = match mode {
            1 => levels.get(levels.len().saturating_sub(n) + i).copied().unwrap_or(0.0) * 14.0,
            2 => ((t * 8.0 + i as f32 * 0.7).sin() * 0.5 + 0.5) * env,
            _ => ((t * 2.0 + i as f32 * 0.5).sin() * 0.5 + 0.5) * env * 0.25,
        };
        let h = (3.0 + v.min(1.0) * (r.height() - 3.0)).max(3.0);
        let col = lerp_c(pal().teal, pal().accent, i as f32 / n as f32);
        p.rect_filled(egui::Rect::from_center_size(egui::pos2(x, r.center().y), egui::vec2(2.4, h)), 1.2, col);
    }
}

/// A small coloured dot used in the status caption.
fn dot(ui: &mut egui::Ui, c: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 12.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 3.2, c);
}

#[derive(PartialEq, Clone, Copy)]
enum Icon {
    Menu,
    Up,
    Down,
    Stop,
    Close,
}

/// A round 30px button with a painted icon (no font glyphs needed).
fn icon_button(ui: &mut egui::Ui, icon: Icon, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::click());
    paint_icon_button(ui, r, &resp, icon, on);
    resp
}

fn paint_icon_button(ui: &egui::Ui, r: egui::Rect, resp: &egui::Response, icon: Icon, on: bool) {
    let p = ui.painter();
    let c = r.center();
    let fill = match icon {
        Icon::Stop => RED,
        _ if on => pal().accent.gamma_multiply(0.15),
        _ if resp.hovered() => pal().accent.gamma_multiply(0.14),
        _ => Color32::TRANSPARENT,
    };
    p.circle_filled(c, if icon == Icon::Stop { 12.0 } else { 14.0 }, fill);
    let fg = match icon {
        Icon::Stop => Color32::WHITE,
        _ if on => pal().accent,
        _ => pal().muted,
    };
    let st = egui::Stroke::new(1.8, fg);
    match icon {
        Icon::Menu => {
            for dy in [-5.0, 0.0, 5.0] {
                p.line_segment([c + egui::vec2(-6.0, dy), c + egui::vec2(6.0, dy)], st);
            }
        }
        Icon::Up => {
            p.line_segment([c + egui::vec2(-5.0, 2.5), c + egui::vec2(0.0, -2.5)], st);
            p.line_segment([c + egui::vec2(0.0, -2.5), c + egui::vec2(5.0, 2.5)], st);
        }
        Icon::Down => {
            p.line_segment([c + egui::vec2(-5.0, -2.5), c + egui::vec2(0.0, 2.5)], st);
            p.line_segment([c + egui::vec2(0.0, 2.5), c + egui::vec2(5.0, -2.5)], st);
        }
        Icon::Stop => {
            p.rect_filled(egui::Rect::from_center_size(c, egui::vec2(8.0, 8.0)), 1.5, fg);
        }
        Icon::Close => {
            p.line_segment([c + egui::vec2(-4.5, -4.5), c + egui::vec2(4.5, 4.5)], st);
            p.line_segment([c + egui::vec2(-4.5, 4.5), c + egui::vec2(4.5, -4.5)], st);
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Overview,
    Models,
    Keys,
    Voice,
    Memory,
    Behavior,
    Theme,
    Usage,
}

impl Tab {
    const ALL: [Tab; 8] = [Tab::Overview, Tab::Models, Tab::Keys, Tab::Voice, Tab::Memory, Tab::Behavior, Tab::Theme, Tab::Usage];

    fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Models => "Models",
            Tab::Keys => "API keys",
            Tab::Voice => "Voice",
            Tab::Memory => "Memory",
            Tab::Behavior => "Behavior",
            Tab::Theme => "Appearance",
            Tab::Usage => "Usage",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Tab::Overview => "Status, shortcuts and your recent tasks.",
            Tab::Models => "Main planner, Quick model for instant Q&A, and Decision checker.",
            Tab::Keys => "Keys stay on this computer and never go in the log.",
            Tab::Voice => "Speech recognition (Vosk / Whisper), voice mode, and spoken replies.",
            Tab::Memory => "Personal facts Glide remembers and zero-cost learned routines.",
            Tab::Behavior => "Hotkey, spending cap, safety, vision and proactive assistant options.",
            Tab::Theme => "Colours only; everything stays where it is.",
            Tab::Usage => "Tokens, cost and model prices.",
        }
    }
}

fn tts_label(e: TtsEngine) -> &'static str {
    match e {
        TtsEngine::Cloud => "Cloud voice (most natural, needs a key)",
        TtsEngine::Piper => "Natural offline voice (Piper)",
        TtsEngine::System => "System voice (robotic, no download)",
        TtsEngine::Off => "Off",
    }
}

/// Offline Piper voices worth offering (id, description).
const PIPER_VOICES: [(&str, &str); 8] = [
    ("en_US-lessac-medium", "Lessac · US female (fast, reliable default)"),
    ("en_US-amy-low", "Amy Low · US female (ultra-fast, low CPU)"),
    ("en_GB-alan-low", "Alan Low · British male (ultra-fast, low CPU)"),
    ("en_GB-alan-medium", "Alan · British male"),
    ("en_GB-northern_english_male-medium", "Northern English male"),
    ("en_US-ryan-high", "Ryan · US male, high quality"),
    ("en_GB-jenny_dioco-medium", "Jenny · British female"),
    ("en_US-amy-medium", "Amy · US female"),
];

pub const GEMINI_TTS_MODEL: &str = "gemini-2.5-flash-preview-tts";

/// Gemini speech voices (id, description).
const GEMINI_VOICES: [(&str, &str); 8] = [
    ("Charon", "informative male"),
    ("Orus", "firm male"),
    ("Iapetus", "clear male"),
    ("Fenrir", "excitable male"),
    ("Kore", "firm female"),
    ("Zephyr", "bright female"),
    ("Aoede", "breezy female"),
    ("Puck", "upbeat"),
];

/// OpenAI-style cloud voices (id, description).
const CLOUD_VOICES: [(&str, &str); 8] = [
    ("fable", "British, warm"),
    ("onyx", "deep male"),
    ("ash", "clear male"),
    ("echo", "calm male"),
    ("sage", "measured"),
    ("nova", "bright female"),
    ("coral", "friendly female"),
    ("alloy", "neutral"),
];

/// Ideas shown under the command bar before you have a history.
const EXAMPLES: [&str; 7] = [
    "Open YouTube and search lo-fi music",
    "Open Firefox and go to github.com",
    "Open my Downloads folder",
    "Turn the volume up",
    "Open the Wi-Fi settings",
    "What's 15% of 80?",
    "Search the web for today's weather",
];

fn history_path() -> std::path::PathBuf {
    crate::config::data_dir().join("history.txt")
}

fn load_history() -> Vec<String> {
    std::fs::read_to_string(history_path()).map(|t| t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()).unwrap_or_default()
}

enum Bg {
    Models(String, Result<Vec<String>, String>),
    Hotkey,
    VoiceReady(Result<(), String>),
}

pub struct GlideApp {
    s: Settings,
    ks: KeyStore,
    sh: Arc<Shared>,
    rx: Receiver<Ev>,
    tx: Sender<Ev>,
    bg_rx: Receiver<Bg>,
    bg_tx: Sender<Bg>,
    lines: Vec<Line>,
    input: String,
    status: String,
    view: View,
    tab: Tab,
    listener: Option<stt::Listener>,
    partial: String,
    mic_on: bool,
    mic_error: Option<String>,
    tts: Tts,
    spoke_this_task: bool,
    last_tts_end: Instant,
    /// what Glide said lately, so its own voice coming back is never taken as a request
    said_recent: std::collections::VecDeque<(Instant, String)>,
    /// a short "didn't catch that" hint in the pill
    heard_hint: Option<(String, Instant)>,
    /// the next task comes from the microphone
    voice_next: bool,
    /// the first step of this task was said out loud (so you hear it started)
    first_step_said: bool,
    dl: Arc<Mutex<models::Progress>>,
    dl_running: bool,
    models_cache: std::collections::HashMap<String, Vec<String>>,
    new_key: std::collections::HashMap<String, (String, String)>,
    show_key: Option<(String, usize)>,
    hotkeys: Option<global_hotkey::GlobalHotKeyManager>,
    hotkey_id: Option<u32>,
    hotkey_err: Option<String>,
    overlay_on: bool,
    queue: std::collections::VecDeque<String>,
    now_doing: String,
    focus_input: bool,
    /// the window's current inner size
    applied: egui::Vec2,
    /// when the running task started (for the time ring)
    task_started: Option<Instant>,
    /// recent mic levels for the voice bars
    levels: std::collections::VecDeque<f32>,
    /// the review card's picture of the target, and a key to tell when it changes
    preview: Option<(egui::TextureHandle, usize)>,
    last_card_h: f32,
    /// the frame the cloud's right-click menu was last open (the window grows to fit it)
    menu_seen: u64,
    /// the text box is open (orb clicked or hotkey)
    input_open: bool,
    /// when the last task finished, and what to show for it
    done_at: Option<(Instant, String)>,
    /// grow toward the left (panel sits on the right half of the screen)
    anchor_right: bool,
    last_progress: String,
    last_progress_said: Instant,
    notice: Option<(String, Instant)>,
    new_provider: String,
    /// tasks you gave before (newest last), kept in history.txt
    history: Vec<String>,
    /// the highlighted suggestion under the command bar
    sug_sel: Option<usize>,
    /// filter for the provider list in Settings → API keys
    key_filter: String,
    /// events from the proactive background monitor (timers, watchers, clipboard quick-actions)
    proactive_rx: Receiver<ProactiveEv>,
    /// opt-in 1-click contextual suggestion chip shown briefly under the island
    proactive_sug: Option<(crate::proactive::Suggestion, Instant)>,
    /// hot follow-up conversation window (no wake word needed while active)
    follow_up_until: Option<Instant>,
    /// edit buffers for Settings → Memory
    mem_name_buf: String,
    mem_fact_buf: String,
    /// tracks whether the current task already wrote/styled the persistent Reply Card
    reply_rev_at_task_start: u64,
    reply_started_this_task: bool,
    /// active trial Gemini Live multimodal session (voice + screen + live tools)
    live: Option<crate::live::LiveSession>,
    live_status: String,
    live_reply_open: bool,
    /// what Live said this turn (log only, never shown)
    live_said: String,
    /// Live dropped: try to reconnect at this time
    live_retry_at: Option<Instant>,
    ctx: egui::Context,
}

fn notify_of(ctx: &egui::Context) -> agent::Notify {
    let c = ctx.clone();
    Arc::new(move || c.request_repaint_after(std::time::Duration::from_millis(25)))
}

impl GlideApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> GlideApp {
        let first_run = !Settings::path().exists();
        let mut s = Settings::load();
        // the natural voice is an optional extra; without its files use the system voice
        if s.tts_engine == TtsEngine::Piper && !models::piper_exe().exists() {
            s.tts_engine = TtsEngine::System;
        }
        crate::cursor::set_enabled(true);
        PAUSE_ON_USER.store(s.pause_on_user, Ordering::Relaxed);
        crate::apps::CHROMIUM_A11Y.store(s.chromium_a11y, Ordering::Relaxed);
        crate::proactive::PROACTIVE_ENABLED.store(s.proactive_enabled, Ordering::Relaxed);
        crate::proactive::CLIPBOARD_PROACTIVE.store(s.proactive_clipboard, Ordering::Relaxed);
        *PTT_KEY.lock().unwrap() = s.ptt_key.clone();
        let ks = KeyStore::load();
        {
            // cloud voice: switch to a provider you actually have a key for
            let has = |id: &str| ks.providers.get(id).map(|v| !v.is_empty()).unwrap_or(false);
            if !has(&s.cloud_voice_provider) && has("gemini") {
                s.cloud_voice_provider = "gemini".into();
                s.cloud_voice_model = GEMINI_TTS_MODEL.into();
                s.cloud_voice = "Charon".into();
            }
        }
        keys::set_global(ks.clone());
        let (tx, rx) = channel();
        let (bg_tx, bg_rx) = channel();
        let (pro_tx, pro_rx) = channel();
        let sh = Arc::new(Shared::default());
        set_theme(&s.theme);
        style(&cc.egui_ctx);
        let tts = Tts::from_settings(&s);
        let mem_name_buf = crate::memory::snapshot().user_name;
        let mut app = GlideApp {
            ks,
            sh: sh.clone(),
            rx,
            tx,
            bg_rx,
            bg_tx: bg_tx.clone(),
            lines: vec![],
            input: String::new(),
            status: "Ready".into(),
            view: View::Pill,
            tab: Tab::Overview,
            listener: None,
            partial: String::new(),
            mic_on: false,
            mic_error: None,
            tts,
            spoke_this_task: false,
            last_tts_end: Instant::now(),
            said_recent: std::collections::VecDeque::new(),
            heard_hint: None,
            voice_next: false,
            first_step_said: false,
            dl: Arc::new(Mutex::new(models::Progress::default())),
            dl_running: false,
            models_cache: Default::default(),
            new_key: Default::default(),
            show_key: None,
            hotkeys: None,
            hotkey_id: None,
            hotkey_err: None,
            overlay_on: true,
            queue: Default::default(),
            now_doing: String::new(),
            focus_input: false,
            applied: CLOUD,
            task_started: None,
            levels: Default::default(),
            preview: None,
            last_card_h: REVIEW_H,
            menu_seen: 0,
            input_open: false,
            done_at: None,
            anchor_right: true,
            last_progress: String::new(),
            last_progress_said: Instant::now(),
            notice: None,
            new_provider: String::new(),
            history: load_history(),
            sug_sel: None,
            key_filter: String::new(),
            proactive_rx: pro_rx,
            proactive_sug: None,
            follow_up_until: None,
            mem_name_buf,
            mem_fact_buf: String::new(),
            reply_rev_at_task_start: 0,
            reply_started_this_task: false,
            live: None,
            live_status: String::new(),
            live_reply_open: false,
            live_said: String::new(),
            live_retry_at: None,
            ctx: cc.egui_ctx.clone(),
            s,
        };
        if app.ks.providers.values().all(|v| v.is_empty()) && app.s.provider(&app.s.main.provider).map(|p| p.needs_key).unwrap_or(true) {
            app.lines.push(Line::Glide("Add an API key in Settings → API keys to start. Local commands like \"open firefox\" work without one.".into()));
        }
        if first_run {
            // first start: show the checklist so a key and the voice get set up
            app.view = View::Settings;
            app.tab = Tab::Overview;
        }
        // GLIDE_DEMO opens one view at start (used to take the README screenshots)
        match std::env::var("GLIDE_DEMO").unwrap_or_default().as_str() {
            "settings" => app.view = View::Settings,
            "command" => {
                app.view = View::Pill;
                app.input_open = true;
            }
            "activity" => {
                app.view = View::Chat;
                app.lines = vec![
                    Line::You("Open Firefox and go to github.com".into()),
                    Line::Step("Opening Firefox".into()),
                    Line::Step("Going to github.com".into()),
                    Line::Glide("Done. GitHub is open.".into()),
                ];
            }
            _ => {}
        }
        // the natural voice changed (new default) but its file isn't here yet: fetch it quietly
        if app.s.tts_engine == TtsEngine::Piper && models::piper_exe().exists() && !models::voice_model(&app.s.piper_voice).exists() {
            app.start_voice_download(true);
        }
        app.register_hotkey();
        start_watchers(sh, cc.egui_ctx.clone(), bg_tx);
        crate::proactive::start(pro_tx, notify_of(&cc.egui_ctx));
        let test_mic = std::env::var_os("GLIDE_TEST_HEAR").is_some();
        if app.s.voice_enabled && app.s.live_enabled && !test_mic {
            // Gemini Live by default; set_live falls back to the local mic if it can't start
            app.set_live(true);
        } else if (app.s.voice_enabled && stt::ready_for(&app.s).is_ok()) || test_mic {
            app.set_mic(true);
        }
        app
    }

    /// Live couldn't start or dropped: go back to the local recognizer so Glide never goes deaf.
    fn live_fallback(&mut self) {
        if self.s.live_enabled {
            self.live_retry_at = Some(Instant::now() + Duration::from_secs(15));
        }
        if self.s.voice_enabled && !self.mic_on && stt::ready_for(&self.s).is_ok() {
            crate::log::info("live unavailable: listening with the local recognizer");
            self.set_mic(true);
        }
    }

    fn register_hotkey(&mut self) {
        use global_hotkey::hotkey::HotKey;
        use std::str::FromStr;
        if self.hotkeys.is_none() {
            match global_hotkey::GlobalHotKeyManager::new() {
                Ok(m) => self.hotkeys = Some(m),
                Err(e) => {
                    self.hotkey_err = Some(format!("global hotkey unavailable: {e}"));
                    return;
                }
            }
        }
        let m = self.hotkeys.as_ref().unwrap();
        if let Some(id) = self.hotkey_id.take() {
            if let Ok(h) = HotKey::from_str(&self.s.hotkey) {
                if h.id() != id {
                    // unregister by building the old one is not possible without its text; ignore
                }
            }
        }
        match HotKey::from_str(&self.s.hotkey.replace(' ', "")) {
            Ok(h) => match m.register(h) {
                Ok(()) => {
                    self.hotkey_id = Some(h.id());
                    self.hotkey_err = None;
                }
                Err(e) => self.hotkey_err = Some(format!("couldn't register {}: {e}", self.s.hotkey)),
            },
            Err(e) => self.hotkey_err = Some(format!("bad hotkey {}: {e}", self.s.hotkey)),
        }
    }

    fn set_mic(&mut self, on: bool) {
        if on {
            if let Some(l) = &self.listener {
                l.muted.store(false, Ordering::SeqCst);
                self.mic_on = true;
                return;
            }
            let started = match std::env::var_os("GLIDE_TEST_HEAR") {
                Some(p) => Ok(stt::start_scripted(p.into(), notify_of(&self.ctx))),
                None => stt::start_with_settings(&self.s, notify_of(&self.ctx)),
            };
            match started {
                Ok(l) => {
                    self.listener = Some(l);
                    self.mic_on = true;
                    self.mic_error = None;
                }
                Err(e) => {
                    self.mic_on = false;
                    self.mic_error = Some(e.to_string());
                }
            }
        } else {
            if let Some(l) = &self.listener {
                l.muted.store(true, Ordering::SeqCst);
            }
            self.mic_on = false;
            self.partial.clear();
        }
    }

    fn submit(&mut self, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let l = text.to_lowercase();
        let l = l.trim_end_matches(['.', '!']);
        // answers to a pending "Okay to ...?"
        if self.sh.pending_ok.lock().unwrap().is_some() {
            if let Some(yes) = yes_no(l) {
                *self.sh.ok_answer.lock().unwrap() = Some(yes);
                self.lines.push(Line::You(text));
                return;
            }
        }
        if ["stop", "stop it", "cancel", "never mind", "nevermind", "abort", "quit it"].contains(&l) || is_stop_phrase(l) {
            self.stop();
            self.lines.push(Line::You(text));
            return;
        }
        // When Gemini Live trial session is active, route normal messages straight into Live
        // while keeping instant local audio/output/live toggles working at 0 ms!
        if self.live.is_some() {
            if let Some(loc) = crate::local::parse(&text) {
                match loc {
                    crate::local::Local::SetLive(on) => {
                        self.set_live(on);
                        return;
                    }
                    crate::local::Local::SetAudio(on) => {
                        self.s.speak_replies = on;
                        if let Some(lv) = &self.live {
                            lv.audio_out.store(on, Ordering::Relaxed);
                        }
                        if !on {
                            self.tts.stop();
                        }
                        let _ = self.s.save();
                        self.notice = Some((if on { "Audio replies on".into() } else { "Audio replies muted".into() }, Instant::now()));
                        return;
                    }
                    crate::local::Local::Output(patch) => {
                        self.sh.reply.lock().unwrap().apply_patch(&patch);
                        return;
                    }
                    _ => {}
                }
            }
            self.lines.push(Line::You(text.clone()));
            self.remember(&text);
            if let Some(lv) = &self.live {
                lv.send_text(text);
            }
            return;
        }
        self.lines.push(Line::You(text.clone()));
        if self.sh.busy.load(Ordering::SeqCst) {
            if is_steering(l) {
                // a correction to the task under way
                self.sh.steering.lock().unwrap().push(text);
            } else {
                // a new command replaces the task under way: stop it and start this
                // one as soon as it has wound down (Done("Stopped") runs the queue)
                self.remember(&text);
                self.stop();
                self.queue.push_back(text);
                self.lines.push(Line::Step("Switching to that".into()));
            }
            return;
        }
        // Only stop TTS when actively speaking so the warm Piper process stays loaded (~30 ms replies!)
        if self.tts.speaking.load(Ordering::Relaxed) {
            self.tts.stop();
        }
        crate::guide::hide();
        self.proactive_sug = None;
        self.remember(&text);
        self.start_task(text);
    }

    /// Keep a task in the history (newest last, no repeats, at most 50).
    fn remember(&mut self, t: &str) {
        self.history.retain(|h| !h.eq_ignore_ascii_case(t));
        self.history.push(t.to_string());
        if self.history.len() > 50 {
            let n = self.history.len() - 50;
            self.history.drain(0..n);
        }
        let _ = std::fs::create_dir_all(crate::config::data_dir());
        let _ = std::fs::write(history_path(), self.history.join("\n"));
    }

    fn clear_history(&mut self) {
        self.history.clear();
        let _ = std::fs::remove_file(history_path());
    }

    /// What to offer under the command bar: recent tasks, then ideas, both
    /// filtered by what is typed. (is_recent, text)
    fn suggestions(&self) -> Vec<(bool, String)> {
        let typed = self.input.trim();
        let q = typed.to_lowercase();
        let mut out: Vec<(bool, String)> = vec![];
        for h in self.history.iter().rev() {
            if out.len() >= 4 {
                break;
            }
            if (q.is_empty() || h.to_lowercase().contains(&q)) && !h.eq_ignore_ascii_case(typed) && !out.iter().any(|(_, x)| x.eq_ignore_ascii_case(h)) {
                out.push((true, h.clone()));
            }
        }
        let ideas = if self.history.is_empty() { 5 } else { 3 };
        let n = out.len();
        for ex in EXAMPLES {
            if out.len() >= n + ideas {
                break;
            }
            if (q.is_empty() || ex.to_lowercase().contains(&q)) && !ex.eq_ignore_ascii_case(typed) && !out.iter().any(|(_, x)| x.eq_ignore_ascii_case(ex)) {
                out.push((false, ex.to_string()));
            }
        }
        out
    }

    /// Height of the suggestion list (0 when there is nothing to offer).
    fn suggest_h(&self) -> f32 {
        let s = self.suggestions();
        if s.is_empty() {
            return 0.0;
        }
        let groups = s.iter().any(|x| x.0) as usize + s.iter().any(|x| !x.0) as usize;
        12.0 + groups as f32 * 24.0 + s.len() as f32 * SUG_ROW + 8.0
    }

    /// The suggestion list under the command bar. Click one (or pick it with
    /// the arrow keys and press Enter) to run it.
    fn suggest_view(&mut self, ui: &mut egui::Ui, r: egui::Rect) {
        let items = self.suggestions();
        let p = ui.painter().clone();
        let mut y = r.top() + 10.0;
        let mut last: Option<bool> = None;
        let mut pick = None;
        for (i, (recent, text)) in items.iter().enumerate() {
            if last != Some(*recent) {
                p.text(egui::pos2(r.left() + 22.0, y + 12.0), egui::Align2::LEFT_CENTER, if *recent { "RECENT" } else { "TRY SAYING" }, egui::FontId::proportional(10.5), pal().muted);
                y += 24.0;
                last = Some(*recent);
            }
            let row = egui::Rect::from_min_size(egui::pos2(r.left() + 10.0, y), egui::vec2(r.width() - 20.0, SUG_ROW - 3.0));
            let resp = ui.interact(row, egui::Id::new(("sug", i)), egui::Sense::click());
            let sel = self.sug_sel == Some(i);
            if sel {
                p.rect_filled(row, 9.0, pal().accent.gamma_multiply(if pal().dark { 0.30 } else { 0.14 }));
            } else if resp.hovered() {
                p.rect_filled(row, 9.0, pal().tint(16));
            }
            let ic = egui::pos2(row.left() + 18.0, row.center().y);
            let st = egui::Stroke::new(1.4, if sel { pal().accent } else { pal().muted });
            if *recent {
                // a small clock
                p.circle_stroke(ic, 6.0, st);
                p.line_segment([ic, ic + egui::vec2(0.0, -3.5)], st);
                p.line_segment([ic, ic + egui::vec2(2.8, 0.0)], st);
            } else {
                // an arrow
                p.line_segment([ic + egui::vec2(-5.0, 0.0), ic + egui::vec2(5.0, 0.0)], st);
                p.line_segment([ic + egui::vec2(1.5, -3.5), ic + egui::vec2(5.0, 0.0)], st);
                p.line_segment([ic + egui::vec2(1.5, 3.5), ic + egui::vec2(5.0, 0.0)], st);
            }
            let clip = egui::Rect::from_min_max(egui::pos2(row.left() + 34.0, row.top()), egui::pos2(row.right() - 64.0, row.bottom()));
            p.with_clip_rect(clip).text(egui::pos2(row.left() + 36.0, row.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(14.0), pal().text);
            if sel || resp.hovered() {
                let kc = egui::Rect::from_min_size(egui::pos2(row.right() - 56.0, row.center().y - 10.0), egui::vec2(46.0, 20.0));
                p.rect_filled(kc, 6.0, pal().tint(20));
                p.text(kc.center(), egui::Align2::CENTER_CENTER, "Enter", egui::FontId::proportional(11.0), pal().muted);
            }
            if resp.clicked() {
                pick = Some(text.clone());
            }
            y += SUG_ROW;
        }
        if let Some(t) = pick {
            self.input.clear();
            self.input_open = false;
            self.sug_sel = None;
            self.submit(t);
        }
    }

    fn start_task(&mut self, text: String) {
        self.task_started = Some(Instant::now());
        self.spoke_this_task = false;
        self.reply_rev_at_task_start = self.sh.reply.lock().unwrap().rev;
        self.reply_started_this_task = false;
        self.sh.from_voice.store(self.voice_next, Ordering::SeqCst);
        self.first_step_said = false;
        *self.sh.target_window.lock().unwrap() = LAST_FOREIGN.lock().unwrap().clone();
        let mut s = self.s.clone();
        s.prices = self.s.prices.clone();
        self.status = "Working".into();
        self.now_doing.clear();
        self.last_progress.clear();
        // Keep the working island visibly on top of whatever app opens
        self.ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        crate::wm::keep_above_own();
        agent::spawn(s, self.sh.clone(), self.tx.clone(), notify_of(&self.ctx), text);
    }

    fn set_live(&mut self, on: bool) {
        if on {
            if self.live.is_some() {
                return;
            }
            // Pause local STT mic so only Gemini Live owns the cpal input stream
            if self.mic_on {
                self.set_mic(false);
            }
            self.tts.stop();
            match crate::live::LiveSession::start(
                self.s.clone(),
                self.sh.clone(),
                self.tx.clone(),
                notify_of(&self.ctx),
                self.s.speak_replies,
            ) {
                Ok(sess) => {
                    self.live = Some(sess);
                    self.live_status = "Live · Connecting…".into();
                    self.live_reply_open = false;
                    self.s.live_enabled = true;
                    let _ = self.s.save();
                    self.notice = Some((format!("Connecting {}…", self.s.live_model), Instant::now()));
                }
                Err(e) => {
                    let msg = e.to_string();
                    crate::log::warn(&format!("live start failed: {}", crate::keys::redact(&msg)));
                    self.notice = Some((msg.clone(), Instant::now()));
                    {
                        let mut rep = self.sh.reply.lock().unwrap();
                        rep.title = "Gemini Live".into();
                        rep.set_text(msg);
                    }
                    self.live_fallback();
                    // couldn't even start (no key, no network): try again much later
                    if self.live_retry_at.is_some() {
                        self.live_retry_at = Some(Instant::now() + Duration::from_secs(60));
                    }
                }
            }
        } else {
            if let Some(sess) = self.live.take() {
                sess.stop();
            }
            self.live_status.clear();
            self.live_reply_open = false;
            // only until Glide restarts: Live stays the default ear (a stray
            // "stop live" or a click must not leave the user on the weak local
            // recognizer for good)
            self.live_retry_at = None;
            self.notice = Some(("Gemini Live paused".into(), Instant::now()));
            if self.s.voice_enabled && !self.mic_on && stt::ready_for(&self.s).is_ok() {
                self.set_mic(true);
            }
        }
    }

    fn stop(&mut self) {
        self.queue.clear();
        self.sh.stop.store(true, Ordering::SeqCst);
        *self.sh.ok_answer.lock().unwrap() = Some(false);
        self.tts.stop();
        if self.sh.busy.load(Ordering::SeqCst) {
            self.status = "Stopping".into();
        }
    }

    fn next_in_queue(&mut self) {
        if let Some(t) = self.queue.pop_front() {
            // the last task ended; the next one you gave starts right away
            self.sh.stop.store(false, Ordering::SeqCst);
            self.start_task(t);
        }
    }

    fn speak(&mut self, t: &str) {
        if self.s.speak_replies && self.s.tts_engine != TtsEngine::Off {
            self.say_out(t);
            self.spoke_this_task = true;
        }
        if self.s.follow_up_secs > 0 {
            self.follow_up_until = Some(Instant::now() + Duration::from_secs(self.s.follow_up_secs));
        }
    }

    /// Speak, and remember it so the mic doesn't hear it as a new request.
    fn say_out(&mut self, t: &str) {
        self.tts.say(t);
        self.last_tts_end = Instant::now();
        self.go_deaf();
        self.said_recent.push_back((Instant::now(), t.to_string()));
        while self.said_recent.len() > 8 || self.said_recent.front().map(|(w, _)| w.elapsed() > Duration::from_secs(60)).unwrap_or(false) {
            self.said_recent.pop_front();
        }
    }

    /// Stop feeding the recognizer right away (Glide is about to talk).
    fn go_deaf(&mut self) {
        if let Some(l) = &self.listener {
            if !l.muted.swap(true, Ordering::SeqCst) {
                l.reset.store(true, Ordering::SeqCst);
            }
        }
        self.partial.clear();
    }

    fn pump(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Ev::Status(s) => self.status = s,
                Ev::Step(s) => {
                    // raw steps ("click #3") stay out of the activity list; notes stay in
                    if s.starts_with("Noted") || s.starts_with("Stopped") || s.starts_with("Paused") {
                        self.lines.push(Line::Step(s.clone()));
                    } else {
                        self.now_doing = s;
                    }
                }
                Ev::Progress(p) => {
                    self.now_doing = format!("{p}…");
                    self.lines.push(Line::Step(p.clone()));
                    // say it out loud if nothing else is being said
                    let first = !self.first_step_said;
                    self.first_step_said = true;
                    if self.s.speak_replies && (self.s.speak_progress || first) && !self.tts.speaking.load(Ordering::Relaxed) && self.last_progress_said.elapsed() > Duration::from_millis(900) && self.sh.pending_ok.lock().unwrap().is_none() {
                        self.say_out(&p.clone());
                        self.spoke_this_task = true;
                        self.last_progress_said = Instant::now();
                    }
                    self.last_progress = p;
                }
                Ev::Say(t) => {
                    self.lines.push(Line::Glide(t.clone()));
                    {
                        let mut rep = self.sh.reply.lock().unwrap();
                        if self.reply_started_this_task {
                            rep.append_inline(&t);
                        } else if rep.rev == self.reply_rev_at_task_start {
                            rep.title.clear();
                            rep.set_text(t.clone());
                            self.reply_started_this_task = true;
                        }
                    }
                    // While it works, talk once and then stay quiet: every spoken
                    // line closes the mic, and the user must be able to cut in.
                    if self.sh.busy.load(Ordering::SeqCst) && self.spoke_this_task {
                        if self.s.follow_up_secs > 0 {
                            self.follow_up_until = Some(Instant::now() + Duration::from_secs(self.s.follow_up_secs));
                        }
                    } else {
                        self.speak(&t);
                    }
                }
                Ev::Ask(q) => {
                    self.lines.push(Line::Glide(q.clone()));
                    self.status = "Waiting for you".into();
                    {
                        let mut rep = self.sh.reply.lock().unwrap();
                        rep.title = "Question".into();
                        rep.set_text(q.clone());
                        self.reply_started_this_task = true;
                    }
                    self.speak(&q);
                }
                Ev::AudioToggle(on) => {
                    self.s.speak_replies = on;
                    if let Some(lv) = &self.live {
                        lv.audio_out.store(on, Ordering::Relaxed);
                    }
                    if !on {
                        self.tts.stop();
                    }
                    let _ = self.s.save();
                    self.notice = Some((if on { "Audio replies on".into() } else { "Audio replies muted".into() }, Instant::now()));
                }
                Ev::LiveToggle(on) => {
                    self.set_live(on);
                }
                Ev::Done(m) if m == agent::IGNORED => {
                    // speech that wasn't for Glide: forget it quietly
                    self.status = "Ready".into();
                    if let Some(i) = self.lines.iter().rposition(|l| matches!(l, Line::You(_))) {
                        let _ = self.lines.remove(i);
                    }
                    self.now_doing.clear();
                    self.next_in_queue();
                }
                Ev::Done(m) => {
                    self.status = "Ready".into();
                    // a filler like "On it." is no way to finish a task
                    let low = m.trim().trim_end_matches(['.', '!']).to_lowercase();
                    let m = if ["on it", "okay", "ok", "sure", "working on it", "got it", "alright"].contains(&low.as_str()) { "Done".to_string() } else { m };
                    let from = self.lines.iter().rposition(|l| matches!(l, Line::You(_))).unwrap_or(0);
                    let already = self.lines[from..].iter().any(|l| matches!(l, Line::Glide(x) if x.eq_ignore_ascii_case(&m)));
                    if m == "Done" {
                        self.lines.push(Line::Glide("Done.".into()));
                    } else if !already && m != "Stopped" {
                        self.lines.push(Line::Glide(m.clone()));
                    } else if m == "Stopped" {
                        self.lines.push(Line::Step("Stopped".into()));
                    }
                    // Keep substantive replies visible in the persistent Reply Card
                    // without overwriting when the task already updated/styled/hid the card itself.
                    if !self.reply_started_this_task && is_card_worthy_done(&m) {
                        let mut rep = self.sh.reply.lock().unwrap();
                        if rep.rev == self.reply_rev_at_task_start {
                            rep.title.clear();
                            rep.set_text(m.clone());
                        }
                    }
                    self.done_at = Some((Instant::now(), if m == "Done" { "Done".to_string() } else { m.clone() }));
                    let same = self.said_recent.iter().any(|(w, t)| w.elapsed() < Duration::from_secs(15) && t.trim_end_matches('.').eq_ignore_ascii_case(m.trim_end_matches('.')));
                    if m != "Stopped" && !same {
                        let m2 = if m == "Done" { "Done.".to_string() } else { m };
                        self.speak(&m2);
                    }
                    self.now_doing.clear();
                    self.next_in_queue();
                }
                Ev::Error(e) => {
                    self.status = "Ready".into();
                    self.lines.push(Line::Err(e.clone()));
                    {
                        let mut rep = self.sh.reply.lock().unwrap();
                        rep.title = "Error".into();
                        rep.set_text(e.clone());
                    }
                    self.notice = Some((format!("Couldn't finish: {}", crate::plan::clip(&e, 80)), Instant::now()));
                    self.speak(&format!("Sorry, {}", crate::plan::clip(&e, 90)));
                    self.now_doing.clear();
                    self.next_in_queue();
                }
            }
        }
        if self.lines.len() > 300 {
            self.lines.drain(0..100);
        }
        while let Ok(b) = self.bg_rx.try_recv() {
            match b {
                Bg::Models(p, r) => match r {
                    Ok(v) => {
                        self.notice = Some((format!("{} models found", v.len()), Instant::now()));
                        self.models_cache.insert(p, v);
                    }
                    Err(e) => self.notice = Some((format!("Couldn't list models: {e}"), Instant::now())),
                },
                Bg::Hotkey => {
                    if self.input_open {
                        self.input_open = false;
                    } else {
                        self.open_input();
                    }
                }
                Bg::VoiceReady(r) => {
                    self.dl_running = false;
                    match r {
                        Ok(()) => {
                            self.tts = Tts::from_settings(&self.s);
                            self.s.voice_enabled = true;
                            self.set_mic(true);
                            if self.mic_on {
                                self.speak("Ready. What should I do?");
                            }
                        }
                        Err(e) => self.notice = Some((format!("Download failed: {e}"), Instant::now())),
                    }
                }
            }
        }
        while let Ok(pev) = self.proactive_rx.try_recv() {
            match pev {
                ProactiveEv::Alert(msg) => {
                    earcon::play(Earcon::Alert, self.s.earcons);
                    self.notice = Some((msg.clone(), Instant::now()));
                    self.lines.push(Line::Glide(msg.clone()));
                    {
                        let mut rep = self.sh.reply.lock().unwrap();
                        rep.title = "Alert".into();
                        rep.set_text(msg.clone());
                    }
                    self.speak(&msg);
                }
                ProactiveEv::Suggest(sug) => {
                    if !self.sh.busy.load(Ordering::Relaxed) {
                        self.proactive_sug = Some((sug, Instant::now()));
                    }
                }
            }
        }
        // Drain Gemini Live multimodal events
        let mut live_evs = vec![];
        if let Some(lv) = &self.live {
            while let Ok(e) = lv.rx.try_recv() {
                live_evs.push(e);
            }
        }
        for lev in live_evs {
            match lev {
                crate::live::LiveEv::Connecting => self.live_status = "Live · Connecting…".into(),
                crate::live::LiveEv::Connected { resumed } => {
                    crate::log::info(&format!("live connected ({}, resumed {resumed})", self.s.live_model));
                    self.live_status = "Live".into();
                    earcon::play(Earcon::Wake, self.s.earcons);
                    self.notice = Some((
                        if resumed {
                            "Gemini Live resumed seamlessly".into()
                        } else {
                            format!("Gemini Live connected ({})", self.s.live_model)
                        },
                        Instant::now(),
                    ));
                }
                crate::live::LiveEv::Reconnecting(m) => {
                    self.live_status = "Live · Resuming…".into();
                    self.notice = Some((m, Instant::now()));
                }
                crate::live::LiveEv::Heard(t) => {
                    // Live sends the transcript in pieces: join them for this turn
                    self.partial.push_str(&t);
                    if self.partial.len() > 400 {
                        let cut = self.partial.len() - 300;
                        let cut = (cut..self.partial.len()).find(|i| self.partial.is_char_boundary(*i)).unwrap_or(0);
                        self.partial.drain(..cut);
                    }
                    if self.sh.pending_ok.lock().unwrap().is_none() {
                        agent::early_open(&self.sh, &self.partial);
                    }
                }
                crate::live::LiveEv::AssistantDelta(delta) => {
                    // Live's own chatter never goes on screen (it covered the app and
                    // showed things like "<no speech>"); it is kept for the log only.
                    // The card shows only when asked for (update_output).
                    let d = delta.replace("<no speech>", "");
                    if !d.trim().is_empty() {
                        self.live_said.push_str(&d);
                    }
                    self.live_reply_open = true;
                }
                crate::live::LiveEv::TurnComplete => {
                    if !self.partial.trim().is_empty() {
                        crate::log::info(&format!("live heard: {}", crate::plan::clip(self.partial.trim(), 200)));
                    }
                    if !self.live_said.trim().is_empty() {
                        crate::log::info(&format!("live said: {}", crate::plan::clip(self.live_said.trim(), 200)));
                        self.live_said.clear();
                    }
                    self.live_reply_open = false;
                    self.partial.clear();
                }
                crate::live::LiveEv::Tool(name) => {
                    self.live_status = format!("Live · {name}");
                }
                crate::live::LiveEv::Error(e) => {
                    crate::log::warn(&format!("live: {}", crate::keys::redact(&e)));
                    self.notice = Some((crate::plan::clip(&e, 70), Instant::now()));
                    let mut rep = self.sh.reply.lock().unwrap();
                    rep.title = "Gemini Live".into();
                    rep.set_text(e);
                }
                crate::live::LiveEv::Disconnected => {
                    crate::log::info("live disconnected");
                    self.live = None;
                    self.live_status.clear();
                    self.live_reply_open = false;
                    self.live_fallback();
                }
            }
        }
        // voice. Glide's own voice must never reach the recognizer: the mic is
        // deaf while it talks and for a moment after, and anything that still
        // sounds like what it just said is dropped.
        let speaking = self.tts.speaking.load(Ordering::Relaxed);
        if speaking {
            self.last_tts_end = Instant::now();
        }
        let deaf = speaking || self.last_tts_end.elapsed() < Duration::from_millis(ECHO_TAIL_MS);
        let mut finals = vec![];
        if let Some(l) = &self.listener {
            l.ptt_active.store(PTT_HELD.load(Ordering::Relaxed), Ordering::Relaxed);
            let want_muted = !self.mic_on || deaf;
            if l.muted.swap(want_muted, Ordering::SeqCst) != want_muted {
                // muting or un-muting: forget any half-heard words
                l.reset.store(true, Ordering::SeqCst);
            }
            while let Ok(h) = l.rx.try_recv() {
                if deaf {
                    continue;
                }
                match h {
                    stt::Heard::Partial(p) => {
                        if self.sh.pending_ok.lock().unwrap().is_none() {
                            agent::early_open(&self.sh, &p);
                        }
                        // one or two words is usually noise: show the words only once it's a sentence
                        self.partial = if p.split_whitespace().count() >= 3 { p } else { String::new() };
                    }
                    stt::Heard::Final(f, conf) => {
                        self.partial.clear();
                        finals.push((f, conf));
                    }
                    stt::Heard::Error(e) => crate::log::warn(&e),
                }
            }
        }
        if deaf {
            self.partial.clear();
            self.ctx.request_repaint_after(Duration::from_millis(120));
        }
        let hot_follow_up = self.follow_up_until.map(|t| Instant::now() < t).unwrap_or(false);
        for (f, conf) in finals {
            let said: Vec<&str> = self.said_recent.iter().filter(|(w, _)| w.elapsed() < Duration::from_secs(30)).map(|(_, t)| t.as_str()).collect();
            if said.iter().any(|t| echo(&f, t)) {
                crate::log::info(&format!("dropped (own voice): {f}"));
                continue;
            }
            let pending = self.sh.pending_ok.lock().unwrap().is_some();
            let busy = self.sh.busy.load(Ordering::SeqCst);
            match heard_with_mode(&f, conf, pending, busy, self.s.voice_mode, hot_follow_up) {
                Some(text) => {
                    earcon::play(Earcon::Wake, self.s.earcons);
                    self.voice_next = self.s.voice_mode == VoiceMode::AlwaysOn && !hot_follow_up;
                    self.submit(text);
                    self.voice_next = false;
                }
                None => {
                    crate::log::info(&format!("dropped (not a request, conf {conf:.2}): {f}"));
                    // noise is logged, never shown
                }
            }
        }
    }

    /// Open the text box (cloud clicked or hotkey) and take the keyboard.
    fn open_input(&mut self) {
        self.input_open = true;
        self.focus_input = true;
        if self.view != View::Settings {
            self.view = View::Pill;
        }
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        if self.s.voice_enabled && !self.mic_on && stt::ready_for(&self.s).is_ok() {
            self.set_mic(true);
        }
    }

    /// Which shape to show now. Just the cloud unless there is something to
    /// show, and back to the cloud on its own once there isn't.
    fn form(&self) -> Form {
        match self.view {
            View::Settings => return Form::Settings,
            View::Chat => return Form::Details,
            View::Pill => {}
        }
        if self.input_open {
            return Form::Input;
        }
        if self.sh.busy.load(Ordering::SeqCst) || self.sh.pending_ok.lock().unwrap().is_some() {
            return Form::Hud;
        }
        if self.chip().is_some() {
            Form::Chip
        } else {
            Form::Cloud
        }
    }

    /// A card under the task bar or island: safety review, lock/password pause, or persistent reply card.
    fn card(&self) -> Option<Card> {
        if let Some(q) = self.sh.pending_ok.lock().unwrap().clone() {
            return Some(Card::Approve(q));
        }
        if self.sh.busy.load(Ordering::SeqCst) && self.status.starts_with("Waiting for") {
            return Some(Card::Waiting(self.status.clone()));
        }
        let rep = self.sh.reply.lock().unwrap().clone();
        if rep.visible && !rep.text.trim().is_empty() {
            return Some(Card::Reply(rep));
        }
        None
    }

    /// The small label under the cloud when idle: (kind, text). Kinds: 0 dot
    /// green, 1 check, 2 voice, 3 note, 4 failed, 5 download, 6 partial words,
    /// 7 clickable proactive suggestion, 8 live timer countdown.
    fn chip(&self) -> Option<(u8, String)> {
        if self.dl_running {
            let p = self.dl.lock().unwrap().clone();
            let frac = if p.total > 0 { p.got as f32 / p.total as f32 } else { 0.0 };
            return Some((5, format!("Getting the speech model  {:.0}%", frac * 100.0)));
        }
        if !self.partial.is_empty() {
            return Some((6, crate::plan::clip(&self.partial, 60)));
        }
        if let Some((sug, at)) = &self.proactive_sug {
            if at.elapsed() < Duration::from_secs(8) {
                return Some((7, format!("Click to {}", sug.label)));
            }
        }
        if let Some((t, m)) = &self.done_at {
            if t.elapsed() < Duration::from_millis(2200) {
                let rep = self.sh.reply.lock().unwrap();
                let dup = rep.visible && rep.text.trim().eq_ignore_ascii_case(m.trim());
                drop(rep);
                if !dup {
                    return Some((1, crate::plan::clip(m, 50)));
                }
            }
        }
        if let Some((n, t)) = &self.notice {
            if t.elapsed() < Duration::from_secs(5) {
                let bad = n.contains("failed") || n.starts_with("Couldn't");
                return Some((if bad { 4 } else { 3 }, crate::plan::clip(n, 70)));
            }
        }
        if self.tts.speaking.load(Ordering::Relaxed) {
            return Some((2, "Speaking".into()));
        }
        if let Some((secs, label)) = crate::proactive::next_timer() {
            let m = secs / 60;
            let s = secs % 60;
            return Some((8, format!("{m:02}:{s:02} · {}", crate::plan::clip(&label, 24))));
        }
        if let Some(q) = self.queue.front() {
            return Some((3, format!("Next: {}", crate::plan::clip(q, 50))));
        }
        if let Some(lv) = &self.live {
            let secs = lv.started_at.elapsed().as_secs();
            let m = secs / 60;
            let s = secs % 60;
            let lbl = if lv.connected.load(Ordering::Relaxed) {
                let tag = if lv.screen_share.load(Ordering::Relaxed) { "Live + Screen" } else { "Live Voice" };
                format!("{tag} · {m:02}:{s:02}")
            } else if !self.live_status.is_empty() {
                self.live_status.clone()
            } else {
                "Live · Connecting…".into()
            };
            return Some((9, lbl));
        }
        if self.mic_on {
            if self.s.voice_mode == VoiceMode::PushToTalk {
                let held = PTT_HELD.load(Ordering::Relaxed);
                return Some((0, if held { "Listening (PTT)".into() } else { format!("Hold {}", pretty_key(&self.s.ptt_key)) }));
            }
            if self.s.voice_mode == VoiceMode::WakeWord {
                let hot = self.follow_up_until.map(|t| Instant::now() < t).unwrap_or(false);
                return Some((0, if hot { "Listening (follow-up)".into() } else { "Say \"Hey Glide\"".into() }));
            }
            return Some((0, if self.s.live_enabled { "Local mic · Live offline".into() } else { "Listening".into() }));
        }
        None
    }

    fn chip_width(&self, ctx: &egui::Context) -> f32 {
        let Some((kind, text)) = self.chip() else { return CLOUD.x };
        let font = egui::FontId::proportional(13.0);
        let w = ctx.fonts_mut(|f| f.layout_no_wrap(text, font, pal().text).size().x);
        let extra = if kind == 0 || kind == 6 || kind == 7 || kind == 9 { 26.0 } else { 0.0 };
        (w + 14.0 + 16.0 + extra + 14.0).clamp(96.0, 440.0)
    }

    /// The line in the task bar's small chip: which step, or what it waits for.
    fn step_caption(&self) -> (String, Color32) {
        if self.sh.pending_ok.lock().unwrap().is_some() {
            return ("Paused  ·  waiting for your OK".into(), WARN);
        }
        if self.status.starts_with("Waiting for") {
            let what = if self.status.contains("unlock") { "screen locked" } else { "password prompt" };
            return (format!("Paused  ·  {what}"), WARN);
        }
        if !self.sh.busy.load(Ordering::SeqCst) {
            return if self.mic_on { ("Listening  ·  or type, Enter sends".into(), GREEN) } else { ("Enter sends  ·  Esc closes".into(), pal().muted) };
        }
        let from = self.lines.iter().rposition(|l| matches!(l, Line::You(_))).unwrap_or(0);
        let steps = self.lines[from..].iter().filter(|l| matches!(l, Line::Step(_))).count();
        let doing = if self.now_doing.is_empty() { "Thinking".to_string() } else { self.now_doing.trim_end_matches('…').to_string() };
        let q = if self.queue.is_empty() { String::new() } else { format!("  ·  {} next", self.queue.len()) };
        if steps > 0 {
            (format!("Step {steps}  ·  {doing}{q}"), pal().accent)
        } else {
            (format!("{doing}{q}"), pal().accent)
        }
    }

    /// The label under the cloud.
    fn chip_row(&mut self, ui: &mut egui::Ui, r: egui::Rect) {
        let Some((kind, text)) = self.chip() else { return };
        let p = ui.painter().clone();
        let cy = r.center().y;
        let ix = r.left() + 18.0;
        let t = ui.input(|i| i.time) as f32;
        let lv0 = self.listener.as_ref().map(|l| l.level.load(Ordering::Relaxed) as f32 / 1000.0).unwrap_or(0.0);
        match kind {
            1 => {
                p.circle_filled(egui::pos2(ix, cy), 7.0, GREEN.gamma_multiply(0.18));
                let st = egui::Stroke::new(1.6, GREEN);
                p.line_segment([egui::pos2(ix - 3.0, cy + 0.2), egui::pos2(ix - 0.8, cy + 2.5)], st);
                p.line_segment([egui::pos2(ix - 0.8, cy + 2.5), egui::pos2(ix + 3.2, cy - 2.4)], st);
            }
            2 => paint_wave(&p, egui::Rect::from_center_size(egui::pos2(ix, cy), egui::vec2(14.0, 12.0)), &self.levels, ui.input(|i| i.time) as f32, 2),
            4 => {
                p.circle_filled(egui::pos2(ix, cy), 3.5, RED);
            }
            5 => {
                let t = ui.input(|i| i.time) as f32;
                let pts: Vec<egui::Pos2> = (0..=10).map(|k| egui::pos2(ix, cy) + egui::vec2((t * 6.0 + k as f32 * 0.25).cos(), (t * 6.0 + k as f32 * 0.25).sin()) * 5.0).collect();
                p.add(egui::Shape::line(pts, egui::Stroke::new(1.6, pal().accent)));
            }
            3 | 7 => {
                p.circle_filled(egui::pos2(ix, cy), 4.0, pal().teal);
            }
            8 => {
                p.circle_stroke(egui::pos2(ix, cy), 5.5, egui::Stroke::new(1.4, pal().accent));
                p.line_segment([egui::pos2(ix, cy), egui::pos2(ix, cy - 3.0)], egui::Stroke::new(1.3, pal().accent));
                p.line_segment([egui::pos2(ix, cy), egui::pos2(ix + 2.5, cy)], egui::Stroke::new(1.3, pal().accent));
            }
            9 => {
                let lv_live = self.live.as_ref().map(|l| l.level.load(Ordering::Relaxed) as f32 / 1000.0).unwrap_or(0.0);
                let sp_live = self.live.as_ref().map(|l| l.speaking.load(Ordering::Relaxed)).unwrap_or(false);
                paint_core(&p, egui::pos2(ix, cy), 6.0, t, lv_live, true, sp_live, false, false);
            }
            _ => paint_core(&p, egui::pos2(ix, cy), 6.0, t, lv0, self.mic_on, false, false, false),
        }
        let col = match kind {
            4 => RED,
            6 | 7 => pal().teal,
            _ => ISL_TEXT,
        };
        let font = egui::FontId::proportional(13.0);
        let g = p.layout_no_wrap(text, font, col);
        let tx = ix + 12.0;
        p.galley(egui::pos2(tx, cy - g.size().y / 2.0), g, col);
        if kind == 7 {
            let act_r = egui::Rect::from_min_max(r.min, egui::pos2(r.right() - 28.0, r.bottom()));
            if ui.interact(act_r, egui::Id::new("chip-proactive"), egui::Sense::click()).on_hover_text("Run this quick action").clicked() {
                if let Some((sug, _)) = self.proactive_sug.take() {
                    self.submit(sug.prompt);
                }
            }
            let br = egui::Rect::from_center_size(egui::pos2(r.right() - 15.0, cy), egui::vec2(20.0, 20.0));
            let resp = ui.interact(br, egui::Id::new("chip-dismiss"), egui::Sense::click());
            p.circle_filled(br.center(), 9.0, if resp.hovered() { Color32::from_white_alpha(40) } else { Color32::from_white_alpha(18) });
            p.line_segment([br.center() + egui::vec2(-3.0, -3.0), br.center() + egui::vec2(3.0, 3.0)], egui::Stroke::new(1.4, ISL_TEXT));
            p.line_segment([br.center() + egui::vec2(-3.0, 3.0), br.center() + egui::vec2(3.0, -3.0)], egui::Stroke::new(1.4, ISL_TEXT));
            if resp.on_hover_text("Dismiss").clicked() {
                self.proactive_sug = None;
            }
        }
        // a small square that turns the mic (or Gemini Live) off
        if kind == 0 || kind == 6 || kind == 9 {
            let br = egui::Rect::from_center_size(egui::pos2(r.right() - 17.0, cy), egui::vec2(22.0, 22.0));
            let resp = ui.interact(br, egui::Id::new("chip-mute"), egui::Sense::click());
            p.circle_filled(br.center(), 10.0, if resp.hovered() { Color32::from_white_alpha(40) } else { Color32::from_white_alpha(18) });
            p.rect_filled(egui::Rect::from_center_size(br.center(), egui::vec2(7.0, 7.0)), 1.5, if kind == 9 { RED } else { ISL_TEXT });
            if resp.on_hover_text(if kind == 9 { "Stop Gemini Live" } else { "Stop listening" }).clicked() {
                if kind == 9 {
                    self.set_live(false);
                } else {
                    self.set_mic(false);
                }
            }
        }
    }

    /// Width of the working island: quantized to 60 px steps so it stays rock-steady
    /// while steps update rapidly (never jitters or blanks out).
    fn work_width(&self, ctx: &egui::Context) -> f32 {
        let (cap, _) = self.step_caption();
        let w = ctx.fonts_mut(|f| f.layout_no_wrap(crate::plan::clip(&cap, 64), egui::FontId::proportional(13.0), ISL_TEXT).size().x);
        let raw = (w + 44.0 + 64.0 + 44.0).clamp(320.0, 560.0);
        ((raw / 60.0).ceil() * 60.0).clamp(320.0, 560.0)
    }

    /// The resting island: the core, and the mic level or the hotkey.
    fn idle_row(&mut self, ui: &mut egui::Ui, r: egui::Rect) {
        let p = ui.painter().clone();
        let t = ui.input(|i| i.time) as f32;
        let cy = r.center().y;
        let lv = self.listener.as_ref().map(|l| l.level.load(Ordering::Relaxed) as f32 / 1000.0).unwrap_or(0.0);
        let speaking = self.tts.speaking.load(Ordering::Relaxed);
        let off = !self.mic_on && self.mic_error.is_some() && !self.dl_running;
        paint_core(&p, egui::pos2(r.left() + 17.0, cy), 6.0, t, lv, self.mic_on, speaking, false, off);
        let rest = egui::Rect::from_min_max(egui::pos2(r.left() + 32.0, cy - 8.0), egui::pos2(r.right() - 12.0, cy + 8.0));
        if self.mic_on || speaking {
            paint_wave(&p, rest, &self.levels, t, if speaking { 2 } else { 1 });
        } else {
            p.text(rest.center(), egui::Align2::CENTER_CENTER, pretty_key(&self.s.hotkey), egui::FontId::proportional(11.5), ISL_MUTED);
        }
    }

    /// The working island: spinning core | step | seconds | stop.
    fn work_row(&mut self, ui: &mut egui::Ui, r: egui::Rect) {
        let p = ui.painter().clone();
        let t = ui.input(|i| i.time) as f32;
        let cy = r.center().y;
        let bg = ui.interact(r, egui::Id::new("isl-bg"), egui::Sense::click_and_drag());
        if bg.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if bg.on_hover_text("Click for the steps, Esc twice to stop").clicked() {
            self.view = View::Chat;
        }
        let lv = self.listener.as_ref().map(|l| l.level.load(Ordering::Relaxed) as f32 / 1000.0).unwrap_or(0.0);
        let waiting = self.sh.pending_ok.lock().unwrap().is_some();
        paint_core(&p, egui::pos2(r.left() + 20.0, cy), 6.5, t, lv, self.mic_on, self.tts.speaking.load(Ordering::Relaxed), !waiting, false);
        let (cap, col) = self.step_caption();
        let col = if col == WARN { WARN } else { ISL_TEXT };
        let g = p.layout_no_wrap(crate::plan::clip(&cap, 64), egui::FontId::proportional(13.0), col);
        p.galley(egui::pos2(r.left() + 38.0, cy - g.size().y / 2.0), g, col);
        let secs = self.task_started.map(|s| s.elapsed().as_secs_f32()).unwrap_or(0.0);
        p.text(egui::pos2(r.right() - 40.0, cy), egui::Align2::RIGHT_CENTER, format!("{secs:.1}s"), egui::FontId::monospace(11.5), ISL_MUTED);
        let sr = egui::Rect::from_center_size(egui::pos2(r.right() - 20.0, cy), egui::vec2(24.0, 24.0));
        let resp = ui.interact(sr, egui::Id::new("isl-stop"), egui::Sense::click());
        p.circle_filled(sr.center(), 11.0, if resp.hovered() { RED } else { RED.gamma_multiply(0.75) });
        p.rect_filled(egui::Rect::from_center_size(sr.center(), egui::vec2(7.5, 7.5)), 1.5, Color32::WHITE);
        if resp.on_hover_text("Stop (Esc twice)").clicked() {
            self.stop();
        }
        // the spinner needs ~30 fps, not every frame the GPU can make: an
        // always-on-top see-through window redrawn flat out stalls the desktop
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }

    /// Click the resting island to ask, drag to move, right-click for more.
    fn island_menu(&mut self, ui: &mut egui::Ui, r: egui::Rect) {
        let resp = ui.interact(r, egui::Id::new("cloud"), egui::Sense::click_and_drag());
        if resp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if resp.clicked() {
            self.open_input();
        }
        let tip = if self.mic_on { "Listening. Click to type, drag to move, right-click for more" } else { "Click to ask Glide, drag to move, right-click for more" };
        resp.on_hover_text(tip).context_menu(|ui| {
            self.menu_seen = ui.ctx().cumulative_pass_nr();
            ui.set_min_width(200.0);
            if ui.button("Ask Glide…").clicked() {
                self.open_input();
                ui.close();
            }
            if ui.button(if self.live.is_some() { "Stop Gemini Live" } else { "Start Gemini Live (trial)" }).clicked() {
                let on = self.live.is_none();
                self.set_live(on);
                ui.close();
            }
            if ui.button("Activity").clicked() {
                self.view = View::Chat;
                ui.close();
            }
            if ui.button(if self.mic_on { "Mute the microphone" } else { "Turn the microphone on" }).clicked() {
                self.orb_clicked();
                ui.close();
            }
            if ui.button(if self.s.speak_replies { "Mute audio replies" } else { "Turn audio replies on" }).clicked() {
                self.s.speak_replies = !self.s.speak_replies;
                if let Some(lv) = &self.live {
                    lv.audio_out.store(self.s.speak_replies, Ordering::Relaxed);
                }
                if !self.s.speak_replies {
                    self.tts.stop();
                }
                let _ = self.s.save();
                ui.close();
            }
            let (rep_vis, rep_has) = {
                let r = self.sh.reply.lock().unwrap();
                (r.visible, !r.text.trim().is_empty())
            };
            if rep_has && ui.button(if rep_vis { "Hide reply card" } else { "Show last reply" }).clicked() {
                let mut r = self.sh.reply.lock().unwrap();
                r.visible = !r.visible;
                if !r.visible {
                    r.pinned = false;
                }
                ui.close();
            }
            if ui.button("Settings").clicked() {
                self.view = View::Settings;
                ui.close();
            }
            if ui.button("Quit Glide").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    }

    /// The task bar: time ring | voice bars | task and step | Voice/Type | Stop.
    fn hud_row(&mut self, ui: &mut egui::Ui, r: egui::Rect, form: Form) {
        let busy = self.sh.busy.load(Ordering::SeqCst);
        let t = ui.input(|i| i.time) as f32;
        let p = ui.painter().clone();
        let cy = r.center().y;
        let bg = ui.interact(r, egui::Id::new("hud-bg"), egui::Sense::click_and_drag());
        if bg.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if bg.clicked() && form == Form::Hud {
            self.view = View::Chat;
        }
        // ---- left: elapsed ring while working, the cloud while typing
        let lc = egui::pos2(r.left() + 40.0, cy);
        if busy {
            let secs = self.task_started.map(|s| s.elapsed().as_secs_f32()).unwrap_or(0.0);
            paint_ring(&p, lc, 23.0, secs);
        } else {
            let lv = self.listener.as_ref().map(|l| l.level.load(Ordering::Relaxed) as f32 / 1000.0).unwrap_or(0.0);
            paint_cloud(&p, lc, 0.82, 1.0, t, lv, self.mic_on, self.tts.speaking.load(Ordering::Relaxed), !self.mic_on && self.mic_error.is_some());
        }
        let ring = ui.interact(egui::Rect::from_center_size(lc, egui::vec2(50.0, 50.0)), egui::Id::new("hud-ring"), egui::Sense::click());
        if ring.on_hover_text(if self.mic_on { "Listening. Click to mute" } else { "Click to talk" }).clicked() {
            self.orb_clicked();
        }
        // ---- voice bars
        let speaking = self.tts.speaking.load(Ordering::Relaxed);
        let mode = if speaking { 2 } else if self.mic_on { 1 } else { 0 };
        paint_wave(&p, egui::Rect::from_min_max(egui::pos2(r.left() + 74.0, cy - 15.0), egui::pos2(r.left() + 128.0, cy + 15.0)), &self.levels, t, mode);

        // ---- right: Stop (or close), Voice/Type, small icons
        let icons_x = r.right() - 22.0;
        let up = egui::Rect::from_center_size(egui::pos2(icons_x, cy - 13.0), egui::vec2(24.0, 24.0));
        let mn = egui::Rect::from_center_size(egui::pos2(icons_x, cy + 13.0), egui::vec2(24.0, 24.0));
        let ur = ui.interact(up, egui::Id::new("hud-up"), egui::Sense::click());
        paint_icon_button(ui, up, &ur, if form == Form::Details { Icon::Down } else { Icon::Up }, false);
        if ur.on_hover_text(if form == Form::Details { "Hide the steps" } else { "Show the steps" }).clicked() {
            self.input_open = false;
            self.view = if form == Form::Details { View::Pill } else { View::Chat };
        }
        let mr = ui.interact(mn, egui::Id::new("hud-menu"), egui::Sense::click());
        paint_icon_button(ui, mn, &mr, Icon::Menu, false);
        if mr.on_hover_text("Settings").clicked() {
            self.input_open = false;
            self.view = View::Settings;
        }
        let stop_r = egui::Rect::from_min_size(egui::pos2(icons_x - 22.0 - 66.0, cy - 21.0), egui::vec2(66.0, 28.0));
        if busy {
            let resp = ui.interact(stop_r, egui::Id::new("hud-stop"), egui::Sense::click());
            p.rect_filled(stop_r, 14.0, if resp.hovered() { RED.gamma_multiply(0.9) } else { RED });
            p.text(stop_r.center(), egui::Align2::CENTER_CENTER, "Stop", egui::FontId::proportional(13.5), Color32::WHITE);
            p.text(egui::pos2(stop_r.center().x, stop_r.bottom() + 11.0), egui::Align2::CENTER_CENTER, "Esc ×2", egui::FontId::proportional(10.5), pal().muted);
            if resp.on_hover_text("Stop (or press Esc twice)").clicked() {
                self.stop();
            }
        } else {
            let cr = egui::Rect::from_center_size(egui::pos2(stop_r.right() - 16.0, cy), egui::vec2(30.0, 30.0));
            let resp = ui.interact(cr, egui::Id::new("hud-close"), egui::Sense::click());
            paint_icon_button(ui, cr, &resp, Icon::Close, false);
            if resp.on_hover_text("Close (Esc)").clicked() {
                self.input_open = false;
                self.input.clear();
                self.view = View::Pill;
            }
        }
        // segmented Voice | Type
        let seg = egui::Rect::from_min_size(egui::pos2(stop_r.left() - 12.0 - 128.0, cy - 15.0), egui::vec2(128.0, 30.0));
        p.rect_filled(seg, 15.0, pal().tint(18));
        p.rect_stroke(seg, 15.0, egui::Stroke::new(1.0, pal().tint(30)), egui::StrokeKind::Inside);
        let halves = [egui::Rect::from_min_max(seg.min, egui::pos2(seg.center().x, seg.bottom())), egui::Rect::from_min_max(egui::pos2(seg.center().x, seg.top()), seg.max)];
        for (i, h) in halves.iter().enumerate() {
            let on = if i == 0 { self.mic_on } else { form == Form::Input };
            let resp = ui.interact(*h, egui::Id::new(("seg", i)), egui::Sense::click());
            if on {
                p.rect_filled(h.shrink(2.5), 13.0, pal().surface);
                p.rect_stroke(h.shrink(2.5), 13.0, egui::Stroke::new(1.0, pal().border), egui::StrokeKind::Inside);
            }
            let col = if on { pal().accent } else { pal().muted };
            let ic = egui::pos2(h.left() + 17.0, h.center().y);
            if i == 0 {
                p.rect_filled(egui::Rect::from_center_size(ic + egui::vec2(0.0, -2.0), egui::vec2(5.0, 8.5)), 2.5, col);
                let arc: Vec<egui::Pos2> = (0..=8).map(|k| {
                    let a = std::f32::consts::PI * k as f32 / 8.0;
                    ic + egui::vec2(-a.cos() * 4.8, a.sin() * 4.8)
                }).collect();
                p.add(egui::Shape::line(arc, egui::Stroke::new(1.3, col)));
            } else {
                let kb = egui::Rect::from_center_size(ic, egui::vec2(11.0, 8.0));
                p.rect_stroke(kb, 2.0, egui::Stroke::new(1.3, col), egui::StrokeKind::Inside);
                p.line_segment([kb.left_bottom() + egui::vec2(3.0, -2.5), kb.right_bottom() + egui::vec2(-3.0, -2.5)], egui::Stroke::new(1.2, col));
            }
            p.text(egui::pos2(h.left() + 28.0, h.center().y), egui::Align2::LEFT_CENTER, if i == 0 { "Voice" } else { "Type" }, egui::FontId::proportional(12.5), if on { pal().text } else { pal().muted });
            if resp.clicked() {
                if i == 0 {
                    self.orb_clicked();
                } else if form == Form::Input {
                    self.input_open = false;
                } else {
                    self.open_input();
                }
            }
        }

        // ---- middle: the task, and a chip with the step
        let mid = egui::Rect::from_min_max(egui::pos2(r.left() + 142.0, r.top() + 10.0), egui::pos2(seg.left() - 12.0, r.bottom() - 10.0));
        let w = mid.width();
        let (cap, cap_c) = self.step_caption();
        let sugs: Vec<String> = if form == Form::Input { self.suggestions().into_iter().map(|x| x.1).collect() } else { vec![] };
        ui.scope_builder(egui::UiBuilder::new().max_rect(mid).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 5.0;
            if form == Form::Input {
                let hint = if self.mic_on { "Say it, or type what Glide should do" } else { "What should Glide do?" };
                let r = ui.add(egui::TextEdit::singleline(&mut self.input).frame(egui::Frame::NONE).desired_width(w - 2.0).margin(egui::Margin::ZERO).hint_text(RichText::new(hint).size(15.0).color(pal().muted)).font(egui::FontId::proportional(15.0)).text_color(pal().text));
                paste_menu(&r, &mut self.input);
                if self.focus_input {
                    r.request_focus();
                    self.focus_input = false;
                }
                if r.changed() {
                    self.sug_sel = None;
                }
                let n = sugs.len();
                if n > 0 && ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    self.sug_sel = Some(self.sug_sel.map(|s| (s + 1) % n).unwrap_or(0));
                }
                if n > 0 && ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    self.sug_sel = Some(self.sug_sel.map(|s| if s == 0 { n - 1 } else { s - 1 }).unwrap_or(n - 1));
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.input_open = false;
                    self.sug_sel = None;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let picked = self.sug_sel.take().and_then(|i| sugs.get(i).cloned());
                    let typed = std::mem::take(&mut self.input);
                    let t = picked.unwrap_or(typed);
                    self.input_open = false;
                    if !t.trim().is_empty() {
                        self.submit(t);
                    }
                }
            } else {
                let task = self.lines.iter().rev().find_map(|l| if let Line::You(t) = l { Some(t.clone()) } else { None }).unwrap_or_else(|| "Working".into());
                ui.add(egui::Label::new(RichText::new(capitalize(&task)).size(14.5).strong().color(pal().text)).truncate().selectable(false));
            }
            // step chip
            let font = egui::FontId::proportional(11.5);
            let g = ui.painter().layout_no_wrap(cap.clone(), font.clone(), pal().text);
            let cw = (g.size().x + 28.0).min(w);
            let (cr, _) = ui.allocate_exact_size(egui::vec2(cw, 20.0), egui::Sense::hover());
            let pp = ui.painter();
            pp.rect_filled(cr, 10.0, cap_c.gamma_multiply(0.10));
            pp.rect_stroke(cr, 10.0, egui::Stroke::new(1.0, cap_c.gamma_multiply(0.30)), egui::StrokeKind::Inside);
            pp.circle_filled(egui::pos2(cr.left() + 11.0, cr.center().y), 3.0, cap_c);
            let clip = egui::Rect::from_min_max(egui::pos2(cr.left() + 19.0, cr.top()), egui::pos2(cr.right() - 6.0, cr.bottom()));
            pp.with_clip_rect(clip).text(egui::pos2(cr.left() + 19.0, cr.center().y), egui::Align2::LEFT_CENTER, cap, font, pal().text);
        });
    }

    /// Cards under the task bar: the safety review (Approve / Do it myself /
    /// Cancel) or a pause for a lock screen or password.
    fn card_ui(&mut self, ui: &mut egui::Ui, r: egui::Rect, card: &Card) {
        let p = ui.painter().clone();
        match card {
            Card::Approve(q) => {
                let mut parts = q.splitn(2, ", which ");
                let what = parts.next().unwrap_or(q).to_string();
                let effect = parts.next().map(|w| w.to_string()).unwrap_or_else(|| "is hard to undo".into());
                let verb = if effect.contains("sends") {
                    "sending"
                } else if effect.contains("shares") {
                    "posting"
                } else if effect.contains("money") {
                    "paying"
                } else if effect.contains("deletes") {
                    "deleting"
                } else if effect.contains("installed") {
                    "installing"
                } else if effect.contains("commits") {
                    "confirming"
                } else {
                    "going ahead"
                };
                // shield
                let sc = egui::pos2(r.left() + 34.0, r.top() + 34.0);
                let shield = vec![sc + egui::vec2(-11.0, -11.0), sc + egui::vec2(11.0, -11.0), sc + egui::vec2(11.0, 1.0), sc + egui::vec2(0.0, 13.0), sc + egui::vec2(-11.0, 1.0)];
                p.add(egui::Shape::convex_polygon(shield.clone(), WARN.gamma_multiply(0.18), egui::Stroke::new(1.8, WARN)));
                p.rect_filled(egui::Rect::from_center_size(sc + egui::vec2(-3.0, -1.0), egui::vec2(2.6, 9.0)), 1.0, WARN);
                p.rect_filled(egui::Rect::from_center_size(sc + egui::vec2(3.0, -1.0), egui::vec2(2.6, 9.0)), 1.0, WARN);
                let tx = r.left() + 58.0;
                let g = p.layout_no_wrap(format!("Review before {verb}"), egui::FontId::proportional(16.5), pal().text);
                let gw = g.size().x;
                p.galley(egui::pos2(tx, r.top() + 14.0), g, pal().text);
                p.text(egui::pos2(tx + gw + 6.0, r.top() + 24.0), egui::Align2::LEFT_CENTER, "·  Paused", egui::FontId::proportional(14.5), pal().muted);
                let badge = egui::Rect::from_min_size(egui::pos2(tx, r.top() + 38.0), egui::vec2(92.0, 19.0));
                p.rect_filled(badge, 9.5, WARN.gamma_multiply(0.22));
                p.text(badge.center(), egui::Align2::CENTER_CENTER, "Safety check", egui::FontId::proportional(11.0), if pal().dark { WARN } else { Color32::from_rgb(150, 92, 10) });
                // details
                let view = self.sh.ok_view.lock().unwrap().clone().unwrap_or_default();
                let mut rows = vec![("Action", capitalize(&what)), ("Effect", capitalize(&effect))];
                if !view.window.is_empty() {
                    rows.push(("Window", crate::plan::clip(&view.window, 34)));
                }
                let lx = r.left() + 22.0;
                let mut y = r.top() + 76.0;
                let right_col = r.right() - 22.0 - 250.0;
                for (k, v) in rows {
                    p.circle_filled(egui::pos2(lx + 2.0, y + 8.0), 2.2, pal().muted);
                    let kg = p.layout_no_wrap(format!("{k}:"), egui::FontId::proportional(13.0), pal().muted);
                    let kw = kg.size().x;
                    p.galley(egui::pos2(lx + 12.0, y), kg, pal().muted);
                    p.with_clip_rect(egui::Rect::from_min_max(egui::pos2(lx, y - 2.0), egui::pos2(right_col - 12.0, y + 20.0))).text(egui::pos2(lx + 18.0 + kw, y), egui::Align2::LEFT_TOP, v, egui::FontId::proportional(13.5), pal().text);
                    y += 24.0;
                }
                // what would be pressed
                let pr = egui::Rect::from_min_size(egui::pos2(right_col, r.top() + 16.0), egui::vec2(250.0, 124.0));
                p.rect_filled(pr, 12.0, pal().tint(14));
                p.rect_stroke(pr, 12.0, egui::Stroke::new(1.0, pal().border), egui::StrokeKind::Inside);
                p.text(egui::pos2(pr.center().x, pr.top() + 13.0), egui::Align2::CENTER_CENTER, "What I'd press", egui::FontId::proportional(11.5), pal().muted);
                let img_r = egui::Rect::from_min_max(egui::pos2(pr.left() + 8.0, pr.top() + 26.0), egui::pos2(pr.right() - 8.0, pr.bottom() - 8.0));
                if let Some((w, h, px, (tx0, ty0))) = view.shot.as_ref() {
                    let key = (*w as usize) ^ (px.len() << 3) ^ px.iter().step_by(997).map(|b| *b as usize).sum::<usize>();
                    if self.preview.as_ref().map(|(_, k)| *k) != Some(key) {
                        let img = egui::ColorImage::from_rgba_unmultiplied([*w as usize, *h as usize], px);
                        self.preview = Some((ui.ctx().load_texture("ok-preview", img, egui::TextureOptions::LINEAR), key));
                    }
                    if let Some((tex, _)) = &self.preview {
                        let sc = (img_r.width() / *w as f32).min(img_r.height() / *h as f32);
                        let ir = egui::Rect::from_center_size(img_r.center(), egui::vec2(*w as f32 * sc, *h as f32 * sc));
                        p.image(tex.id(), ir, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        let tp = ir.min + egui::vec2(*tx0 as f32 * sc, *ty0 as f32 * sc);
                        let hr = egui::Rect::from_center_size(tp, egui::vec2(72.0 * sc, 32.0 * sc)).intersect(ir);
                        // dashed amber box around the target
                        let pts = [hr.left_top(), hr.right_top(), hr.right_bottom(), hr.left_bottom(), hr.left_top()];
                        for seg in pts.windows(2) {
                            p.extend(egui::Shape::dashed_line(seg, egui::Stroke::new(1.6, WARN), 4.0, 3.0));
                        }
                    }
                } else {
                    p.text(img_r.center(), egui::Align2::CENTER_CENTER, "No picture", egui::FontId::proportional(12.0), pal().muted);
                }
                // buttons
                let by = r.bottom() - 18.0 - 34.0;
                let bw = (r.width() - 44.0 - 20.0) / 3.0;
                let labels = [("Approve  (Enter)", GREEN, Color32::WHITE), ("Do it myself", pal().tint(26), pal().text), ("Cancel  (Esc)", RED, Color32::WHITE)];
                let mut pick = None;
                for (i, (l, fill, fg)) in labels.iter().enumerate() {
                    let br = egui::Rect::from_min_size(egui::pos2(r.left() + 22.0 + i as f32 * (bw + 10.0), by), egui::vec2(bw, 34.0));
                    let resp = ui.interact(br, egui::Id::new(("rev", i)), egui::Sense::click());
                    p.rect_filled(br, 10.0, if resp.hovered() { fill.gamma_multiply(0.88) } else { *fill });
                    p.text(br.center(), egui::Align2::CENTER_CENTER, *l, egui::FontId::proportional(14.0), *fg);
                    if resp.clicked() {
                        pick = Some(i);
                    }
                }
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.input_open {
                    pick = Some(0);
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) && !self.input_open {
                    pick = Some(2);
                }
                match pick {
                    Some(0) => *self.sh.ok_answer.lock().unwrap() = Some(true),
                    Some(1) => {
                        *self.sh.ok_answer.lock().unwrap() = Some(false);
                        self.stop();
                        self.lines.push(Line::Glide("Okay, that part is yours. I stopped here.".into()));
                    }
                    Some(_) => *self.sh.ok_answer.lock().unwrap() = Some(false),
                    None => {}
                }
            }
            Card::Waiting(st) => {
                let lock = st.contains("unlock");
                let c = egui::pos2(r.left() + 36.0, r.center().y);
                p.circle_filled(c, 17.0, WARN.gamma_multiply(0.18));
                p.circle_stroke(c, 17.0, egui::Stroke::new(1.6, WARN));
                p.rect_filled(egui::Rect::from_center_size(c + egui::vec2(-3.5, 0.0), egui::vec2(3.0, 11.0)), 1.0, WARN);
                p.rect_filled(egui::Rect::from_center_size(c + egui::vec2(3.5, 0.0), egui::vec2(3.0, 11.0)), 1.0, WARN);
                let tx = r.left() + 66.0;
                p.text(egui::pos2(tx, r.top() + 30.0), egui::Align2::LEFT_CENTER, if lock { "Paused  ·  Screen locked" } else { "Paused  ·  Password prompt" }, egui::FontId::proportional(15.5), pal().text);
                p.text(egui::pos2(tx, r.top() + 56.0), egui::Align2::LEFT_CENTER, if lock { "Nothing is touched while it's locked. I'll carry on after you unlock." } else { "That part is yours. I'll carry on once it's closed." }, egui::FontId::proportional(13.0), pal().muted);
                let br = egui::Rect::from_min_size(egui::pos2(r.right() - 22.0 - 96.0, r.center().y - 16.0), egui::vec2(96.0, 32.0));
                let resp = ui.interact(br, egui::Id::new("wait-stop"), egui::Sense::click());
                p.rect_filled(br, 10.0, pal().tint(if resp.hovered() { 36 } else { 24 }));
                p.text(br.center(), egui::Align2::CENTER_CENTER, "Stop task", egui::FontId::proportional(13.5), pal().text);
                if resp.clicked() {
                    self.stop();
                }
            }
            Card::Reply(rep) => {
                let rad = 18.0_f32.min(r.height() / 2.0);
                if let Some([br, bg, bb]) = rep.bg {
                    p.rect_filled(r.shrink(1.0), (rad - 1.0).max(0.0), Color32::from_rgba_unmultiplied(br, bg, bb, 84));
                }
                if rep.pinned {
                    p.rect_stroke(r, rad, egui::Stroke::new(1.3, pal().teal.gamma_multiply(0.8)), egui::StrokeKind::Inside);
                } else if rep.title.eq_ignore_ascii_case("error") {
                    p.rect_stroke(r, rad, egui::Stroke::new(1.2, RED.gamma_multiply(0.75)), egui::StrokeKind::Inside);
                }
                let mut smaller = false;
                let mut bigger = false;
                let mut do_copy = false;
                let mut toggle_audio = false;
                let mut toggle_pin = false;
                let mut do_close = false;
                let speak_on = self.s.speak_replies;

                let bar_h = 22.0;
                let body_r = egui::Rect::from_min_max(
                    egui::pos2(r.left() + 16.0, r.top() + 11.0),
                    egui::pos2(r.right() - 16.0, (r.bottom() - bar_h - 8.0).max(r.top() + 28.0)),
                );
                let bar_r = egui::Rect::from_min_max(
                    egui::pos2(r.left() + 12.0, r.bottom() - bar_h - 5.0),
                    egui::pos2(r.right() - 12.0, r.bottom() - 5.0),
                );

                // 1. Clean typography-first reply body
                ui.scope_builder(egui::UiBuilder::new().max_rect(body_r).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                    if !rep.title.is_empty() {
                        ui.horizontal(|ui| {
                            let dot_c = if rep.title.eq_ignore_ascii_case("error") { RED } else if rep.pinned { pal().teal } else { pal().accent };
                            let (dr, _) = ui.allocate_exact_size(egui::vec2(7.0, 13.0), egui::Sense::hover());
                            ui.painter().circle_filled(dr.center(), 3.0, dot_c);
                            ui.label(RichText::new(rep.title.to_uppercase()).size(10.0).strong().color(ISL_MUTED));
                        });
                        ui.add_space(2.0);
                    }
                    egui::ScrollArea::vertical().id_salt("reply-card-scroll").auto_shrink([false, false]).show(ui, |ui| {
                        let col = rep.color.map(|[cr, cg, cb]| Color32::from_rgb(cr, cg, cb)).unwrap_or(Color32::from_rgb(242, 246, 255));
                        let mut rt = RichText::new(&rep.text).size(rep.font_size).color(col);
                        if rep.bold {
                            rt = rt.strong();
                        }
                        if rep.italic {
                            rt = rt.italics();
                        }
                        if rep.underline {
                            rt = rt.underline();
                        }
                        if rep.mono {
                            rt = rt.monospace();
                        }
                        ui.add(egui::Label::new(rt).wrap().selectable(true));
                    });
                });

                // 2. Whisper-quiet borderless ghost pill bar at the bottom
                let ghost = |ui: &mut egui::Ui, id: &str, rect: egui::Rect, label: &str, tip: &str, active: bool, active_col: Color32| -> bool {
                    let resp = ui.interact(rect, egui::Id::new(id), egui::Sense::click());
                    let bg = if active {
                        active_col.gamma_multiply(0.22)
                    } else if resp.hovered() {
                        Color32::from_white_alpha(26)
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        ui.painter().rect_filled(rect, 9.0, bg);
                    }
                    let fg = if active {
                        active_col
                    } else if resp.hovered() {
                        ISL_TEXT
                    } else {
                        ISL_MUTED
                    };
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(11.0), fg);
                    resp.on_hover_text(tip).clicked()
                };

                let mut x = bar_r.left();
                let y = bar_r.top();
                let h = bar_r.height();
                if ghost(ui, "rep-sm", egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(26.0, h)), "A−", "Smaller text", false, pal().accent) {
                    smaller = true;
                }
                x += 28.0;
                if ghost(ui, "rep-bg", egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(26.0, h)), "A+", "Larger text", false, pal().accent) {
                    bigger = true;
                }
                x += 30.0;
                if ghost(ui, "rep-cp", egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(38.0, h)), "Copy", "Copy reply text", false, pal().accent) {
                    do_copy = true;
                }
                x += 42.0;
                let aud_lbl = if speak_on { "Audio" } else { "Muted" };
                if ghost(ui, "rep-au", egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(46.0, h)), aud_lbl, "Toggle spoken audio replies (optional)", speak_on, pal().teal) {
                    toggle_audio = true;
                }
                x += 50.0;
                if ghost(ui, "rep-pn", egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(38.0, h)), if rep.pinned { "Pinned" } else { "Pin" }, "Keep pinned on screen", rep.pinned, pal().teal) {
                    toggle_pin = true;
                }
                let close_r = egui::Rect::from_min_size(egui::pos2(bar_r.right() - 22.0, y), egui::vec2(22.0, h));
                if ghost(ui, "rep-x", close_r, "×", "Dismiss reply (Esc)", false, RED) {
                    do_close = true;
                }

                if !rep.pinned && !self.input_open && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    do_close = true;
                }
                if smaller || bigger || toggle_pin || do_close {
                    let mut st = self.sh.reply.lock().unwrap();
                    if smaller {
                        st.font_size = (st.font_size - 2.0).clamp(11.0, 42.0);
                    }
                    if bigger {
                        st.font_size = (st.font_size + 2.0).clamp(11.0, 42.0);
                    }
                    if toggle_pin {
                        st.pinned = !st.pinned;
                    }
                    if do_close {
                        st.visible = false;
                        st.pinned = false;
                    }
                    st.rev += 1;
                }
                if do_copy {
                    ui.ctx().copy_text(rep.text.clone());
                    self.notice = Some(("Copied reply".into(), Instant::now()));
                }
                if toggle_audio {
                    self.s.speak_replies = !self.s.speak_replies;
                    if let Some(lv) = &self.live {
                        lv.audio_out.store(self.s.speak_replies, Ordering::Relaxed);
                    }
                    if !self.s.speak_replies {
                        self.tts.stop();
                    }
                    let _ = self.s.save();
                }
            }
        }
    }

    fn orb_clicked(&mut self) {
        if self.mic_on {
            self.set_mic(false);
            return;
        }
        if stt::ready_for(&self.s).is_err() && !self.dl_running {
            if matches!(self.s.stt_engine, SttEngine::VoskSmall | SttEngine::VoskLarge | SttEngine::WhisperLocal) {
                self.start_voice_download(false);
                return;
            }
        }
        self.s.voice_enabled = true;
        self.set_mic(true);
    }

    /// Fetch the one missing voice file (the speech model) and turn the mic on.
    fn start_voice_download(&mut self, with_piper: bool) {
        self.dl_running = true;
        *self.dl.lock().unwrap() = models::Progress::default();
        let s = self.s.clone();
        let p = self.dl.clone();
        let tx = self.bg_tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let stop = Arc::new(AtomicBool::new(false));
            let (ctx2, stop2) = (ctx.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop2.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                    ctx2.request_repaint();
                }
            });
            let r = models::download(&s, with_piper, p).map_err(|e| e.to_string());
            stop.store(true, Ordering::Relaxed);
            let _ = tx.send(Bg::VoiceReady(r));
            ctx.request_repaint();
        });
    }

    /// Details: what you asked and the steps Glide took, as a checklist.
    fn chat_view(&mut self, ui: &mut egui::Ui) {
        let busy = self.sh.busy.load(Ordering::SeqCst);
        let line = |ui: &mut egui::Ui| {
            let r = ui.available_rect_before_wrap();
            ui.painter().hline(r.left() + 4.0..=r.right() - 4.0, r.top(), egui::Stroke::new(1.0, pal().border));
        };
        let mut copy = false;
        let mut clear = false;
        egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 14, top: 2, bottom: 10 }).show(ui, |ui| {
            line(ui);
            ui.add_space(6.0);
            if !self.lines.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("ACTIVITY").size(10.5).strong().color(pal().muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(!busy, egui::Button::new(RichText::new("Clear").size(12.0)).small()).on_hover_text("Clear the list").clicked() {
                            clear = true;
                        }
                        if ui.add(egui::Button::new(RichText::new("Copy").size(12.0)).small()).on_hover_text("Copy everything as text").clicked() {
                            copy = true;
                        }
                    });
                });
                ui.add_space(2.0);
            }
            if self.lines.is_empty() && self.queue.is_empty() {
                let mut pick = None;
                ui.label(RichText::new("Nothing yet. Try saying").size(12.0).color(pal().muted));
                ui.add_space(2.0);
                for ex in ["Open YouTube and search lo-fi music", "Open my Downloads folder", "Open Firefox and go to github.com", "Turn the volume up"] {
                    if ui.add(egui::Button::new(RichText::new(ex).color(pal().text)).fill(pal().surface).stroke(egui::Stroke::new(1.0, pal().border)).corner_radius(14.0)).clicked() {
                        pick = Some(ex.to_string());
                    }
                }
                if let Some(p) = pick {
                    self.submit(p);
                }
                return;
            }
            let t = ui.input(|i| i.time) as f32;
            let last_step = self.lines.iter().rposition(|l| matches!(l, Line::Step(_)));
            let last_you = self.lines.iter().rposition(|l| matches!(l, Line::You(_)));
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for (i, l) in self.lines.iter().enumerate() {
                    match l {
                        Line::You(t) => {
                            if i > 0 {
                                ui.add_space(6.0);
                            }
                            ui.add(egui::Label::new(RichText::new(t).size(15.0).strong().color(pal().text)).wrap());
                        }
                        Line::Glide(t) => {
                            ui.horizontal_top(|ui| {
                                ui.add_space(22.0);
                                ui.add(egui::Label::new(RichText::new(t).size(14.0).color(lerp_c(pal().text, pal().muted, 0.35))).wrap());
                            });
                        }
                        Line::Step(s) => {
                            // the newest step of the running task is "in progress"; the rest are done
                            let current = busy && Some(i) == last_step && last_step > last_you;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 18.0), egui::Sense::hover());
                                let c = r.center();
                                let p = ui.painter();
                                if current {
                                    p.circle_stroke(c, 6.0, egui::Stroke::new(1.5, pal().accent.gamma_multiply(0.3)));
                                    let a0 = t * 6.0;
                                    let pts: Vec<egui::Pos2> = (0..=10).map(|k| c + egui::vec2((a0 + k as f32 * 0.22).cos(), (a0 + k as f32 * 0.22).sin()) * 6.0).collect();
                                    p.add(egui::Shape::line(pts, egui::Stroke::new(1.8, pal().accent)));
                                } else if s.starts_with("Stopped") || s.starts_with("Paused") {
                                    p.circle_filled(c, 6.5, pal().tint(20));
                                    p.rect_filled(egui::Rect::from_center_size(c, egui::vec2(5.0, 5.0)), 1.0, pal().muted);
                                } else {
                                    p.circle_filled(c, 6.5, GREEN.gamma_multiply(0.16));
                                    let st = egui::Stroke::new(1.6, GREEN);
                                    p.line_segment([c + egui::vec2(-3.0, 0.2), c + egui::vec2(-0.8, 2.5)], st);
                                    p.line_segment([c + egui::vec2(-0.8, 2.5), c + egui::vec2(3.2, -2.4)], st);
                                }
                                ui.add(egui::Label::new(RichText::new(s).size(13.5).color(if current { pal().text } else { pal().muted })).truncate());
                            });
                        }
                        Line::Err(t) => {
                            ui.horizontal_top(|ui| {
                                ui.add_space(22.0);
                                ui.add(egui::Label::new(RichText::new(t).size(14.0).color(RED)).wrap());
                            });
                        }
                    }
                }
                for q in &self.queue {
                    ui.horizontal(|ui| {
                        ui.add_space(22.0);
                        ui.label(RichText::new(format!("Up next: {q}")).size(13.0).color(pal().accent));
                    });
                }
                ui.add_space(4.0);
            });
        });
        if copy {
            let text: Vec<String> = self
                .lines
                .iter()
                .map(|l| match l {
                    Line::You(t) => format!("> {t}"),
                    Line::Glide(t) => format!("Glide: {t}"),
                    Line::Step(t) => format!("  - {t}"),
                    Line::Err(t) => format!("  ! {t}"),
                })
                .collect();
            ui.ctx().copy_text(text.join("\n"));
            self.notice = Some(("Copied".into(), Instant::now()));
        }
        if clear {
            self.lines.clear();
        }
    }

    /// Resize the window to `want` (without margins), keeping its top edge
    /// and its centre where they are, so shapes grow down and out from the cloud.
    fn fit_window(&mut self, ctx: &egui::Context, want: egui::Vec2) {
        if (want - self.applied).length() < 0.5 {
            return;
        }
        let m = margin();
        let size = want + egui::vec2(2.0 * m, 2.0 * m);
        let (sw, _) = crate::screen::screen_size();
        if let Some(o) = ctx.input(|i| i.viewport().outer_rect) {
            let cx = if o.center().x > 20.0 && o.center().x < sw as f32 - 20.0 { o.center().x } else { sw as f32 / 2.0 };
            let x = (cx - size.x / 2.0).clamp(0.0, (sw as f32 - size.x).max(0.0));
            let y = o.top().clamp(0.0, 600.0);
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(x, y)));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        self.applied = want;
        if self.sh.busy.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            crate::wm::keep_above_own();
        }
    }

    /// Header for Settings: the cloud, the name and state, and a close button.
    fn settings_header(&mut self, ui: &mut egui::Ui, r: egui::Rect) {
        let bg = ui.interact(r, egui::Id::new("set-drag"), egui::Sense::click_and_drag());
        if bg.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let p = ui.painter().clone();
        let t = ui.input(|i| i.time) as f32;
        paint_cloud(&p, egui::pos2(r.left() + 40.0, r.center().y + 2.0), 0.78, 1.0, t, 0.0, false, false, false);
        p.text(egui::pos2(r.left() + 72.0, r.center().y - 9.0), egui::Align2::LEFT_CENTER, "Glide", egui::FontId::proportional(17.0), pal().text);
        let busy = self.sh.busy.load(Ordering::SeqCst);
        let (st, col) = if busy { ("Working", pal().accent) } else if self.mic_on { ("Listening", GREEN) } else { ("Ready", pal().muted) };
        p.circle_filled(egui::pos2(r.left() + 76.0, r.center().y + 12.0), 3.5, col);
        p.text(egui::pos2(r.left() + 85.0, r.center().y + 12.0), egui::Align2::LEFT_CENTER, format!("{st}  ·  Settings"), egui::FontId::proportional(12.5), pal().muted);
        let br = egui::Rect::from_center_size(egui::pos2(r.right() - 28.0, r.center().y), egui::vec2(30.0, 30.0));
        let resp = ui.interact(br, egui::Id::new("set-close"), egui::Sense::click());
        paint_icon_button(ui, br, &resp, Icon::Close, false);
        if resp.on_hover_text("Close").clicked() {
            self.view = View::Pill;
        }
        p.hline(r.left() + 18.0..=r.right() - 18.0, r.bottom() - 1.0, egui::Stroke::new(1.0, pal().border));
    }

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        let area = ui.max_rect();
        let side = egui::Rect::from_min_max(area.min, egui::pos2(area.left() + SIDEBAR_W, area.bottom()));
        let main = egui::Rect::from_min_max(egui::pos2(side.right(), area.top()), area.max);
        // ---- navigation column
        let p = ui.painter().clone();
        p.vline(side.right(), (side.top() + 12.0)..=(side.bottom() - 16.0), egui::Stroke::new(1.0, pal().border));
        let missing_key = self.main_key_missing();
        let mut y = side.top() + 12.0;
        for tb in Tab::ALL {
            let r = egui::Rect::from_min_size(egui::pos2(side.left() + 12.0, y), egui::vec2(side.width() - 24.0, 34.0));
            let resp = ui.interact(r, egui::Id::new(("nav", tb.label())), egui::Sense::click());
            let sel = self.tab == tb;
            if sel {
                p.rect_filled(r, 9.0, pal().accent.gamma_multiply(if pal().dark { 0.28 } else { 0.13 }));
                p.rect_filled(egui::Rect::from_min_size(egui::pos2(r.left(), r.top() + 9.0), egui::vec2(3.0, 16.0)), 1.5, pal().accent);
            } else if resp.hovered() {
                p.rect_filled(r, 9.0, pal().tint(14));
            }
            let col = if sel { pal().accent } else { pal().muted };
            paint_tab_icon(&p, egui::pos2(r.left() + 20.0, r.center().y), tb, col);
            p.text(egui::pos2(r.left() + 38.0, r.center().y), egui::Align2::LEFT_CENTER, tb.label(), egui::FontId::proportional(13.5), if sel { pal().text } else { pal().muted });
            if tb == Tab::Keys && missing_key {
                p.circle_filled(egui::pos2(r.right() - 14.0, r.center().y), 4.0, WARN);
            }
            if resp.clicked() {
                self.tab = tb;
            }
            y += 38.0;
        }
        let (tm, td, _, _) = crate::usage::snapshot();
        p.text(egui::pos2(side.left() + 24.0, side.bottom() - 38.0), egui::Align2::LEFT_CENTER, format!("Today  ${:.3}", tm.cost + td.cost), egui::FontId::proportional(12.0), pal().muted);
        p.text(egui::pos2(side.left() + 24.0, side.bottom() - 18.0), egui::Align2::LEFT_CENTER, format!("Glide v{}", env!("CARGO_PKG_VERSION")), egui::FontId::proportional(11.5), pal().muted);
        // ---- the page
        let mut save = false;
        ui.scope_builder(egui::UiBuilder::new().max_rect(main).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
            egui::Panel::bottom("save").frame(egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 16, top: 8, bottom: 12 })).show_separator_line(false).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new("Save changes").strong().color(Color32::WHITE)).fill(pal().accent).corner_radius(10.0).min_size(egui::vec2(120.0, 34.0))).clicked() {
                        save = true;
                    }
                    if let Some((n, t)) = &self.notice {
                        if t.elapsed() < Duration::from_secs(6) {
                            ui.label(RichText::new(n).color(pal().muted));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Quit Glide").clicked() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
            });
            egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin { left: 20, right: 14, top: 14, bottom: 4 })).show(ui, |ui| {
                ui.label(RichText::new(self.tab.label()).size(21.0).strong().color(pal().text));
                ui.label(RichText::new(self.tab.blurb()).color(pal().muted));
                ui.add_space(10.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
                    Tab::Overview => self.tab_overview(ui),
                    Tab::Models => self.tab_models(ui),
                    Tab::Keys => self.tab_keys(ui),
                    Tab::Voice => card(ui, "Voice", "", |ui| self.tab_voice(ui)),
                    Tab::Memory => self.tab_memory(ui),
                    Tab::Behavior => card(ui, "Behavior", "", |ui| self.tab_behavior(ui)),
                    Tab::Theme => self.tab_theme(ui),
                    Tab::Usage => card(ui, "Usage and prices", "Fill in prices so the cost meter and daily cap are accurate.", |ui| self.tab_usage(ui)),
                });
            });
        });
        if save {
            self.save_settings();
        }
    }

    /// The main model's provider needs a key and has none.
    fn main_key_missing(&self) -> bool {
        let needs = self.s.provider(&self.s.main.provider).map(|p| p.needs_key).unwrap_or(true);
        let n = self.ks.providers.get(&self.s.main.provider).map(|v| v.iter().filter(|k| k.enabled).count()).unwrap_or(0);
        needs && n == 0
    }

    /// Overview: a setup checklist, today's spend, recent tasks, shortcuts and about.
    fn tab_overview(&mut self, ui: &mut egui::Ui) {
        let pname = self.s.provider(&self.s.main.provider).map(|p| p.name.clone()).unwrap_or_else(|| self.s.main.provider.clone());
        let model = if self.s.main.model.trim().is_empty() { "no model chosen".to_string() } else { self.s.main.model.clone() };
        let key_ok = !self.main_key_missing();
        let voice_ok = stt::ready_for(&self.s).is_ok();
        let mut go: Option<Tab> = None;
        let mut download = false;
        let mut mic = false;
        card(ui, "Getting started", "", |ui| {
            let (detail, btn) = if key_ok { (format!("{pname}  ·  {model}"), "Change") } else { (format!("{pname} needs an API key"), "Add key") };
            if status_row(ui, Some(key_ok), "AI provider", &detail, btn) {
                go = Some(if key_ok { Tab::Models } else { Tab::Keys });
            }
            if self.dl_running {
                let pr = self.dl.lock().unwrap().clone();
                let frac = if pr.total > 0 { pr.got as f32 / pr.total as f32 } else { 0.0 };
                status_row(ui, None, "Speech model", &format!("Downloading…  {:.0}%", frac * 100.0), "");
                ui.add(egui::ProgressBar::new(frac).desired_height(6.0));
            } else if status_row(ui, Some(voice_ok), "Speech model", if voice_ok { "Ready (English, runs on this computer)" } else { "Not downloaded yet (about 40 MB, once)" }, if voice_ok { "" } else { "Download" }) {
                download = true;
            }
            let (mdetail, mbtn) = if self.mic_on {
                ("Listening. Say \"hey Glide\" or just say a task".to_string(), "Mute")
            } else if let Some(e) = &self.mic_error {
                (format!("Off: {}", crate::plan::clip(e, 60)), "Retry")
            } else {
                ("Off".to_string(), "Turn on")
            };
            if status_row(ui, Some(self.mic_on), "Microphone", &mdetail, if voice_ok || self.mic_on { mbtn } else { "" }) {
                mic = true;
            }
            let hk_ok = self.hotkey_err.is_none();
            let hdetail = match &self.hotkey_err {
                None => format!("{} opens the command bar from anywhere", pretty_key(&self.s.hotkey)),
                Some(e) => e.clone(),
            };
            if status_row(ui, Some(hk_ok), "Hotkey", &hdetail, "Change") {
                go = Some(Tab::Behavior);
            }
        });
        let (tm, td, _, _) = crate::usage::snapshot();
        let spent = tm.cost + td.cost;
        let cap = self.s.daily_budget_usd;
        card(ui, "Today", "", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("${spent:.4}")).size(24.0).strong().color(pal().text));
                ui.label(RichText::new(format!("{} model calls", tm.calls + td.calls)).color(pal().muted));
            });
            if cap > 0.0 {
                let frac = (spent / cap).clamp(0.0, 1.0) as f32;
                ui.add(egui::ProgressBar::new(frac).desired_height(8.0).fill(if frac > 0.85 { WARN } else { pal().accent }));
                ui.label(RichText::new(format!("of your ${cap:.2} daily cap. Change it in Behavior.")).small().color(pal().muted));
            } else {
                ui.label(RichText::new("No daily cap set.").small().color(pal().muted));
            }
        });
        let mut run = None;
        let mut clear = false;
        if !self.history.is_empty() {
            card(ui, "Recent tasks", "", |ui| {
                for (i, h) in self.history.iter().rev().take(6).enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(h).color(pal().text)).truncate().selectable(false));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(egui::Button::new(RichText::new("Run").size(12.5)).small()).on_hover_text("Run this task again").clicked() {
                                run = Some(h.clone());
                            }
                        });
                    });
                    if i < 5 {
                        ui.add_space(1.0);
                    }
                }
                ui.add_space(4.0);
                if ui.add(egui::Button::new(RichText::new("Clear history").size(12.5).color(pal().muted)).small().frame(false)).clicked() {
                    clear = true;
                }
            });
        }
        let hk = pretty_key(&self.s.hotkey);
        card(ui, "Shortcuts", "", |ui| {
            egui::Grid::new("keys-help").num_columns(2).spacing([14.0, 8.0]).show(ui, |ui| {
                for (k, what) in [
                    (hk.as_str(), "Open or close the command bar"),
                    ("Enter", "Send a task, or approve a review"),
                    ("Up / Down", "Pick a recent task or idea"),
                    ("Esc  Esc", "Stop the task under way"),
                    ("\"Hey Glide, …\"", "Talk to Glide by name"),
                ] {
                    keycap(ui, k);
                    ui.label(RichText::new(what).color(pal().muted));
                    ui.end_row();
                }
            });
        });
        card(ui, "About", "", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Glide {}", env!("CARGO_PKG_VERSION"))).strong().color(pal().text));
                ui.label(RichText::new("·  free and open source, MIT license").color(pal().muted));
            });
            ui.hyperlink_to("github.com/MdAbuNafisNiloy/glide", "https://github.com/MdAbuNafisNiloy/glide");
        });
        if let Some(t) = go {
            self.tab = t;
        }
        if download {
            self.start_voice_download(false);
        }
        if mic {
            self.orb_clicked();
        }
        if clear {
            self.clear_history();
        }
        if let Some(t) = run {
            self.view = View::Pill;
            self.submit(t);
        }
    }

    fn save_settings(&mut self) {
        let mut msg = String::from("Saved");
        if let Err(e) = self.s.save() {
            msg = format!("Couldn't save settings: {e}");
        }
        if let Err(e) = self.ks.save() {
            msg = format!("Couldn't save keys: {}", keys::redact(&e.to_string()));
        }
        keys::set_global(self.ks.clone());
        PAUSE_ON_USER.store(self.s.pause_on_user, Ordering::Relaxed);
        crate::apps::CHROMIUM_A11Y.store(self.s.chromium_a11y, Ordering::Relaxed);
        crate::proactive::PROACTIVE_ENABLED.store(self.s.proactive_enabled, Ordering::Relaxed);
        crate::proactive::CLIPBOARD_PROACTIVE.store(self.s.proactive_clipboard, Ordering::Relaxed);
        *PTT_KEY.lock().unwrap() = self.s.ptt_key.clone();
        if let Err(e) = crate::autostart::set(self.s.autostart) {
            msg = format!("Saved, but couldn't change start-up: {e}");
        }
        self.register_hotkey();
        self.tts = Tts::from_settings(&self.s);
        // restart STT listener cleanly so engine / voice-mode changes take effect immediately
        if self.listener.is_some() {
            let was_on = self.mic_on;
            self.listener = None;
            self.mic_on = false;
            if was_on && stt::ready_for(&self.s).is_ok() {
                self.set_mic(true);
            }
        }
        self.notice = Some((msg, Instant::now()));
    }

    fn model_picker(&mut self, ui: &mut egui::Ui, which: &str) {
        let providers: Vec<(String, String)> = self.s.providers.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
        let mref: &mut ModelRef = match which {
            "main" => &mut self.s.main,
            "quick" => &mut self.s.quick,
            _ => &mut self.s.decision,
        };
        let mut fetch = None;
        egui::Grid::new(format!("mp{which}")).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Provider");
            let cur = providers.iter().find(|p| p.0 == mref.provider).map(|p| p.1.clone()).unwrap_or(mref.provider.clone());
            egui::ComboBox::from_id_salt(format!("prov{which}")).selected_text(cur).width(230.0).show_ui(ui, |ui| {
                for (id, name) in &providers {
                    ui.selectable_value(&mut mref.provider, id.clone(), name);
                }
            });
            ui.end_row();
            ui.label("Model");
            ui.horizontal(|ui| {
                { let r = ui.add(egui::TextEdit::singleline(&mut mref.model).desired_width(150.0).margin(egui::vec2(8.0, 6.0))); paste_menu(&r, &mut mref.model); }
                let mut list: Vec<String> = self.s.providers.iter().find(|p| p.id == mref.provider).map(|p| p.models.clone()).unwrap_or_default();
                if let Some(c) = self.models_cache.get(&mref.provider) {
                    for m in c {
                        if !list.contains(m) {
                            list.push(m.clone());
                        }
                    }
                }
                egui::ComboBox::from_id_salt(format!("ml{which}")).selected_text("List").width(60.0).height(320.0).show_ui(ui, |ui| {
                    for m in list {
                        if ui.selectable_label(mref.model == m, &m).clicked() {
                            mref.model = m.clone();
                        }
                    }
                });
                if ui.button("Refresh").on_hover_text("Ask the provider which models it offers").clicked() {
                    fetch = Some(mref.provider.clone());
                }
            });
            ui.end_row();
        });
        if let Some(pid) = fetch {
            if let Some(p) = self.s.provider(&pid).cloned() {
                let tx = self.bg_tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let r = crate::providers::fetch_models(&p).map_err(|e| keys::redact(&e.to_string()));
                    let _ = tx.send(Bg::Models(p.id.clone(), r));
                    ctx.request_repaint();
                });
            }
        }
    }

    fn tab_models(&mut self, ui: &mut egui::Ui) {
        card(ui, "Main model", "Plans multi-step computer tasks. Called once per plan, not once per click.", |ui| self.model_picker(ui, "main"));
        card(ui, "Quick model (optional)", "Ultra-fast, cheap model for Q&A and summaries (e.g. Groq Llama / Gemini Flash-Lite). Leave blank to use Main.", |ui| {
            self.model_picker(ui, "quick");
            if !self.s.quick.model.is_empty() && ui.small_button("Reset to Main model").clicked() {
                self.s.quick.provider.clear();
                self.s.quick.model.clear();
            }
        });
        card(ui, "Decision model", "Checks each step and finds buttons for a fraction of the cost. Off means the main model does everything.", |ui| {
            egui::ComboBox::from_id_salt("dk").selected_text(self.s.decision_kind.label()).width(ui.available_width().min(300.0)).show_ui(ui, |ui| {
                for k in DecisionKind::ALL {
                    ui.selectable_value(&mut self.s.decision_kind, k, k.label());
                }
            });
            if self.s.decision_kind != DecisionKind::Off {
                self.model_picker(ui, "decision");
                ui.checkbox(&mut self.s.use_router, "Answer plain questions without looking at the screen");
                ui.checkbox(&mut self.s.decision_grounding, "Let it find things on screen when nothing is labelled");
            }
        });
        card(ui, "Speed", "", |ui| {
            ui.checkbox(&mut self.s.fast_reasoning, "Fast replies: ask the main model to skip long hidden reasoning");
            ui.label(RichText::new("Thinking models can take 30 seconds or more per reply otherwise. Glide turns this off by itself for providers that don't support it.").small().color(pal().muted));
        });
        card(ui, "Action speed", "How fast the pointer moves, clicks and draws.", |ui| {
            ui.horizontal_wrapped(|ui| {
                for sp in [ActionSpeed::Deliberate, ActionSpeed::Balanced, ActionSpeed::Fast, ActionSpeed::Turbo, ActionSpeed::Fastest] {
                    let sel = self.s.action_speed == sp;
                    if ui.add(egui::Button::new(RichText::new(sp.label()).color(if sel { Color32::WHITE } else { pal().text })).fill(if sel { pal().accent } else { pal().surface2 })).clicked() {
                        self.s.action_speed = sp;
                    }
                }
            });
        });
        card(ui, "Gemini Live (Trial · Real-Time Voice + Screen)", "Continuous bidirectional voice & screen streaming with live tool calls via Google AI Studio. Auto-resumes seamlessly before the 10-minute session limit.", |ui| {
            let live_on = self.live.is_some();
            ui.horizontal(|ui| {
                let lbl = if live_on { "Stop Gemini Live" } else { "Start Gemini Live" };
                let fill = if live_on { RED } else { pal().accent };
                if ui.add(egui::Button::new(RichText::new(lbl).color(Color32::WHITE)).fill(fill)).clicked() {
                    self.set_live(!live_on);
                }
                if live_on {
                    ui.label(RichText::new(&self.live_status).color(pal().teal).strong());
                } else {
                    ui.label(RichText::new("Zero-retention: screen & mic stay in RAM only.").small().color(pal().muted));
                }
            });
            ui.add_space(6.0);
            egui::Grid::new("livecfg").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("Live model");
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.s.live_model).desired_width(210.0));
                    paste_menu(&r, &mut self.s.live_model);
                    egui::ComboBox::from_id_salt("lmod-pick").selected_text("Presets").width(110.0).show_ui(ui, |ui| {
                        for m in ["gemini-4-live", "gemini-3.8-live", "gemini-2.5-flash-native-audio-preview"] {
                            ui.selectable_value(&mut self.s.live_model, m.to_string(), m);
                        }
                    });
                });
                ui.end_row();
                ui.label("Live voice");
                egui::ComboBox::from_id_salt("lvoice").selected_text(self.s.live_voice.clone()).width(210.0).show_ui(ui, |ui| {
                    for (v, d) in GEMINI_VOICES {
                        ui.selectable_value(&mut self.s.live_voice, v.to_string(), format!("{v} · {d}"));
                    }
                });
                ui.end_row();
                ui.label("Screen FPS");
                ui.add(egui::Slider::new(&mut self.s.live_video_fps, 0.5..=3.0).suffix(" fps"));
                ui.end_row();
            });
            if ui.checkbox(&mut self.s.live_screen_share, "Stream desktop frames to Live when screen pixels change").changed() {
                if let Some(lv) = &self.live {
                    lv.screen_share.store(self.s.live_screen_share, Ordering::Relaxed);
                }
            }
            let has_gkey = self.ks.providers.get(&self.s.live_provider).map(|v| v.iter().any(|k| k.enabled && !k.key.trim().is_empty())).unwrap_or(false);
            if !has_gkey {
                ui.label(RichText::new("Add your free Google AI Studio key under API keys → Google Gemini to start Live mode.").small().color(WARN));
            }
        });
        card(ui, "Custom instructions", "Glide follows these on every task.", |ui| {
            { let r = ui.add(egui::TextEdit::multiline(&mut self.s.custom_instructions).desired_rows(4).desired_width(f32::INFINITY).margin(egui::vec2(10.0, 8.0)).hint_text("e.g. Use Brave for browsing. Keep replies short.")); paste_menu(&r, &mut self.s.custom_instructions); }
        });
    }

    fn tab_keys(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Paste one or more keys per provider (Ctrl+V or right-click). Glide rotates through them and rests a key that hits a limit.").color(pal().muted).small());
        ui.add_space(4.0);
        {
            let r = ui.add(egui::TextEdit::singleline(&mut self.key_filter).desired_width(f32::INFINITY).margin(egui::vec2(10.0, 7.0)).hint_text("Search providers"));
            paste_menu(&r, &mut self.key_filter);
        }
        ui.add_space(6.0);
        let mut remove_provider = None;
        let n = self.s.providers.len();
        let count_of = |ks: &KeyStore, pid: &str| ks.providers.get(pid).map(|v| v.iter().filter(|k| k.enabled).count()).unwrap_or(0);
        // providers with keys first, then the one the main model uses, then the rest
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| {
            let p = &self.s.providers[i];
            (count_of(&self.ks, &p.id) == 0, p.id != self.s.main.provider)
        });
        let filter = self.key_filter.trim().to_lowercase();
        for i in order {
            let pid = self.s.providers[i].id.clone();
            if !filter.is_empty() && !self.s.providers[i].name.to_lowercase().contains(&filter) && !pid.contains(&filter) {
                continue;
            }
            let count = count_of(&self.ks, &pid);
            let title = format!("{}  {}", self.s.providers[i].name, if count > 0 { format!("({count} key{})", if count > 1 { "s" } else { "" }) } else { String::new() });
            egui::Frame::new().fill(pal().surface).corner_radius(10.0).inner_margin(egui::Margin::symmetric(12, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::CollapsingHeader::new(RichText::new(title).strong()).id_salt(format!("p{pid}")).default_open(count > 0 || pid == self.s.main.provider).show(ui, |ui| {
                let p: &mut Provider = &mut self.s.providers[i];
                egui::Grid::new(format!("pg{pid}")).num_columns(2).show(ui, |ui| {
                    ui.label("Base URL");
                    { let r = ui.add(egui::TextEdit::singleline(&mut p.base_url).desired_width(260.0)); paste_menu(&r, &mut p.base_url); }
                    ui.end_row();
                    ui.label("Format");
                    egui::ComboBox::from_id_salt(format!("w{pid}")).selected_text(p.wire.label()).show_ui(ui, |ui| {
                        for w in [Wire::OpenAi, Wire::Anthropic, Wire::Gemini] {
                            ui.selectable_value(&mut p.wire, w, w.label());
                        }
                    });
                    ui.end_row();
                    ui.label("Decisions URL");
                    { let r = ui.add(egui::TextEdit::singleline(&mut p.decisions_url).desired_width(260.0).hint_text("optional")); paste_menu(&r, &mut p.decisions_url); }
                    ui.end_row();
                    ui.label("Needs a key");
                    ui.checkbox(&mut p.needs_key, "");
                    ui.end_row();
                });
                let entries = self.ks.providers.entry(pid.clone()).or_default();
                let mut del = None;
                for (k, e) in entries.iter_mut().enumerate() {
                    if e.label == "env" {
                        ui.label(RichText::new(format!("{} from environment variable", keys::masked(&e.key))).weak());
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut e.enabled, "");
                        let shown = self.show_key == Some((pid.clone(), k));
                        ui.monospace(if shown { e.key.clone() } else { keys::masked(&e.key) });
                        if !e.label.is_empty() {
                            ui.label(RichText::new(&e.label).weak());
                        }
                        if ui.small_button(if shown { "Hide" } else { "Show" }).clicked() {
                            self.show_key = if shown { None } else { Some((pid.clone(), k)) };
                        }
                        if ui.small_button("Remove").clicked() {
                            del = Some(k);
                        }
                    });
                }
                if let Some(k) = del {
                    entries.remove(k);
                }
                let nk = self.new_key.entry(pid.clone()).or_default();
                ui.horizontal(|ui| {
                    let kf = ui.add(egui::TextEdit::singleline(&mut nk.0).password(true).desired_width(170.0).margin(egui::vec2(8.0, 6.0)).hint_text("Paste API key"));
                    paste_menu(&kf, &mut nk.0);
                    { let r = ui.add(egui::TextEdit::singleline(&mut nk.1).desired_width(70.0).margin(egui::vec2(8.0, 6.0)).hint_text("label")); paste_menu(&r, &mut nk.1); }
                    if ui.add(egui::Button::new(RichText::new("Add key").color(Color32::WHITE)).fill(pal().accent)).clicked() && !nk.0.trim().is_empty() {
                        entries.push(KeyEntry::new(nk.0.trim().to_string(), nk.1.trim().to_string()));
                        nk.0.clear();
                        nk.1.clear();
                    }
                });
                if !crate::providers::presets().iter().any(|q| q.id == pid) && ui.small_button("Delete this provider").clicked() {
                    remove_provider = Some(i);
                }
            });
            });
            ui.add_space(6.0);
        }
        if let Some(i) = remove_provider {
            self.s.providers.remove(i);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            { let r = ui.add(egui::TextEdit::singleline(&mut self.new_provider).desired_width(160.0).hint_text("name")); paste_menu(&r, &mut self.new_provider); }
            if ui.button("Add OpenAI-compatible provider").clicked() && !self.new_provider.trim().is_empty() {
                let name = self.new_provider.trim().to_string();
                let id: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
                self.s.providers.push(Provider { id, name, wire: Wire::OpenAi, base_url: "https://".into(), decisions_url: String::new(), headers: vec![], models: vec![], needs_key: true });
                self.new_provider.clear();
            }
        });
    }

    fn tab_voice(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.s.voice_enabled, "Listen with the microphone");
        ui.checkbox(&mut self.s.speak_replies, "Speak replies out loud (optional — replies always stay on screen)");
        ui.checkbox(&mut self.s.speak_progress, "Also say each step (the mic can't hear you while Glide talks)");
        ui.checkbox(&mut self.s.earcons, "Play subtle sound cues (wake, done, review, timers)");
        ui.add_space(6.0);
        egui::Grid::new("sttcfg").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Speech recognition");
            egui::ComboBox::from_id_salt("stte").width(320.0).selected_text(self.s.stt_engine.label()).show_ui(ui, |ui| {
                for e in SttEngine::ALL {
                    ui.selectable_value(&mut self.s.stt_engine, e, e.label());
                }
            });
            ui.end_row();
            ui.label("Activation mode");
            egui::ComboBox::from_id_salt("vmode").width(320.0).selected_text(self.s.voice_mode.label()).show_ui(ui, |ui| {
                for m in VoiceMode::ALL {
                    ui.selectable_value(&mut self.s.voice_mode, m, m.label());
                }
            });
            ui.end_row();
            if self.s.voice_mode == VoiceMode::PushToTalk {
                ui.label("Push-to-talk key");
                ui.add(egui::TextEdit::singleline(&mut self.s.ptt_key).desired_width(140.0).hint_text("f9, f8, alt_r, ctrl_r"));
                ui.end_row();
            }
            if self.s.voice_mode == VoiceMode::WakeWord {
                ui.label("Follow-up window (s)");
                ui.add(egui::Slider::new(&mut self.s.follow_up_secs, 0..=30));
                ui.end_row();
            }
            if self.s.stt_engine == SttEngine::WhisperLocal {
                ui.label("Whisper model");
                egui::ComboBox::from_id_salt("wmod").width(260.0).selected_text(&self.s.whisper_model).show_ui(ui, |ui| {
                    for (m, desc) in [
                        ("ggml-tiny.en-q5_1.bin", "tiny.en q5_1 · 32 MB (fastest, low-spec PC)"),
                        ("ggml-base.en-q5_1.bin", "base.en q5_1 · 59 MB (best local balance)"),
                        ("ggml-tiny.en.bin", "tiny.en · 75 MB"),
                        ("ggml-base.en.bin", "base.en · 142 MB"),
                    ] {
                        ui.selectable_value(&mut self.s.whisper_model, m.to_string(), desc);
                    }
                });
                ui.end_row();
            }
            if self.s.stt_engine == SttEngine::WhisperCloud {
                let providers: Vec<(String, String)> = self.s.providers.iter().filter(|p| p.wire == Wire::OpenAi).map(|p| (p.id.clone(), p.name.clone())).collect();
                let cur = providers.iter().find(|p| p.0 == self.s.cloud_stt_provider).map(|p| p.1.clone()).unwrap_or(self.s.cloud_stt_provider.clone());
                ui.label("Cloud STT provider");
                egui::ComboBox::from_id_salt("csttp").selected_text(cur).width(220.0).show_ui(ui, |ui| {
                    for (id, name) in &providers {
                        if ui.selectable_value(&mut self.s.cloud_stt_provider, id.clone(), name).clicked() {
                            self.s.cloud_stt_model = if id == "groq" { "whisper-large-v3-turbo".into() } else { "gpt-4o-mini-transcribe".into() };
                        }
                    }
                });
                ui.end_row();
                ui.label("Cloud STT model");
                ui.add(egui::TextEdit::singleline(&mut self.s.cloud_stt_model).desired_width(220.0));
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Voice");
            egui::ComboBox::from_id_salt("tts").width(300.0).selected_text(tts_label(self.s.tts_engine)).show_ui(ui, |ui| {
                for e in [TtsEngine::Cloud, TtsEngine::Piper, TtsEngine::System, TtsEngine::Off] {
                    ui.selectable_value(&mut self.s.tts_engine, e, tts_label(e));
                }
            });
        });
        match self.s.tts_engine {
            TtsEngine::Cloud => {
                ui.label(RichText::new("A modern, natural voice streamed from an OpenAI-compatible speech API (OpenAI, or a local Kokoro server). Costs a fraction of a cent per reply.").small().color(pal().muted));
                let providers: Vec<(String, String)> = self.s.providers.iter().filter(|p| p.wire == Wire::OpenAi || p.wire == Wire::Gemini).map(|p| (p.id.clone(), p.name.clone())).collect();
                let gem = self.s.provider(&self.s.cloud_voice_provider).map(|p| p.wire == Wire::Gemini).unwrap_or(false);
                egui::Grid::new("cloudvoice").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                    ui.label("Provider");
                    let cur = providers.iter().find(|p| p.0 == self.s.cloud_voice_provider).map(|p| p.1.clone()).unwrap_or(self.s.cloud_voice_provider.clone());
                    egui::ComboBox::from_id_salt("cvp").selected_text(cur).width(220.0).show_ui(ui, |ui| {
                        for (id, name) in &providers {
                            if ui.selectable_value(&mut self.s.cloud_voice_provider, id.clone(), name).clicked() {
                                // sensible model and voice for the new provider
                                let g = self.s.provider(id).map(|p| p.wire == Wire::Gemini).unwrap_or(false);
                                self.s.cloud_voice_model = if g { GEMINI_TTS_MODEL.into() } else { "gpt-4o-mini-tts".into() };
                                self.s.cloud_voice = if g { "Charon".into() } else { "fable".into() };
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Model");
                    ui.add(egui::TextEdit::singleline(&mut self.s.cloud_voice_model).desired_width(220.0));
                    ui.end_row();
                    ui.label("Voice");
                    egui::ComboBox::from_id_salt("cvv").selected_text(self.s.cloud_voice.clone()).width(220.0).show_ui(ui, |ui| {
                        for (v, d) in if gem { &GEMINI_VOICES[..] } else { &CLOUD_VOICES[..] } {
                            ui.selectable_value(&mut self.s.cloud_voice, v.to_string(), format!("{v}  ·  {d}"));
                        }
                    });
                    ui.end_row();
                    ui.label("Style");
                    ui.add(egui::TextEdit::multiline(&mut self.s.cloud_voice_style).desired_rows(2).desired_width(320.0));
                    ui.end_row();
                });
                let pid = self.s.cloud_voice_provider.clone();
                let needs = self.s.provider(&pid).map(|p| p.needs_key).unwrap_or(true);
                if needs && self.ks.providers.get(&pid).map(|v| v.is_empty()).unwrap_or(true) {
                    ui.label(RichText::new("This provider has no key yet. Add one in API keys; until then Glide uses the offline voice.").color(WARN));
                }
            }
            TtsEngine::Piper => {
                ui.label(RichText::new("Runs offline on this computer. Each voice is a one-time download of about 60 MB.").small().color(pal().muted));
                ui.horizontal(|ui| {
                    ui.label("Speaker");
                    let cur = PIPER_VOICES.iter().find(|v| v.0 == self.s.piper_voice).map(|v| v.1.to_string()).unwrap_or(self.s.piper_voice.clone());
                    egui::ComboBox::from_id_salt("pv").selected_text(cur).width(280.0).show_ui(ui, |ui| {
                        for (id, d) in PIPER_VOICES {
                            ui.selectable_value(&mut self.s.piper_voice, id.to_string(), d);
                        }
                    });
                });
            }
            _ => {}
        }
        if ui.button("Test voice").on_hover_text("Speaks with the voice chosen here").clicked() {
            self.tts.stop();
            self.tts = Tts::from_settings(&self.s);
            self.say_out("Hello, I'm Glide. Systems are online. What can I do for you?");
        }
        ui.add(egui::Slider::new(&mut self.s.tts_rate, 0.6..=1.8).text("speaking speed"));
        ui.add_space(8.0);
        ui.heading("Voice files");
        let with_piper = self.s.tts_engine == TtsEngine::Piper;
        for it in models::items(&self.s, with_piper) {
            let ok = (it.done)(&self.s);
            ui.label(format!("{} {}", if ok { "[ready]" } else { "[missing]" }, it.what));
        }
        ui.label(RichText::new(format!("Stored in {}", models::voice_dir().display())).weak().small());
        if self.dl_running {
            let p = self.dl.lock().unwrap().clone();
            let frac = if p.total > 0 { p.got as f32 / p.total as f32 } else { 0.0 };
            ui.label(&p.label);
            ui.add(egui::ProgressBar::new(frac).show_percentage());
        } else if !models::all_present(&self.s, with_piper) && ui.button(if with_piper { "Download the speech model and natural voice" } else { "Download the speech model (one file, about 40 MB)" }).clicked() {
            self.start_voice_download(with_piper);
        }
        if let Some(e) = &self.mic_error {
            ui.label(RichText::new(format!("Microphone: {e}")).color(WARN));
        }
    }

    fn tab_memory(&mut self, ui: &mut egui::Ui) {
        card(ui, "Personal profile", "Glide includes this lightly in its context so it knows your name and preferences.", |ui| {
            ui.horizontal(|ui| {
                ui.label("Your name");
                let r = ui.add(egui::TextEdit::singleline(&mut self.mem_name_buf).desired_width(180.0).hint_text("e.g. Niloy"));
                paste_menu(&r, &mut self.mem_name_buf);
                if ui.button("Set").clicked() {
                    crate::memory::set_user_name(&self.mem_name_buf);
                    self.notice = Some(("Saved name".into(), Instant::now()));
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.mem_fact_buf).desired_width(340.0).hint_text("Add a fact (e.g. I prefer Brave browser)"));
                paste_menu(&r, &mut self.mem_fact_buf);
                if ui.add(egui::Button::new(RichText::new("Remember").color(Color32::WHITE)).fill(pal().accent)).clicked() && !self.mem_fact_buf.trim().is_empty() {
                    crate::memory::remember(&self.mem_fact_buf);
                    self.mem_fact_buf.clear();
                }
            });
            let mem = crate::memory::snapshot();
            if mem.facts.is_empty() {
                ui.label(RichText::new("No saved facts yet. Say \"remember that ...\" anytime.").small().color(pal().muted));
            } else {
                ui.add_space(4.0);
                let mut del = None;
                for (i, f) in mem.facts.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("• {}", f.text)).color(pal().text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Forget").clicked() {
                                del = Some(i);
                            }
                        });
                    });
                }
                if let Some(i) = del {
                    crate::memory::remove_index(i);
                }
            }
        });

        let mut run_routine: Option<String> = None;
        let mut del_routine: Option<String> = None;
        card(ui, "Zero-cost routines", "Learned workflows replay in <100 ms with zero AI tokens. Say \"save that as <name>\" after any task.", |ui| {
            ui.checkbox(&mut self.s.auto_learn_routines, "Automatically learn repeated multi-step tasks");
            let list = crate::skills::list();
            if list.is_empty() {
                ui.label(RichText::new("No routines saved yet.").small().color(pal().muted));
            } else {
                ui.add_space(4.0);
                for r in &list {
                    ui.horizontal(|ui| {
                        let tag = if r.auto_learned { "auto" } else { "saved" };
                        ui.label(RichText::new(&r.name).strong().color(pal().text));
                        ui.label(RichText::new(format!("({} steps · {} hits · {tag})", r.actions.len(), r.hits)).small().color(pal().muted));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Delete").clicked() {
                                del_routine = Some(r.name.clone());
                            }
                            if ui.small_button("Run").clicked() {
                                run_routine = Some(r.triggers.first().cloned().unwrap_or_else(|| r.name.clone()));
                            }
                        });
                    });
                }
            }
        });
        if let Some(n) = del_routine {
            crate::skills::remove(&n);
        }
        if let Some(trig) = run_routine {
            self.view = View::Pill;
            self.submit(trig);
        }
    }

    fn tab_behavior(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("beh").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Hotkey");
            ui.text_edit_singleline(&mut self.s.hotkey);
            ui.end_row();
            ui.label("Daily spending cap (USD, 0 = none)");
            ui.add(egui::DragValue::new(&mut self.s.daily_budget_usd).speed(0.05).range(0.0..=1000.0));
            ui.end_row();
            ui.label("Max steps per task");
            ui.add(egui::DragValue::new(&mut self.s.max_steps).range(3..=200));
            ui.end_row();
            ui.label("Max reply tokens");
            ui.add(egui::DragValue::new(&mut self.s.max_tokens).range(200..=8000));
            ui.end_row();
            ui.label("Screenshot width");
            ui.add(egui::Slider::new(&mut self.s.screenshot_max_width, 640..=1920));
            ui.end_row();
            ui.label("JPEG quality");
            ui.add(egui::Slider::new(&mut self.s.jpeg_quality, 30..=90));
            ui.end_row();
        });
        if let Some(e) = &self.hotkey_err {
            ui.label(RichText::new(e).color(WARN));
        }
        ui.horizontal(|ui| {
            ui.label("Ask before");
            egui::ComboBox::from_id_salt("confirm").selected_text(if self.s.confirm_risky { self.s.confirm_level.label() } else { ConfirmLevel::Off.label() }).width(230.0).show_ui(ui, |ui| {
                for l in [ConfirmLevel::Careful, ConfirmLevel::Money, ConfirmLevel::Off] {
                    if ui.selectable_label(self.s.confirm_risky && self.s.confirm_level == l || (!self.s.confirm_risky && l == ConfirmLevel::Off), l.label()).clicked() {
                        self.s.confirm_level = l;
                        self.s.confirm_risky = l != ConfirmLevel::Off;
                    }
                }
            });
        });
        ui.checkbox(&mut self.s.real_mouse, "Move my real mouse pointer to each click (you can watch it work)");
        ui.checkbox(&mut self.s.pause_on_user, "Pause while I click or type (moving the mouse never pauses it)");
        ui.checkbox(&mut self.s.autostart, "Start Glide when I sign in (it waits quietly at the top of the screen)");
        ui.checkbox(&mut self.s.use_accessibility, "Read buttons and fields from the screen (fewer screenshots, cheaper)");
        ui.checkbox(&mut self.s.chromium_a11y, "Auto-enable accessibility when launching Chrome / Brave / Edge");
        ui.checkbox(&mut self.s.screenshot_only_when_needed, "Send screenshots only when needed");
        ui.checkbox(&mut self.s.som_tags, "Set-of-Mark numbered tags on screenshots (much higher click accuracy)");
        ui.checkbox(&mut self.s.diff_crop, "Crop unchanged areas of screenshots (fewer vision tokens)");
        ui.checkbox(&mut self.s.proactive_enabled, "Proactive timers, reminders and window watchers");
        if self.s.proactive_enabled {
            ui.checkbox(&mut self.s.proactive_clipboard, "Offer 1-click Island pills when errors or long text are copied (0 tokens until clicked)");
        }
        ui.checkbox(&mut self.s.allow_shell, "Allow terminal commands");
        if self.s.allow_shell {
            ui.checkbox(&mut self.s.shell_without_asking, "Run harmless terminal commands without asking (risky ones always ask)");
        }
        ui.checkbox(&mut self.s.stream, "Start acting while the plan is still arriving");
        if ui.checkbox(&mut self.overlay_on, "Show Glide's own pointer where it clicks").changed() {
            crate::cursor::set_enabled(self.overlay_on);
        }
        {
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Press Esc twice quickly to stop Glide at any time. Moving your mouse or typing pauses it until you stop.").weak());
    }

    /// Theme picker: each theme as a small preview of the cloud and the task bar.
    fn tab_theme(&mut self, ui: &mut egui::Ui) {
        card(ui, "Theme", "Colours only; everything stays where it is. Cloud is the default.", |ui| {
            let t = ui.input(|i| i.time) as f32;
            let cur = THEME.load(Ordering::Relaxed);
            let mut pick = None;
            for (i, th) in PALS.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 70.0), egui::Sense::click());
                let p = ui.painter();
                // preview drawn in that theme's own colours
                THEME.store(i, Ordering::Relaxed);
                let sel = cur == i;
                p.rect_filled(r, 12.0, if th.dark { Color32::from_rgb(52, 58, 78) } else { Color32::from_rgb(226, 232, 244) });
                let bar = egui::Rect::from_min_size(egui::pos2(r.left() + 76.0, r.top() + 14.0), egui::vec2(r.width() - 200.0, 42.0));
                paint_body(p, bar, 21.0);
                paint_cloud(p, egui::pos2(r.left() + 40.0, r.center().y), 0.72, 1.0, t, 0.0, false, false, false);
                p.circle_filled(egui::pos2(bar.left() + 20.0, bar.center().y), 4.0, th.accent);
                p.text(egui::pos2(bar.left() + 32.0, bar.center().y - 7.0), egui::Align2::LEFT_CENTER, "Clicking OK", egui::FontId::proportional(13.0), th.text);
                p.text(egui::pos2(bar.left() + 32.0, bar.center().y + 9.0), egui::Align2::LEFT_CENTER, "Step 2", egui::FontId::proportional(11.0), th.muted);
                THEME.store(cur, Ordering::Relaxed);
                p.text(egui::pos2(r.right() - 112.0, r.center().y), egui::Align2::LEFT_CENTER, th.label, egui::FontId::proportional(13.5), if th.dark { Color32::from_rgb(232, 236, 248) } else { Color32::from_rgb(30, 36, 52) });
                if sel {
                    p.rect_stroke(r, 12.0, egui::Stroke::new(2.0, pal().accent), egui::StrokeKind::Inside);
                } else if resp.hovered() {
                    p.rect_stroke(r, 12.0, egui::Stroke::new(1.0, pal().border), egui::StrokeKind::Inside);
                }
                if resp.clicked() {
                    pick = Some(i);
                }
                ui.add_space(4.0);
            }
            if let Some(i) = pick {
                self.s.theme = PALS[i].name.to_string();
                set_theme(&self.s.theme);
                style(ui.ctx());
            }
            ui.add_space(4.0);
            ui.checkbox(&mut self.s.glass, "See-through glass (takes effect next start)");
            ui.label(RichText::new("Press Save to keep your choice.").color(pal().muted).small());
        });
    }

    fn tab_usage(&mut self, ui: &mut egui::Ui) {
        let (tm, td, km, kd) = crate::usage::snapshot();
        egui::Grid::new("use").num_columns(5).striped(true).show(ui, |ui| {
            for h in ["", "calls", "input tok", "output tok", "cost"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for (n, u) in [("Today, main", &tm), ("Today, decision", &td), ("Last task, main", &km), ("Last task, decision", &kd)] {
                ui.label(n);
                ui.label(u.calls.to_string());
                ui.label(u.input.to_string());
                ui.label(u.output.to_string());
                ui.label(format!("${:.4}", u.cost));
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        ui.heading("Prices (USD per million tokens)");
        ui.label(RichText::new("Used for the cost meter and the daily cap. Check your provider's page and fill these in.").weak());
        let mut del = None;
        egui::Grid::new("prices").num_columns(5).show(ui, |ui| {
            for h in ["model", "input", "output", "cached input", ""] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for (i, p) in self.s.prices.iter_mut().enumerate() {
                { let r = ui.add(egui::TextEdit::singleline(&mut p.model).desired_width(150.0)); paste_menu(&r, &mut p.model); }
                ui.add(egui::DragValue::new(&mut p.input).speed(0.01).range(0.0..=200.0));
                ui.add(egui::DragValue::new(&mut p.output).speed(0.01).range(0.0..=400.0));
                ui.add(egui::DragValue::new(&mut p.cached).speed(0.01).range(0.0..=200.0));
                if ui.small_button("x").clicked() {
                    del = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = del {
            self.s.prices.remove(i);
        }
        if ui.button("Add price").clicked() {
            self.s.prices.push(Price { model: self.s.main.model.clone(), input: 0.0, output: 0.0, cached: 0.0 });
        }
        ui.add_space(8.0);
        ui.collapsing("Recent log", |ui| {
            for l in crate::log::recent(60) {
                ui.label(RichText::new(l).small().monospace());
            }
        });
    }

}

const ECHO_TAIL_MS: u64 = 900;

const FILLER: &[&str] = &[
    "um", "uh", "umm", "hmm", "hm", "mm", "ah", "oh", "er", "the", "a", "an", "and", "but", "so", "or", "yeah", "yes", "no", "ok", "okay",
    "huh", "them", "they", "this", "that", "it", "i", "you", "he", "she", "we", "hello", "hi", "hey", "right", "well", "like", "just",
    "is", "to", "of", "in", "on", "nope", "yep", "mhm", "wow", "cool", "nice", "thanks", "thank", "sorry", "what", "one", "now",
];

const VERBS: &[&str] = &[
    "open", "close", "go", "search", "google", "find", "look", "click", "press", "type", "write", "send", "play", "pause", "stop",
    "show", "turn", "scroll", "switch", "start", "launch", "run", "take", "make", "create", "save", "delete", "copy", "paste", "move",
    "download", "upload", "read", "check", "set", "change", "mute", "unmute", "add", "remove", "reply", "compose", "email", "message",
    "book", "order", "buy", "tell", "explain", "summarize", "summarise", "translate", "put", "select", "minimize", "maximize",
    "restart", "install", "navigate", "visit", "watch", "listen", "record", "zoom", "refresh", "reload", "fill", "sign", "log",
    "rename", "sort", "help", "bring", "get", "lower", "raise", "increase", "decrease", "skip", "next", "previous", "back", "forward",
    "draft", "schedule", "remind", "note", "list", "count", "calculate", "compare", "organize", "clean", "empty", "share", "print",
];

const ASKS: &[&str] = &["can", "could", "would", "will", "please", "what", "what's", "whats", "how", "why", "when", "where", "who", "which", "is", "are", "do", "does", "i", "let's", "lets"];

/// Decide whether a finished voice phrase is a request for Glide.
fn heard(text: &str, conf: f32, pending: bool, busy: bool) -> Option<String> {
    heard_with_mode(text, conf, pending, busy, VoiceMode::AlwaysOn, false)
}

fn heard_with_mode(text: &str, conf: f32, pending: bool, busy: bool, mode: VoiceMode, hot_follow_up: bool) -> Option<String> {
    let mut orig = text.trim();
    let mut l = orig.to_lowercase();
    // "hey glide, open firefox": a wake phrase makes the rest a request
    let mut addressed = false;
    for w in ["hey glide", "ok glide", "okay glide", "glide"] {
        if l.starts_with(w) && orig.is_char_boundary(w.len()) {
            orig = orig[w.len()..].trim_start_matches([',', ' ']);
            l = orig.to_lowercase();
            addressed = true;
            break;
        }
    }
    let l = l;
    let orig = orig.to_string();
    let words: Vec<&str> = l.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    if pending && yes_no(&l).is_some() {
        return Some(l);
    }
    if ["stop", "stop it", "cancel", "never mind", "nevermind", "abort", "quit it", "stop stop"].contains(&l.as_str()) {
        return Some(l);
    }
    // "stop drawing", "okay stop", "glide stop now", "that's enough": always a stop
    if is_stop_phrase(&l) {
        return Some("stop".into());
    }
    if mode == VoiceMode::PushToTalk {
        // user explicitly held push-to-talk: accept any clear non-empty utterance
        return if conf >= 0.4 { Some(orig) } else { None };
    }
    if mode == VoiceMode::WakeWord && !addressed && !hot_follow_up && !pending {
        return None;
    }
    if !busy && crate::local::small_talk(&l).is_some() && conf >= 0.5 {
        return Some(orig);
    }
    if words.len() < 2 || words.iter().all(|w| FILLER.contains(w)) {
        return None;
    }
    if conf < 0.55 || (words.len() <= 3 && conf < 0.7) {
        return None;
    }
    if addressed || hot_follow_up {
        return Some(orig);
    }
    let verb = words.iter().take(5).any(|w| VERBS.contains(w));
    let ask = words.first().map(|w| ASKS.contains(w)).unwrap_or(false) && words.len() >= 3;
    if busy {
        // live mode: while it works, any clear sentence is a correction or the next task
        const LEAD: [&str; 10] = ["no", "wait", "actually", "instead", "use", "try", "also", "then", "not", "make"];
        // or spoken to Glide: a request ("can you", "please", "hey glide") rather than narration it overheard
        const ASK: [&str; 8] = ["please", "glide", "hey", "can", "could", "don't", "dont", "go"];
        let asked = words.iter().take(3).any(|w| ASK.contains(w));
        if words.first().map(|w| LEAD.contains(w)).unwrap_or(false) || verb || (asked && words.len() >= 2 && conf >= 0.6) {
            return Some(orig);
        }
        return None;
    }
    if verb || ask {
        return Some(orig);
    }
    // any other clear sentence: the decision model tells a request from background talk
    if words.len() >= 4 && conf >= 0.9 {
        return Some(orig);
    }
    None
}

/// A short utterance that tells Glide to stop, however it's worded.
fn is_stop_phrase(l: &str) -> bool {
    let words: Vec<&str> = l.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    if words.is_empty() || words.len() > 5 {
        return false;
    }
    const STOP: [&str; 6] = ["stop", "cancel", "abort", "halt", "enough", "freeze"];
    const LEAD: [&str; 12] = ["okay", "ok", "glide", "hey", "please", "just", "now", "that's", "thats", "so", "alright", "no"];
    // the stop word comes first, after at most two fillers ("okay glide stop")
    let first = words.iter().position(|w| !LEAD.contains(w)).unwrap_or(words.len());
    first < words.len() && first <= 2 && STOP.contains(&words[first])
}

/// Is this a correction to the running task rather than a new task?
fn is_steering(l: &str) -> bool {
    const LEAD: [&str; 16] = ["no ", "no,", "not ", "wait", "actually", "instead", "but ", "use ", "make it", "the other", "try ", "go back", "also ", "and ", "with ", "then "];
    let words = l.split_whitespace().count();
    LEAD.iter().any(|p| l.starts_with(p)) || words <= 3
}

fn yes_no(l: &str) -> Option<bool> {
    let l = l.trim();
    const YES: [&str; 14] = ["yes", "yeah", "yep", "yup", "sure", "ok", "okay", "go ahead", "do it", "allow", "confirm", "yes please", "go", "send it"];
    const NO: [&str; 10] = ["no", "nope", "don't", "do not", "skip", "cancel", "no thanks", "not now", "deny", "nah"];
    if YES.contains(&l) || l.starts_with("yes ") {
        return Some(true);
    }
    if NO.contains(&l) || l.starts_with("no ") {
        return Some(false);
    }
    None
}

/// Is `heard` most likely our own speech picked up by the mic?
fn echo(heard: &str, spoken: &str) -> bool {
    let sp: std::collections::HashSet<String> = spoken.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
    let words: Vec<String> = heard.to_lowercase().split_whitespace().map(String::from).collect();
    if words.is_empty() || sp.is_empty() {
        return false;
    }
    let hit = words.iter().filter(|w| sp.contains(w.trim_matches(|c: char| !c.is_alphanumeric()))).count();
    // short phrases must match completely ("close firefox" after "Opening Firefox" is a real request);
    // longer ones when most of the words, or a long run of them, came from what Glide said
    if words.len() <= 2 {
        return hit == words.len();
    }
    hit as f32 / words.len() as f32 >= 0.6 || (words.len() >= 6 && hit >= 4)
}

pub static LAST_FOREIGN: Mutex<Option<crate::wm::Win>> = Mutex::new(None);

fn start_watchers(sh: Arc<Shared>, ctx: egui::Context, bg: Sender<Bg>) {
    // global hotkey events
    {
        let ctx = ctx.clone();
        let bg = bg.clone();
        std::thread::spawn(move || {
            let rx = global_hotkey::GlobalHotKeyEvent::receiver();
            while let Ok(e) = rx.recv() {
                if e.state == global_hotkey::HotKeyState::Pressed {
                    let _ = bg.send(Bg::Hotkey);
                    ctx.request_repaint();
                }
            }
        });
    }
    // remember the last window that wasn't ours
    std::thread::spawn(|| loop {
        if let Some(w) = crate::wm::active() {
            if w.pid != crate::wm::own_pid() {
                *LAST_FOREIGN.lock().unwrap() = Some(w);
            }
        }
        std::thread::sleep(Duration::from_millis(400));
    });
    // Esc twice = stop; real user input while working = pause
    {
        let sh = sh.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last_esc = 0u64;
            let mut last_pos: Option<(f64, f64)> = None;
            let r = rdev::listen(move |ev| {
                let now = crate::input::now_ms();
                let injected = now.saturating_sub(crate::input::LAST_INJECT_MS.load(Ordering::Relaxed)) < 400;
                let ours = PANEL_FOCUSED.load(Ordering::Relaxed) || PANEL_HOVERED.load(Ordering::Relaxed);
                let mut user = false;
                match ev.event_type {
                    rdev::EventType::KeyPress(k) if !injected && matches_ptt_key(k) => {
                        PTT_HELD.store(true, Ordering::Relaxed);
                        ctx.request_repaint();
                    }
                    rdev::EventType::KeyRelease(k) if matches_ptt_key(k) => {
                        PTT_HELD.store(false, Ordering::Relaxed);
                        ctx.request_repaint();
                    }
                    rdev::EventType::KeyPress(rdev::Key::Escape) if !injected => {
                        if now - last_esc < 1000 {
                            sh.stop.store(true, Ordering::SeqCst);
                            *sh.ok_answer.lock().unwrap() = Some(false);
                            ctx.request_repaint();
                            last_esc = 0;
                        } else {
                            last_esc = now;
                        }
                        user = true;
                    }
                    // moving the mouse or scrolling never pauses Glide; a real click or key press does
                    rdev::EventType::KeyPress(_) | rdev::EventType::ButtonPress(_) => user = !injected,
                    rdev::EventType::MouseMove { x, y } => last_pos = Some((x, y)),
                    _ => {}
                }
                let _ = last_pos;
                if user && PAUSE_ON_USER.load(Ordering::Relaxed) && !ours && sh.busy.load(Ordering::Relaxed) && sh.pending_ok.lock().unwrap().is_none() {
                    sh.last_user_input_ms.store(now, Ordering::Relaxed);
                    sh.paused.store(true, Ordering::Relaxed);
                }
            });
            if let Err(e) = r {
                crate::log::warn(&format!("keyboard/mouse watcher unavailable ({e:?}); use the Stop button"));
            }
        });
    }
}

fn matches_ptt_key(k: rdev::Key) -> bool {
    let want = PTT_KEY.lock().unwrap().trim().to_lowercase();
    match want.as_str() {
        "f8" => k == rdev::Key::F8,
        "f9" | "" => k == rdev::Key::F9,
        "f10" => k == rdev::Key::F10,
        "f12" => k == rdev::Key::F12,
        "alt_r" | "right_alt" | "altgr" => k == rdev::Key::AltGr,
        "ctrl_r" | "right_ctrl" | "control_r" => k == rdev::Key::ControlRight,
        "scroll_lock" | "scrolllock" => k == rdev::Key::ScrollLock,
        "pause" => k == rdev::Key::Pause,
        "insert" => k == rdev::Key::Insert,
        _ => false,
    }
}

/// Colours for one theme. Themes change colours only, never the layout.
pub struct Pal {
    pub name: &'static str,
    pub label: &'static str,
    pub dark: bool,
    pub text: Color32,
    pub muted: Color32,
    pub border: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub field: Color32,
    pub accent: Color32,
    pub teal: Color32,
    /// glass fill (with a compositor) and the solid fill without one
    pub fill: Color32,
    pub solid: Color32,
    /// the frosted tint toward the bottom of a shape
    pub tint_bot: Color32,
    pub rim: Color32,
    pub rim_w: f32,
    pub rim_in: Color32,
    pub shadow: Color32,
    pub cloud_top: Color32,
    pub cloud_bot: Color32,
    /// base colour for faint fills (chips, the Voice/Type track)
    pub wash: Color32,
}

const fn c(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub static PALS: [Pal; 4] = [
    Pal {
        name: "glide",
        label: "Glide dark",
        dark: true,
        text: c(238, 240, 252),
        muted: c(150, 156, 188),
        border: c(56, 60, 94),
        surface: c(30, 32, 54),
        surface2: c(43, 46, 78),
        field: c(21, 23, 40),
        accent: c(128, 112, 255),
        teal: c(34, 211, 238),
        fill: Color32::from_rgba_premultiplied(16, 17, 31, 234),
        solid: c(18, 19, 34),
        tint_bot: Color32::from_rgba_premultiplied(14, 10, 34, 46),
        rim: Color32::from_rgba_premultiplied(52, 50, 84, 84),
        rim_w: 1.0,
        rim_in: Color32::from_rgba_premultiplied(10, 10, 14, 14),
        shadow: Color32::from_rgba_premultiplied(0, 0, 0, 110),
        cloud_top: c(124, 92, 255),
        cloud_bot: c(34, 200, 238),
        wash: c(255, 255, 255),
    },
    Pal {
        name: "daylight",
        label: "Daylight",
        dark: false,
        text: c(24, 26, 44),
        muted: c(100, 106, 132),
        border: c(216, 220, 236),
        surface: c(255, 255, 255),
        surface2: c(236, 238, 250),
        field: c(240, 241, 250),
        accent: c(98, 84, 240),
        teal: c(18, 176, 206),
        fill: Color32::from_rgba_premultiplied(247, 247, 252, 244),
        solid: c(250, 250, 255),
        tint_bot: Color32::from_rgba_premultiplied(150, 150, 190, 60),
        rim: Color32::from_rgba_premultiplied(180, 182, 210, 220),
        rim_w: 1.0,
        rim_in: Color32::from_rgba_premultiplied(212, 212, 212, 212),
        shadow: Color32::from_rgba_premultiplied(8, 8, 24, 44),
        cloud_top: c(124, 92, 255),
        cloud_bot: c(34, 200, 238),
        wash: c(60, 60, 130),
    },
    Pal {
        name: "pastel",
        label: "Pastel",
        dark: false,
        text: c(46, 36, 62),
        muted: c(122, 108, 140),
        border: c(228, 214, 236),
        surface: c(255, 251, 253),
        surface2: c(244, 234, 246),
        field: c(246, 238, 248),
        accent: c(150, 96, 226),
        teal: c(236, 128, 168),
        fill: Color32::from_rgba_premultiplied(240, 232, 235, 240),
        solid: c(255, 247, 250),
        tint_bot: Color32::from_rgba_premultiplied(208, 196, 220, 88),
        rim: Color32::from_rgba_premultiplied(209, 191, 213, 230),
        rim_w: 1.0,
        rim_in: Color32::from_rgba_premultiplied(200, 200, 200, 200),
        shadow: Color32::from_rgba_premultiplied(19, 11, 22, 40),
        cloud_top: c(184, 140, 250),
        cloud_bot: c(244, 140, 186),
        wash: c(130, 90, 170),
    },
    Pal {
        name: "contrast",
        label: "High contrast",
        dark: false,
        text: c(0, 0, 0),
        muted: c(48, 48, 58),
        border: c(0, 0, 0),
        surface: c(255, 255, 255),
        surface2: c(232, 232, 238),
        field: c(255, 255, 255),
        accent: c(60, 30, 200),
        teal: c(0, 118, 140),
        fill: c(255, 255, 255),
        solid: c(255, 255, 255),
        tint_bot: Color32::TRANSPARENT,
        rim: c(0, 0, 0),
        rim_w: 2.0,
        rim_in: Color32::TRANSPARENT,
        shadow: Color32::from_rgba_premultiplied(0, 0, 0, 60),
        cloud_top: c(70, 40, 210),
        cloud_bot: c(0, 110, 160),
        wash: c(0, 0, 0),
    },
];

pub static THEME: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn pal() -> &'static Pal {
    &PALS[THEME.load(Ordering::Relaxed).min(PALS.len() - 1)]
}

/// Pick the theme by its name (unknown names fall back to Glide dark).
pub fn set_theme(name: &str) {
    // names used before Glide 0.4
    let name = match name {
        "cloud" => "daylight",
        "midnight" => "glide",
        n => n,
    };
    let i = PALS.iter().position(|p| p.name == name).unwrap_or(0);
    THEME.store(i, Ordering::Relaxed);
}

impl Pal {
    /// A faint fill of the theme's wash colour.
    fn tint(&self, a: u8) -> Color32 {
        Color32::from_rgba_unmultiplied(self.wash.r(), self.wash.g(), self.wash.b(), if self.name == "contrast" { a.saturating_mul(2) } else { a })
    }
}

const RED: Color32 = Color32::from_rgb(222, 72, 72);
const WARN: Color32 = Color32::from_rgb(214, 140, 30);
const GREEN: Color32 = Color32::from_rgb(34, 170, 110);

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn style(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, TextStyle};
    let mut v = if pal().dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = pal().surface;
    v.extreme_bg_color = pal().field;
    v.faint_bg_color = pal().surface2;
    v.override_text_color = Some(pal().text);
    v.hyperlink_color = pal().accent;
    v.selection.bg_fill = pal().accent.gamma_multiply(0.35);
    v.selection.stroke = egui::Stroke::new(1.0, pal().accent);
    v.window_corner_radius = 14.into();
    v.menu_corner_radius = 10.into();
    v.window_stroke = egui::Stroke::new(1.0, pal().border);
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(30) };
    let r: egui::CornerRadius = 9.into();
    v.widgets.noninteractive.bg_fill = pal().surface;
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, pal().border);
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, pal().text);
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.inactive.bg_fill = pal().surface2;
    v.widgets.inactive.weak_bg_fill = pal().surface2;
    v.widgets.inactive.bg_stroke = egui::Stroke::NONE;
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, pal().text);
    v.widgets.inactive.corner_radius = r;
    v.widgets.hovered.bg_fill = lerp_c(pal().surface2, pal().accent, 0.12);
    v.widgets.hovered.weak_bg_fill = lerp_c(pal().surface2, pal().accent, 0.12);
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, pal().accent.gamma_multiply(0.5));
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, pal().text);
    v.widgets.hovered.corner_radius = r;
    v.widgets.active.bg_fill = pal().accent;
    v.widgets.active.weak_bg_fill = pal().accent;
    v.widgets.active.fg_stroke = egui::Stroke::new(1.0, pal().text);
    v.widgets.active.corner_radius = r;
    v.widgets.open.corner_radius = r;
    v.widgets.open.weak_bg_fill = pal().surface2;
    // strong text would otherwise take the pressed-button white and vanish
    v.override_text_color = None;
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, pal().text);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(16.5, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.window_margin = egui::Margin::same(14);
        s.spacing.combo_width = 200.0;
    });
}

/// Small line icons for the Settings navigation.
fn paint_tab_icon(p: &egui::Painter, c: egui::Pos2, tab: Tab, col: Color32) {
    let st = egui::Stroke::new(1.5, col);
    match tab {
        Tab::Overview => {
            for (dx, dy) in [(-3.5, -3.5), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
                p.rect_stroke(egui::Rect::from_center_size(c + egui::vec2(dx, dy), egui::vec2(5.0, 5.0)), 1.2, st, egui::StrokeKind::Inside);
            }
        }
        Tab::Models => {
            p.circle_stroke(c, 6.5, st);
            p.circle_filled(c, 2.2, col);
        }
        Tab::Keys => {
            p.circle_stroke(c + egui::vec2(-3.0, 0.0), 3.5, st);
            p.line_segment([c + egui::vec2(0.5, 0.0), c + egui::vec2(7.0, 0.0)], st);
            p.line_segment([c + egui::vec2(5.0, 0.0), c + egui::vec2(5.0, 3.0)], st);
        }
        Tab::Voice => {
            p.rect_stroke(egui::Rect::from_center_size(c + egui::vec2(0.0, -2.0), egui::vec2(5.0, 8.5)), 2.5, st, egui::StrokeKind::Inside);
            let arc: Vec<egui::Pos2> = (0..=8)
                .map(|k| {
                    let a = std::f32::consts::PI * k as f32 / 8.0;
                    c + egui::vec2(-a.cos() * 5.0, a.sin() * 5.0)
                })
                .collect();
            p.add(egui::Shape::line(arc, st));
            p.line_segment([c + egui::vec2(0.0, 5.0), c + egui::vec2(0.0, 7.0)], st);
        }
        Tab::Memory => {
            p.circle_stroke(c + egui::vec2(-2.0, -1.0), 4.5, st);
            p.circle_stroke(c + egui::vec2(2.5, 1.5), 4.0, st);
        }
        Tab::Behavior => {
            for (dy, x) in [(-3.5, 2.5), (3.5, -2.5)] {
                p.line_segment([c + egui::vec2(-7.0, dy), c + egui::vec2(7.0, dy)], st);
                p.circle_filled(c + egui::vec2(x, dy), 2.4, col);
            }
        }
        Tab::Theme => {
            p.circle_stroke(c, 6.5, st);
            let half: Vec<egui::Pos2> = std::iter::once(c)
                .chain((0..=10).map(|k| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * k as f32 / 10.0;
                    c + egui::vec2(a.cos() * 6.5, a.sin() * 6.5)
                }))
                .collect();
            p.add(egui::Shape::convex_polygon(half, col, egui::Stroke::NONE));
        }
        Tab::Usage => {
            for (i, h) in [5.0, 9.0, 13.0].iter().enumerate() {
                let x = c.x - 5.0 + i as f32 * 5.0;
                p.rect_filled(egui::Rect::from_min_max(egui::pos2(x - 1.5, c.y + 6.5 - h), egui::pos2(x + 1.5, c.y + 6.5)), 1.0, col);
            }
        }
    }
}

/// One line of the setup checklist: a state mark, a title and detail, and an
/// optional button on the right. `ok`: Some(true) done, Some(false) needs you,
/// None in progress. Returns true when the button was pressed.
fn status_row(ui: &mut egui::Ui, ok: Option<bool>, title: &str, detail: &str, button: &str) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(24.0, 34.0), egui::Sense::hover());
        let p = ui.painter();
        let c = r.center();
        match ok {
            Some(true) => {
                p.circle_filled(c, 9.0, GREEN.gamma_multiply(0.18));
                let st = egui::Stroke::new(1.8, GREEN);
                p.line_segment([c + egui::vec2(-4.0, 0.3), c + egui::vec2(-1.2, 3.2)], st);
                p.line_segment([c + egui::vec2(-1.2, 3.2), c + egui::vec2(4.2, -3.2)], st);
            }
            Some(false) => {
                p.circle_filled(c, 9.0, WARN.gamma_multiply(0.18));
                p.rect_filled(egui::Rect::from_center_size(c + egui::vec2(0.0, -1.5), egui::vec2(2.2, 6.5)), 1.0, WARN);
                p.circle_filled(c + egui::vec2(0.0, 4.0), 1.3, WARN);
            }
            None => {
                let t = ui.input(|i| i.time) as f32;
                p.circle_stroke(c, 7.0, egui::Stroke::new(1.5, pal().accent.gamma_multiply(0.3)));
                let pts: Vec<egui::Pos2> = (0..=10).map(|k| c + egui::vec2((t * 6.0 + k as f32 * 0.22).cos(), (t * 6.0 + k as f32 * 0.22).sin()) * 7.0).collect();
                p.add(egui::Shape::line(pts, egui::Stroke::new(1.8, pal().accent)));
            }
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add_space(1.0);
            ui.label(RichText::new(title).strong().color(pal().text));
            ui.add(egui::Label::new(RichText::new(detail).size(12.5).color(pal().muted)).truncate());
        });
        if !button.is_empty() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(button).clicked() {
                    clicked = true;
                }
            });
        }
    });
    clicked
}

/// "ctrl+space" -> "Ctrl+Space".
fn pretty_key(k: &str) -> String {
    k.split('+').map(|p| capitalize(p.trim())).collect::<Vec<_>>().join("+")
}

/// A key name drawn like a key on a keyboard.
fn keycap(ui: &mut egui::Ui, k: &str) {
    egui::Frame::new().fill(pal().tint(18)).stroke(egui::Stroke::new(1.0, pal().border)).corner_radius(6.0).inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| {
        ui.label(RichText::new(k).size(12.5).monospace().color(pal().text));
    });
}

/// A titled card used in settings.
fn card(ui: &mut egui::Ui, title: &str, hint: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(pal().surface.gamma_multiply(if pal().dark { 0.9 } else { 0.85 })).stroke(egui::Stroke::new(1.0, pal().border)).corner_radius(12.0).inner_margin(14.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title.to_uppercase()).size(11.5).strong().color(pal().muted));
        if !hint.is_empty() {
            ui.label(RichText::new(hint).color(pal().muted).small());
        }
        ui.add_space(4.0);
        add(ui);
    });
    ui.add_space(10.0);
}

impl eframe::App for GlideApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pump();
        if self.live.is_none() && self.live_retry_at.is_some_and(|t| Instant::now() >= t) && !self.sh.busy.load(Ordering::SeqCst) {
            self.live_retry_at = None;
            crate::log::info("live: reconnecting");
            self.set_live(true);
        }
        PANEL_FOCUSED.store(ctx.input(|i| i.focused), Ordering::Relaxed);
        PANEL_HOVERED.store(ctx.input(|i| i.pointer.has_pointer()), Ordering::Relaxed);
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::V)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        // mic level history for the voice bars
        let lv = if let Some(l) = &self.live {
            l.level.load(Ordering::Relaxed) as f32 / 1000.0
        } else if self.mic_on {
            self.listener.as_ref().map(|l| l.level.load(Ordering::Relaxed) as f32 / 1000.0).unwrap_or(0.0)
        } else {
            0.0
        };
        self.levels.push_back(lv);
        while self.levels.len() > 40 {
            self.levels.pop_front();
        }
        let form = self.form();
        let card = if form != Form::Settings { self.card() } else { None };
        let card_h = card.as_ref().map(|c| c.height()).unwrap_or(0.0);
        let card_w = card.as_ref().map(|c| c.width()).unwrap_or(HUD.x);
        // targets: the cloud's opacity, the main shape (size and how far down), the card and the step list
        let (cloud_t, main_t, main_y_t) = match form {
            Form::Cloud => (0.0, ISLAND, 0.0),
            Form::Chip => (0.0, egui::vec2(self.chip_width(&ctx), CHIP_H), 0.0),
            Form::Hud => (0.0, egui::vec2(self.work_width(&ctx), ISLAND_WORK_H), 0.0),
            Form::Input | Form::Details => (0.0, HUD, 0.0),
            Form::Settings => (0.0, SETTINGS, 0.0),
        };
        let panel_t = match form {
            Form::Details => PANEL_H,
            Form::Input => self.suggest_h(),
            _ => 0.0,
        };
        let glass = GLASS.load(Ordering::Relaxed);
        let anim = |id: &str, v: f32, t: f32| if glass { ctx.animate_value_with_time(egui::Id::new(id), v, t) } else { v };
        let acl = anim("a-cloud", cloud_t, 0.10);
        let aw = anim("a-w", main_t.x, 0.11);
        let ah = anim("a-h", main_t.y, 0.11);
        let ay = anim("a-y", main_y_t, 0.11);
        let ac = anim("a-card", if card.is_some() { 1.0 } else { 0.0 }, 0.11);
        let ach = anim("a-card-h", if card_h > 0.0 { card_h } else { self.last_card_h }, 0.11);
        let acw = anim("a-card-w", card_w, 0.11);
        if card_h > 0.0 {
            self.last_card_h = card_h;
        }
        let ap = anim("a-panel", panel_t, 0.12);
        let size_of = |cl: f32, w: f32, h: f32, y: f32, c: f32, cw: f32, chh: f32, pn: f32| {
            let mut sw = w.max(if cl > 0.01 { CLOUD.x } else { 0.0 });
            let mut shh = if cl > 0.01 { CLOUD.y } else { 0.0 };
            shh = shh.max(y + h);
            let mut below = y + h;
            if c > 0.01 {
                below += GAP + chh * c;
                sw = sw.max(cw);
            }
            if pn > 0.5 {
                below += GAP + pn;
                sw = sw.max(HUD.x);
            }
            egui::vec2(sw.max(CLOUD.x), shh.max(below).max(CLOUD.y * 0.5))
        };
        let menu_open = self.menu_seen + 3 >= ctx.cumulative_pass_nr() && self.menu_seen > 0;
        let target = size_of(cloud_t, main_t.x, main_t.y, main_y_t, if card.is_some() { 1.0 } else { 0.0 }, card_w, card_h, panel_t);
        let target = if menu_open { target.max(egui::vec2(260.0, CLOUD.y + 200.0)) } else { target };
        let now = size_of(acl, aw, ah, ay, ac, acw, ach, ap);
        // the window grows at once and shrinks only after the shape has
        let want = egui::vec2(
            if now.x > target.x + 0.5 { self.applied.x.max(now.x) } else { target.x },
            if now.y > target.y + 0.5 { self.applied.y.max(now.y) } else { target.y },
        );
        self.fit_window(&ctx, want);
        let settled = (aw - main_t.x).abs() < 1.0 && (ah - main_t.y).abs() < 1.0 && (ay - main_y_t).abs() < 1.0 && (ap - panel_t).abs() < 1.0 && (ac - if card.is_some() { 1.0 } else { 0.0 }).abs() < 0.03;
        let m = margin();
        let t = ctx.input(|i| i.time) as f32;
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::same(m as i8))).show(ui, |ui| {
            let area = ui.max_rect();
            let cx = area.center().x;
            let top = area.top();
            let p = ui.painter().clone();
            // ---- the cloud
            if acl > 0.01 {
                let cc = egui::pos2(cx, top + CLOUD.y / 2.0);
                paint_cloud(&p, cc, 1.12, acl, t, lv, self.mic_on, self.tts.speaking.load(Ordering::Relaxed), !self.mic_on && self.mic_error.is_some() && !self.dl_running);
            }
            // ---- the main shape
            let body = egui::Rect::from_min_size(egui::pos2(cx - aw / 2.0, top + ay), egui::vec2(aw, ah));
            let island = matches!(form, Form::Cloud | Form::Chip | Form::Hud) && ah <= ISLAND_WORK_H + 0.5;
            let card_warn = matches!(card, Some(Card::Approve(_)) | Some(Card::Waiting(_)));
            if island {
                paint_island(&p, body, t, self.sh.busy.load(Ordering::SeqCst), card_warn);
                if settled && form != Form::Hud {
                    self.island_menu(ui, body);
                }
            } else if ah > 1.0 {
                let radius = if ah <= HUD.y + 1.0 { (ah / 2.0).min(if form == Form::Chip { ah / 2.0 } else { 24.0 }) } else { 22.0 };
                paint_body(&p, body, radius);
            }
            // ---- the card under the task bar or island
            let card_r = egui::Rect::from_min_size(egui::pos2(cx - acw / 2.0, top + main_t.y + GAP), egui::vec2(acw, ach * ac));
            if ac > 0.02 && ach > 1.0 {
                if matches!(card, Some(Card::Reply(_))) {
                    let rad = 18.0_f32.min(card_r.height() / 2.0);
                    if glass {
                        let sh = egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(120) };
                        p.add(sh.as_shape(card_r, rad));
                    }
                    let fill = if glass { Color32::from_rgba_unmultiplied(11, 13, 21, 240) } else { Color32::from_rgb(11, 13, 21) };
                    p.rect_filled(card_r, rad, fill);
                    p.rect_stroke(card_r, rad, egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(140, 160, 255, 42)), egui::StrokeKind::Inside);
                } else {
                    let edge = if card_warn { Some(WARN) } else { None };
                    paint_glass(&p, card_r, 20.0_f32.min(card_r.height() / 2.0), edge);
                }
            }
            // ---- the step list
            let panel_top = top + main_t.y + GAP + if card.is_some() { card_h + GAP } else { 0.0 };
            let panel_r = egui::Rect::from_min_size(egui::pos2(cx - HUD.x / 2.0, panel_top), egui::vec2(HUD.x, ap));
            if ap > 1.0 {
                paint_body(&p, panel_r, 20.0_f32.min(ap / 2.0));
            }
            // Only pause painting content during large panel transitions (Settings/Details/Input);
            // NEVER blank out the live working/listening island!
            if !settled {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
                if matches!(form, Form::Settings | Form::Details | Form::Input) {
                    return;
                }
            }
            // Periodically reinforce always-on-top while busy so newly opened apps never hide the island
            if self.sh.busy.load(Ordering::Relaxed) && ctx.cumulative_pass_nr() % 45 == 0 {
                crate::wm::keep_above_own();
            }
            match form {
                Form::Cloud => {
                    self.idle_row(ui, body);
                    if let Some(c) = &card {
                        self.card_ui(ui, card_r, c);
                    }
                }
                Form::Chip => {
                    self.chip_row(ui, body);
                    if let Some(c) = &card {
                        self.card_ui(ui, card_r, c);
                    }
                }
                Form::Hud | Form::Input | Form::Details => {
                    if form == Form::Hud {
                        self.work_row(ui, body);
                    } else {
                        self.hud_row(ui, body, form);
                    }
                    if let Some(c) = &card {
                        self.card_ui(ui, card_r, c);
                    }
                    if form == Form::Details {
                        ui.scope_builder(egui::UiBuilder::new().max_rect(panel_r).layout(egui::Layout::top_down(egui::Align::Min)), |ui| self.chat_view(ui));
                    } else if form == Form::Input && ap > 1.0 {
                        self.suggest_view(ui, panel_r);
                    }
                }
                Form::Settings => {
                    let head = egui::Rect::from_min_size(body.min, egui::vec2(body.width(), 70.0));
                    self.settings_header(ui, head);
                    let rest = egui::Rect::from_min_max(egui::pos2(body.left(), head.bottom()), body.max);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(rest).layout(egui::Layout::top_down(egui::Align::Min)), |ui| self.settings_view(ui));
                }
            }
        });
        // keep the timers that shrink it back running
        if form == Form::Chip || form == Form::Cloud {
            ctx.request_repaint_after(Duration::from_millis(if self.mic_on { 40 } else { 120 }));
        }
        if self.sh.busy.load(Ordering::SeqCst) || self.mic_on || self.live.is_some() || self.dl_running || self.tts.speaking.load(Ordering::Relaxed) || form == Form::Cloud {
            let busy = self.sh.busy.load(Ordering::Relaxed);
            ctx.request_repaint_after(Duration::from_millis(if busy { 40 } else if form == Form::Cloud && !self.mic_on && self.live.is_none() { 150 } else { 80 }));
        }
    }

    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] {
        if GLASS.load(Ordering::Relaxed) {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            let c = pal().solid;
            [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, 1.0]
        }
    }
}


/// Read text from the system clipboard (falls back to the X11/Wayland primary selection).
pub fn clipboard_text() -> Option<String> {
    let mut cb = arboard::Clipboard::new().ok()?;
    if let Ok(t) = cb.get_text() {
        if !t.trim().is_empty() {
            return Some(t);
        }
    }
    #[cfg(target_os = "linux")]
    {
        use arboard::{GetExtLinux, LinuxClipboardKind};
        if let Ok(t) = cb.get().clipboard(LinuxClipboardKind::Primary).text() {
            if !t.trim().is_empty() {
                return Some(t);
            }
        }
    }
    None
}

/// Right-click menu with Paste for any text field.
fn paste_menu(r: &egui::Response, s: &mut String) {
    r.context_menu(|ui| {
        if ui.button("Paste").clicked() {
            if let Some(t) = clipboard_text() {
                s.push_str(t.trim_end_matches(['\n', '\r']));
            }
            ui.close();
        }
        if ui.button("Clear").clicked() {
            s.clear();
            ui.close();
        }
    });
}

/// Whether a task's `Done(msg)` text is a substantive reply worth showing in the
/// persistent Reply Card (as opposed to a short local command ack like "Opening Firefox").
fn is_card_worthy_done(m: &str) -> bool {
    let t = m.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("done") || t.eq_ignore_ascii_case("stopped") {
        return false;
    }
    let low = t.to_lowercase();
    let trivial_exact = [
        "copied", "pasted", "copied output", "updated output", "hid output",
        "reset output style", "audio replies on", "audio replies off (text only)",
        "starting gemini live session", "stopping gemini live session",
        "muted audio replies", "turned audio replies on",
        "muted", "unmuted", "screen locked", "stopped",
    ];
    if trivial_exact.contains(&low.as_str()) {
        return false;
    }
    let mechanical_prefix = [
        "opening ", "closing ", "minimizing ", "maximizing ", "switching ",
        "volume ", "brightness ", "pressing ", "scrolling ", "typing ",
        "clicking ", "muted ", "unmuted ",
    ];
    if mechanical_prefix.iter().any(|p| low.starts_with(p)) && t.len() < 48 {
        return false;
    }
    true
}

#[cfg(test)]
mod voice_tests {
    use super::*;
    #[test]
    fn stop_phrases_stop() {
        for t in ["stop drawing", "okay stop", "glide stop now", "that's enough", "cancel that", "stop stop it"] {
            assert!(is_stop_phrase(t), "{t}");
            assert_eq!(heard(t, 0.5, false, true).as_deref(), Some("stop"), "{t}");
        }
        for t in ["don't stop", "open the bus stop map in firefox please", "draw a stop sign", "keep going"] {
            assert!(!is_stop_phrase(t), "{t}");
        }
    }

    #[test]
    fn drops_junk_and_echo() {
        for j in ["them", "but", "nope", "lisa", "parameter", "watching", "uh huh"] {
            assert!(heard(j, 0.9, false, false).is_none(), "{j}");
        }
        // greetings get an answer
        assert!(heard("hello", 0.9, false, false).is_some());
        assert!(heard("good morning", 0.8, false, false).is_some());
        // longer unclear sentences go to the decision model, which drops background talk
        assert!(heard("the us ml cause the xml invoke name eagles phil", 0.6, false, false).is_none());
        assert!(heard("open firefox", 0.95, false, false).is_some());
        assert!(heard("can you check my email", 0.9, false, false).is_some());
        assert!(heard("hey glide play some music", 0.9, false, false).is_some());
        assert!(heard("open firefox", 0.4, false, false).is_none());
        assert!(heard("yes", 0.8, true, true).is_some());
        assert!(heard("stop", 0.8, false, true).is_some());
        assert!(heard("but", 0.9, false, true).is_none());
        assert!(heard("trying to dismiss the lock screen prompt", 0.9, false, true).is_none());
        // while working, a request spoken to it gets through
        assert!(heard("can you use chrome instead", 0.8, false, true).is_some());
        assert!(heard("please close that tab", 0.8, false, true).is_some());
        // Glide's own sentence coming back through the mic
        assert!(echo("your task just says hello what would you like me to know", "Hi! Your task just says \"hello\" — what would you like me to do?"));
        assert!(echo("the screen is still the lock screen asking for nine always password and i can't type or bypass password", "The screen is still the lock screen asking for Sam's password, and I can't type or bypass passwords."));
        assert!(!echo("open firefox", "Opening Files"));
        assert!(!echo("close firefox", "Opening Firefox"));
        assert!(echo("typing hello sam", "Typing \"hello Sam\""));
    }

    #[test]
    fn respects_wake_word_follow_up_and_ptt_modes() {
        // WakeWord ignores non-addressed speech when cold, accepts when addressed or in hot follow-up window
        assert!(heard_with_mode("open firefox", 0.95, false, false, VoiceMode::WakeWord, false).is_none());
        assert_eq!(heard_with_mode("hey glide open firefox", 0.95, false, false, VoiceMode::WakeWord, false).as_deref(), Some("open firefox"));
        assert_eq!(heard_with_mode("click the second one", 0.85, false, false, VoiceMode::WakeWord, true).as_deref(), Some("click the second one"));
        // PushToTalk accepts short explicit utterances
        assert_eq!(heard_with_mode("summarize", 0.75, false, false, VoiceMode::PushToTalk, false).as_deref(), Some("summarize"));
    }

    #[test]
    fn filters_trivial_done_from_reply_card() {
        assert!(!is_card_worthy_done("Done"));
        assert!(!is_card_worthy_done("Updated output"));
        assert!(!is_card_worthy_done("Audio replies off (text only)"));
        assert!(!is_card_worthy_done("Opening Firefox"));
        assert!(is_card_worthy_done("The Eiffel Tower is 330 meters tall."));
        assert!(is_card_worthy_done("I drew the house in Paint and saved it to Desktop."));
    }
}
