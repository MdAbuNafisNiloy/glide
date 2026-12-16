//! Screen capture (X11 / Windows GDI, Wayland via grim as a fallback),
//! downscaling, JPEG encoding and a cheap tile diff so unchanged screens are
//! never sent twice.

use crate::providers::ImageData;
use anyhow::{anyhow, Result};
use base64::Engine;

pub struct Frame {
    pub w: u32,
    pub h: u32,
    /// RGBA8
    pub rgba: Vec<u8>,
}

/// Called before a capture so Glide's own overlay can hide itself.
pub static HIDE_OVERLAY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn capture() -> Result<Frame> {
    let mut f = platform::capture()?;
    // Glide's own panel is never part of what the model sees: paint it over.
    for (x, y, w, h) in own_rects() {
        mask(&mut f, x, y, w, h);
    }
    Ok(f)
}

/// Where Glide's own windows are on screen right now (physical pixels).
pub fn own_rects() -> Vec<(i32, i32, i32, i32)> {
    let me = crate::wm::own_pid();
    crate::wm::list().into_iter().filter(|w| w.pid == me && w.rect.2 > 0 && w.rect.3 > 0).map(|w| w.rect).collect()
}

/// Fill a rectangle with the desktop-neutral grey the model is told to ignore.
pub fn mask(f: &mut Frame, x: i32, y: i32, w: i32, h: i32) {
    let x0 = x.max(0) as u32;
    let y0 = y.max(0) as u32;
    let x1 = ((x + w).max(0) as u32).min(f.w);
    let y1 = ((y + h).max(0) as u32).min(f.h);
    for yy in y0..y1 {
        let row = (yy * f.w) as usize * 4;
        for xx in x0..x1 {
            let i = row + xx as usize * 4;
            f.rgba[i] = 128;
            f.rgba[i + 1] = 128;
            f.rgba[i + 2] = 128;
            f.rgba[i + 3] = 255;
        }
    }
}

pub fn screen_size() -> (u32, u32) {
    platform::size().unwrap_or((1920, 1080))
}

pub fn is_wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").map(|v| v.eq_ignore_ascii_case("wayland")).unwrap_or(false)
        || (std::env::var("WAYLAND_DISPLAY").is_ok() && std::env::var("DISPLAY").is_err())
}

/// Downscale to at most `max_w` wide and encode as JPEG.
pub fn encode(frame: &Frame, max_w: u32, quality: u8) -> Result<(ImageData, f64)> {
    let img = image::RgbaImage::from_raw(frame.w, frame.h, frame.rgba.clone()).ok_or_else(|| anyhow!("bad frame"))?;
    let (tw, th, scale) = if frame.w > max_w {
        let s = max_w as f64 / frame.w as f64;
        (max_w, ((frame.h as f64) * s).round().max(1.0) as u32, s)
    } else {
        (frame.w, frame.h, 1.0)
    };
    let small = if scale < 1.0 { image::imageops::thumbnail(&img, tw, th) } else { img };
    let rgb = image::DynamicImage::ImageRgba8(small).to_rgb8();
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(20, 95));
    enc.encode(&rgb, tw, th, image::ExtendedColorType::Rgb8)?;
    Ok((ImageData { jpeg_b64: base64::engine::general_purpose::STANDARD.encode(&out), width: tw, height: th }, scale))
}

/// Crop a region (full-res coords), then encode.
pub fn encode_region(frame: &Frame, x: u32, y: u32, w: u32, h: u32, max_w: u32, quality: u8) -> Result<(ImageData, f64)> {
    let x = x.min(frame.w.saturating_sub(1));
    let y = y.min(frame.h.saturating_sub(1));
    let w = w.min(frame.w - x).max(1);
    let h = h.min(frame.h - y).max(1);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        let s = ((row * frame.w + x) * 4) as usize;
        rgba.extend_from_slice(&frame.rgba[s..s + (w * 4) as usize]);
    }
    encode(&Frame { w, h, rgba }, max_w, quality)
}

