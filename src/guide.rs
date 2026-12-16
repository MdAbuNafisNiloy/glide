//! "Guide Me" visual coaching overlay: draws a lightweight, click-through
//! highlight ring & callout pill at (x, y) when Glide shows you where to click
//! instead of taking over your mouse.
//!
//! Uses the exact same shaped/layered small window approach as cursor.rs so
//! it never darkens the screen and all mouse clicks pass straight through.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static GX: AtomicI32 = AtomicI32::new(i32::MIN);
static GY: AtomicI32 = AtomicI32::new(i32::MIN);
static GR: AtomicI32 = AtomicI32::new(28);
static SHOW_UNTIL: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
static TEXT: Mutex<String> = Mutex::new(String::new());

fn now_ms() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Show a click-through guide ring & label at `(x, y)` for `secs` seconds.
pub fn show(text: &str, x: i32, y: i32, radius: i32, secs: u64) {
    if x < 0 || y < 0 {
        return;
    }
    *TEXT.lock().unwrap() = crate::plan::clip(text.trim(), 48);
    GX.store(x, Ordering::SeqCst);
    GY.store(y, Ordering::SeqCst);
    GR.store(radius.clamp(18, 60), Ordering::SeqCst);
    SHOW_UNTIL.store(now_ms() + secs.clamp(2, 20) * 1000, Ordering::SeqCst);
    start();
}

pub fn hide() {
    SHOW_UNTIL.store(0, Ordering::SeqCst);
}

fn visible() -> bool {
    now_ms() < SHOW_UNTIL.load(Ordering::Relaxed) && !crate::screen::HIDE_OVERLAY.load(Ordering::Relaxed)
}

fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("glide-guide".into()).spawn(|| {
        if let Err(e) = platform::run() {
            crate::log::warn(&format!("Guide overlay unavailable: {e}"));
        }
    });
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use anyhow::Result;
    use x11rb::connection::Connection;
    use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
    use x11rb::protocol::xproto::*;
    use x11rb::wrapper::ConnectionExt as _;

    const WIN_W: u16 = 280;
    const WIN_H: u16 = 130;
    const CYAN: u32 = 0x22D3EE;
    const BG: u32 = 0x121326;

    fn ring_rects(cx: i32, cy: i32, r_out: i32, thick: i32) -> Vec<Rectangle> {
        let mut rects = vec![];
        let r_in = (r_out - thick).max(1);
        for dy in -r_out..=r_out {
            let xo = ((r_out * r_out - dy * dy).max(0) as f64).sqrt().round() as i32;
            let xi = if dy.abs() < r_in { ((r_in * r_in - dy * dy).max(0) as f64).sqrt().round() as i32 } else { 0 };
            let y = (cy + dy) as i16;
            if xi > 0 {
                if xo > xi {
                    rects.push(Rectangle { x: (cx - xo) as i16, y, width: (xo - xi) as u16, height: 1 });
                    rects.push(Rectangle { x: (cx + xi) as i16, y, width: (xo - xi) as u16, height: 1 });
                }
            } else if xo > 0 {
                rects.push(Rectangle { x: (cx - xo) as i16, y, width: (xo * 2) as u16, height: 1 });
            }
        }
        rects
    }

    pub fn run() -> Result<()> {
        if crate::screen::is_wayland() && std::env::var_os("DISPLAY").is_none() {
            anyhow::bail!("no X display");
        }
        let (c, sn) = x11rb::connect(None)?;
        let screen = &c.setup().roots[sn];
        let win = c.generate_id()?;
        c.create_window(
            screen.root_depth,
            win,
            screen.root,
            -400,
            -400,
            WIN_W,
            WIN_H,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(BG).override_redirect(1).event_mask(EventMask::EXPOSURE),
        )?;
        c.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"Glide guide")?;
        // completely click-through
        c.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, &[])?;

        let gc_ring = c.generate_id()?;
        c.create_gc(gc_ring, win, &CreateGCAux::new().foreground(CYAN))?;
        let gc_bg = c.generate_id()?;
        c.create_gc(gc_bg, win, &CreateGCAux::new().foreground(BG))?;
        let gc_txt = c.generate_id()?;
        c.create_gc(gc_txt, win, &CreateGCAux::new().foreground(0xFFFFFF).background(BG))?;

        let mut mapped = false;
        let mut last_key = (i32::MIN, i32::MIN, 0i32, String::new());
        loop {
            while c.poll_for_event()?.is_some() {}
            if visible() {
                let (x, y, r) = (GX.load(Ordering::Relaxed), GY.load(Ordering::Relaxed), GR.load(Ordering::Relaxed));
                let txt = TEXT.lock().unwrap().clone();
                let cx = r + 6;
                let cy = r + 6;
                if !mapped || last_key != (x, y, r, txt.clone()) {
                    last_key = (x, y, r, txt.clone());
                    let mut shape = ring_rects(cx, cy, r, 4);
                    let pill_w = ((txt.len() as i32 * 7 + 20).clamp(60, WIN_W as i32 - 8)) as u16;
                    let pill_y = (cy + r + 8).min(WIN_H as i32 - 26) as i16;
                    if !txt.is_empty() {
                        shape.push(Rectangle { x: 4, y: pill_y, width: pill_w, height: 24 });
                    }
                    c.shape_rectangles(SO::SET, SK::BOUNDING, ClipOrdering::UNSORTED, win, 0, 0, &shape)?;
                    c.configure_window(win, &ConfigureWindowAux::new().x(x - cx).y(y - cy).stack_mode(StackMode::ABOVE))?;
                    if !mapped {
                        c.map_window(win)?;
                        mapped = true;
                    }
                    c.poly_fill_rectangle(win, gc_ring, &ring_rects(cx, cy, r, 4))?;
                    if !txt.is_empty() {
                        c.poly_fill_rectangle(win, gc_bg, &[Rectangle { x: 4, y: pill_y, width: pill_w, height: 24 }])?;
                        let bytes: Vec<u8> = txt.bytes().filter(|b| b.is_ascii()).take(36).collect();
                        c.image_text8(win, gc_txt, 12, pill_y + 16, &bytes)?;
                    }
                    c.flush()?;
                }
                std::thread::sleep(Duration::from_millis(60));
            } else {
                if mapped {
                    c.unmap_window(win)?;
                    c.flush()?;
                    mapped = false;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use anyhow::Result;
    use windows::core::w;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const WIN_W: i32 = 280;
    const WIN_H: i32 = 130;

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let key_bg = CreateSolidBrush(COLORREF(0));
            let full = RECT { left: 0, top: 0, right: WIN_W, bottom: WIN_H };
            let _ = FillRect(dc, &full, key_bg);
            let _ = DeleteObject(key_bg.into());
            let r = GR.load(Ordering::Relaxed);
            let cx = r + 6;
            let cy = r + 6;
            let bg = CreateSolidBrush(COLORREF(0x00261312));
            let cyan_pen = CreatePen(PS_SOLID, 4, COLORREF(0x00EED322));
            let null_brush = GetStockObject(HOLLOW_BRUSH);
            let old_p = SelectObject(dc, cyan_pen.into());
            let old_b = SelectObject(dc, null_brush);
            let _ = Ellipse(dc, cx - r, cy - r, cx + r, cy + r);
            SelectObject(dc, old_p);
            SelectObject(dc, old_b);
            let txt = TEXT.lock().unwrap().clone();
            if !txt.is_empty() {
                let pill = RECT { left: 4, top: cy + r + 8, right: WIN_W - 4, bottom: cy + r + 32 };
                let _ = FillRect(dc, &pill, bg);
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00FFFFFF));
                let wide: Vec<u16> = txt.encode_utf16().collect();
                let _ = TextOutW(dc, 12, cy + r + 12, &wide);
            }
            let _ = DeleteObject(bg.into());
            let _ = DeleteObject(cyan_pen.into());
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, w, l)
    }

    pub fn run() -> Result<()> {
        unsafe {
            let class = w!("GlideGuide");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
            let h = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                class,
                w!("Glide guide"),
                WS_POPUP,
                -400,
                -400,
                WIN_W,
                WIN_H,
                None,
                None,
                None,
                None,
            )?;
            // magenta-free black colorkey transparency
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 235, LWA_COLORKEY | LWA_ALPHA);
            let _ = SetWindowDisplayAffinity(h, WINDOW_DISPLAY_AFFINITY(0x11));
            let mut shown = false;
            loop {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if visible() {
                    let (x, y, r) = (GX.load(Ordering::Relaxed), GY.load(Ordering::Relaxed), GR.load(Ordering::Relaxed));
                    let cx = r + 6;
                    let cy = r + 6;
                    let _ = SetWindowPos(h, Some(HWND_TOPMOST), x - cx, y - cy, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    let _ = InvalidateRect(Some(h), None, true);
                    shown = true;
                    std::thread::sleep(Duration::from_millis(60));
                } else {
                    if shown {
                        let _ = ShowWindow(h, SW_HIDE);
                        shown = false;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    pub fn run() -> anyhow::Result<()> {
        anyhow::bail!("not supported")
    }
}