/// Encode a screenshot with crisp Set-of-Mark (SoM) numbered tags `[1]`, `[2]`...
/// overlaid on the in-memory image (never shown on the user's screen). When
/// `elems` is empty, overlays a subtle 4x4 labeled coordinate grid (`A1`..`D4`).
pub fn encode_som(frame: &Frame, elems: &[crate::a11y::Elem], max_w: u32, quality: u8) -> Result<(ImageData, f64)> {
    let mut f = Frame { w: frame.w, h: frame.h, rgba: frame.rgba.clone() };
    if elems.is_empty() {
        draw_grid(&mut f, 4, 4);
    } else {
        for e in elems.iter().take(65) {
            let x = e.x.max(0) as u32;
            let y = e.y.max(0) as u32;
            let w = e.w.max(1) as u32;
            let h = e.h.max(1) as u32;
            if x >= f.w || y >= f.h {
                continue;
            }
            let col = if e.focused { [34, 211, 238] } else { [124, 92, 255] };
            let bw = w.min(f.w - x);
            let bh = h.min(f.h - y);
            draw_rect_outline(&mut f, x, y, bw, bh, col);
            let tag = e.id.to_string();
            let tw = (tag.len() as u32) * 6 + 6;
            let th = 11u32;
            let tx = x.min(f.w.saturating_sub(tw));
            let ty = y.saturating_sub(th).min(f.h.saturating_sub(th));
            fill_rect(&mut f, tx, ty, tw, th, [20, 18, 42]);
            draw_rect_outline(&mut f, tx, ty, tw, th, col);
            draw_label(&mut f, tx + 3, ty + 2, &tag, [255, 255, 255]);
        }
    }
    encode(&f, max_w, quality)
}

/// Crop a region and draw a labeled 4x4 grid (`A1`..`D4`) on top for accurate visual grounding.
pub fn encode_region_grid(frame: &Frame, x: u32, y: u32, w: u32, h: u32, max_w: u32, quality: u8) -> Result<(ImageData, f64)> {
    let x = x.min(frame.w.saturating_sub(1));
    let y = y.min(frame.h.saturating_sub(1));
    let w = w.min(frame.w - x).max(1);
    let h = h.min(frame.h - y).max(1);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        let s = ((row * frame.w + x) * 4) as usize;
        rgba.extend_from_slice(&frame.rgba[s..s + (w * 4) as usize]);
    }
    let mut sub = Frame { w, h, rgba };
    draw_grid(&mut sub, 4, 4);
    encode(&sub, max_w, quality)
}

fn draw_grid(f: &mut Frame, cols: u32, rows: u32) {
    let col = [34, 211, 238];
    for c in 1..cols {
        let x = f.w * c / cols;
        for y in 0..f.h {
            if y % 3 != 0 {
                blend_px(f, x, y, col, 130);
            }
        }
    }
    for r in 1..rows {
        let y = f.h * r / rows;
        for x in 0..f.w {
            if x % 3 != 0 {
                blend_px(f, x, y, col, 130);
            }
        }
    }
    for r in 0..rows {
        for c in 0..cols {
            let label = format!("{}{}", (b'A' + r as u8) as char, c + 1);
            let cx = (f.w * c / cols) + 6;
            let cy = (f.h * r / rows) + 6;
            fill_rect(f, cx.saturating_sub(2), cy.saturating_sub(2), 18, 11, [16, 20, 36]);
            draw_label(f, cx, cy, &label, [34, 211, 238]);
        }
    }
}

fn blend_px(f: &mut Frame, x: u32, y: u32, rgb: [u8; 3], alpha: u8) {
    if x >= f.w || y >= f.h {
        return;
    }
    let i = ((y * f.w + x) * 4) as usize;
    let a = alpha as u16;
    let inv = 255 - a;
    f.rgba[i] = ((rgb[0] as u16 * a + f.rgba[i] as u16 * inv) / 255) as u8;
    f.rgba[i + 1] = ((rgb[1] as u16 * a + f.rgba[i + 1] as u16 * inv) / 255) as u8;
    f.rgba[i + 2] = ((rgb[2] as u16 * a + f.rgba[i + 2] as u16 * inv) / 255) as u8;
}

fn fill_rect(f: &mut Frame, x: u32, y: u32, w: u32, h: u32, rgb: [u8; 3]) {
    let x1 = (x + w).min(f.w);
    let y1 = (y + h).min(f.h);
    for yy in y..y1 {
        for xx in x..x1 {
            blend_px(f, xx, yy, rgb, 225);
        }
    }
}

fn draw_rect_outline(f: &mut Frame, x: u32, y: u32, w: u32, h: u32, rgb: [u8; 3]) {
    if w == 0 || h == 0 {
        return;
    }
    let x1 = (x + w - 1).min(f.w.saturating_sub(1));
    let y1 = (y + h - 1).min(f.h.saturating_sub(1));
    for xx in x..=x1 {
        blend_px(f, xx, y, rgb, 210);
        blend_px(f, xx, y1, rgb, 210);
    }
    for yy in y..=y1 {
        blend_px(f, x, yy, rgb, 210);
        blend_px(f, x1, yy, rgb, 210);
    }
}

/// Minimal 5x7 bitmap font for digits 0-9 and A-D (used in Set-of-Mark badges & 4x4 grid).
fn glyph(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        _ => [0; 7],
    }
}

fn draw_label(f: &mut Frame, mut x: u32, y: u32, text: &str, rgb: [u8; 3]) {
    for ch in text.chars() {
        let g = glyph(ch);
        for (ry, row) in g.iter().enumerate() {
            for rx in 0..5u32 {
                if (row >> (4 - rx)) & 1 != 0 {
                    blend_px(f, x + rx, y + ry as u32, rgb, 255);
                }
            }
        }
        x += 6;
    }
}

#[cfg(test)]
mod som_tests {
    use super::*;

    #[test]
    fn encodes_som_and_grid_safely() {
        let f = Frame { w: 160, h: 120, rgba: vec![40u8; 160 * 120 * 4] };
        let el = crate::a11y::Elem { id: 12, role: "button".into(), name: "Send".into(), value: String::new(), x: 10, y: 15, w: 60, h: 24, focused: false, handle: String::new() };
        let (img, _) = encode_som(&f, &[el], 160, 60).unwrap();
        assert!(!img.jpeg_b64.is_empty());
        let (grid, _) = encode_region_grid(&f, 0, 0, 160, 120, 160, 60).unwrap();
        assert!(!grid.jpeg_b64.is_empty());
    }
}

pub fn save_png(frame: &Frame, path: &std::path::Path) -> Result<()> {
    let img = image::RgbaImage::from_raw(frame.w, frame.h, frame.rgba.clone()).ok_or_else(|| anyhow!("bad frame"))?;
    img.save(path)?;
    Ok(())
}

/// Tile hashes of a frame: 48x48 px tiles, sampled every 3rd pixel.
pub struct Tiles {
    pub w: u32,
    pub h: u32,
    cols: u32,
    rows: u32,
    hashes: Vec<u64>,
}

const TILE: u32 = 48;

pub fn tiles(f: &Frame) -> Tiles {
    let cols = f.w.div_ceil(TILE);
    let rows = f.h.div_ceil(TILE);
    let mut hashes = vec![0xcbf29ce484222325u64; (cols * rows) as usize];
    for y in (0..f.h).step_by(3) {
        let r = y / TILE;
        let row = (y * f.w * 4) as usize;
        for x in (0..f.w).step_by(3) {
            let i = row + (x * 4) as usize;
            let px = u32::from_le_bytes([f.rgba[i], f.rgba[i + 1], f.rgba[i + 2], 0]) as u64;
            let t = (r * cols + x / TILE) as usize;
            let h = &mut hashes[t];
            *h ^= px;
            *h = h.wrapping_mul(0x100000001b3);
        }
    }
    Tiles { w: f.w, h: f.h, cols, rows, hashes }
}

/// Bounding box (x, y, w, h) of changed tiles, and the fraction of tiles changed.
/// None when nothing changed.
pub fn diff(a: &Tiles, b: &Tiles) -> Option<((u32, u32, u32, u32), f32)> {
    if a.w != b.w || a.h != b.h {
        return Some(((0, 0, b.w, b.h), 1.0));
    }
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    let mut n = 0;
    for r in 0..a.rows {
        for c in 0..a.cols {
            let i = (r * a.cols + c) as usize;
            if a.hashes[i] != b.hashes[i] {
                n += 1;
                x0 = x0.min(c);
                y0 = y0.min(r);
                x1 = x1.max(c);
                y1 = y1.max(r);
            }
        }
    }
    if n == 0 {
        return None;
    }
    let x = x0 * TILE;
    let y = y0 * TILE;
    let w = ((x1 + 1) * TILE).min(a.w) - x;
    let h = ((y1 + 1) * TILE).min(a.h) - y;
    Some(((x, y, w, h), n as f32 / (a.cols * a.rows) as f32))
}

/// Two screenshots are "calm" when at most a few tiles differ (a blinking
/// caret or Glide's own pointer is not the page still loading).
pub fn calm(a: &Tiles, b: &Tiles) -> bool {
    match diff(a, b) {
        None => true,
        Some((_, frac)) => frac * (b.cols * b.rows) as f32 <= 6.0,
    }
}

/// Wait until the screen stops changing, instead of sleeping a fixed time.
/// Returns the last frame (so the caller can reuse it) and whether anything
/// changed while waiting. Waits at least `min_ms`, at most `max_ms`.
pub fn settle(min_ms: u64, max_ms: u64, stopped: &dyn Fn() -> bool) -> (Option<Frame>, bool) {
    let t0 = std::time::Instant::now();
    let mut prev: Option<Tiles> = None;
    let mut changed = false;
    loop {
        let Ok(f) = capture() else {
            std::thread::sleep(std::time::Duration::from_millis(min_ms.min(max_ms)));
            return (None, false);
        };
        let t = tiles(&f);
        if let Some(p) = &prev {
            if calm(p, &t) {
                if t0.elapsed().as_millis() as u64 >= min_ms {
                    return (Some(f), changed);
                }
            } else {
                changed = true;
            }
        }
        if t0.elapsed().as_millis() as u64 >= max_ms || stopped() {
            return (Some(f), changed);
        }
        prev = Some(t);
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
}

#[cfg(test)]
mod settle_tests {
    use super::*;
    fn frame(w: u32, h: u32, fill: u8) -> Frame {
        Frame { w, h, rgba: vec![fill; (w * h * 4) as usize] }
    }
    #[test]
    fn calm_ignores_a_caret_but_not_a_page() {
        let a = frame(480, 480, 10);
        let mut caret = frame(480, 480, 10);
        for y in 100..118 {
            for x in 100..103 {
                let i = ((y * 480 + x) * 4) as usize;
                caret.rgba[i] = 250;
            }
        }
        assert!(calm(&tiles(&a), &tiles(&a)));
        assert!(calm(&tiles(&a), &tiles(&caret)));
        assert!(!calm(&tiles(&a), &tiles(&frame(480, 480, 200))));
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::Frame;
    use anyhow::{anyhow, Result};
    use std::sync::Mutex;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};
    use x11rb::rust_connection::RustConnection;

    static CONN: Mutex<Option<(RustConnection, usize)>> = Mutex::new(None);

    fn with_conn<R>(f: impl FnOnce(&RustConnection, usize) -> Result<R>) -> Result<R> {
        let mut g = CONN.lock().unwrap();
        if g.is_none() {
            *g = Some(x11rb::connect(None).map_err(|e| anyhow!("can't reach the X display: {e}"))?);
        }
        let (c, n) = g.as_ref().unwrap();
        let r = f(c, *n);
        if r.is_err() {
            *g = None; // reconnect next time
        }
        r
    }

    pub fn size() -> Result<(u32, u32)> {
        with_conn(|c, n| {
            let s = &c.setup().roots[n];
            Ok((s.width_in_pixels as u32, s.height_in_pixels as u32))
        })
    }

    pub fn capture() -> Result<Frame> {
        let r = with_conn(|c, n| {
            let s = &c.setup().roots[n];
            let (w, h) = (s.width_in_pixels, s.height_in_pixels);
            let reply = c.get_image(ImageFormat::Z_PIXMAP, s.root, 0, 0, w, h, !0)?.reply()?;
            let bpp = c.setup().pixmap_formats.iter().find(|f| f.depth == reply.depth).map(|f| f.bits_per_pixel).unwrap_or(32);
            if bpp != 32 {
                return Err(anyhow!("unsupported X pixel format ({bpp} bpp)"));
            }
            let mut rgba = reply.data;
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2); // BGRX -> RGBX
                px[3] = 255;
            }
            Ok(Frame { w: w as u32, h: h as u32, rgba })
        });
        match r {
            Ok(f) if !(super::is_wayland() && f.rgba.chunks(4).step_by(997).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)) => Ok(f),
            other => {
                // Wayland: XWayland can't see native windows. Try grim (wlroots) or gnome-screenshot.
                if super::is_wayland() {
                    if let Ok(f) = wayland_tool() {
                        return Ok(f);
                    }
                }
                other
            }
        }
    }

    fn wayland_tool() -> Result<Frame> {
        let tmp = std::env::temp_dir().join(format!("glide-shot-{}.png", std::process::id()));
        let ok = std::process::Command::new("grim").arg(&tmp).status().map(|s| s.success()).unwrap_or(false)
            || std::process::Command::new("gnome-screenshot").arg("-f").arg(&tmp).status().map(|s| s.success()).unwrap_or(false)
            || std::process::Command::new("spectacle").args(["-b", "-n", "-o"]).arg(&tmp).status().map(|s| s.success()).unwrap_or(false);
        if !ok {
            return Err(anyhow!("Wayland session: install grim, or log in with the Xorg session (Mint's default)"));
        }
        let img = image::open(&tmp)?.to_rgba8();
        let _ = std::fs::remove_file(&tmp);
        Ok(Frame { w: img.width(), h: img.height(), rgba: img.into_raw() })
    }
}

#[cfg(windows)]
mod platform {
    use super::Frame;
    use anyhow::{anyhow, Result};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    pub fn size() -> Result<(u32, u32)> {
        unsafe { Ok((GetSystemMetrics(SM_CXSCREEN) as u32, GetSystemMetrics(SM_CYSCREEN) as u32)) }
    }

    pub fn capture() -> Result<Frame> {
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w <= 0 || h <= 0 {
                return Err(anyhow!("no screen"));
            }
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            let ok = BitBlt(mem, 0, 0, w, h, Some(screen), 0, 0, SRCCOPY | CAPTUREBLT);
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h; // top-down
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            let lines = GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            ok.map_err(|e| anyhow!("screen capture failed: {e}"))?;
            if lines == 0 {
                return Err(anyhow!("screen capture returned no data"));
            }
            for px in buf.chunks_exact_mut(4) {
                px.swap(0, 2);
                px[3] = 255;
            }
            Ok(Frame { w: w as u32, h: h as u32, rgba: buf })
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::Frame;
    use anyhow::{anyhow, Result};
    pub fn size() -> Result<(u32, u32)> {
        Err(anyhow!("unsupported OS"))
    }
    pub fn capture() -> Result<Frame> {
        Err(anyhow!("unsupported OS"))
    }
}
