//! Glide's own on-screen pointer: a small blue arrow that glides to where the
//! agent is about to act. It is a tiny shaped window (no full-screen overlay,
//! no transparency needed), so it never covers or darkens the screen and
//! clicks pass straight through it.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static TX: AtomicI32 = AtomicI32::new(i32::MIN);
static TY: AtomicI32 = AtomicI32::new(i32::MIN);
static SHOW_UNTIL: AtomicU64 = AtomicU64::new(0);
static ENABLED: AtomicBool = AtomicBool::new(true);
static STARTED: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    use std::sync::OnceLock;
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Arrow outline (outer, white) and fill (inner, blue), tip at (0,0).
const OUTER: [(i32, i32); 7] = [(0, 0), (0, 22), (6, 17), (10, 26), (14, 24), (10, 16), (17, 16)];
const INNER: [(i32, i32); 7] = [(2, 4), (2, 18), (6, 14), (10, 22), (12, 21), (8, 14), (13, 14)];
pub const W: i32 = 18;
pub const H: i32 = 27;

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
}

/// Glide the pointer to (x, y) and keep it visible for a few seconds.
pub fn point(x: i32, y: i32) {
    TX.store(x, Ordering::SeqCst);
    TY.store(y, Ordering::SeqCst);
    SHOW_UNTIL.store(now_ms() + 4000, Ordering::SeqCst);
    start();
}

/// Keep the pointer up for at most `ms` more.
pub fn linger(ms: u64) {
    let until = now_ms() + ms;
    if SHOW_UNTIL.load(Ordering::SeqCst) > until {
        SHOW_UNTIL.store(until, Ordering::SeqCst);
    }
}

#[allow(dead_code)]
pub fn hide() {
    SHOW_UNTIL.store(0, Ordering::SeqCst);
}

fn visible() -> bool {
    ENABLED.load(Ordering::Relaxed) && now_ms() < SHOW_UNTIL.load(Ordering::Relaxed) && !crate::screen::HIDE_OVERLAY.load(Ordering::Relaxed)
}

fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("glide-cursor".into()).spawn(|| {
        if let Err(e) = platform::run() {
            crate::log::warn(&format!("Glide pointer unavailable: {e}"));
        }
    });
}

/// Scanline fill of a polygon into 1-pixel-high rectangles (for X11 shapes).
#[allow(dead_code)]
fn scanlines(poly: &[(i32, i32)]) -> Vec<(i32, i32, i32)> {
    let mut out = vec![];
    let (ymin, ymax) = (poly.iter().map(|p| p.1).min().unwrap_or(0), poly.iter().map(|p| p.1).max().unwrap_or(0));
    for y in ymin..ymax {
        let yc = y as f64 + 0.5;
        let mut xs = vec![];
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            let (y0, y1) = (a.1 as f64, b.1 as f64);
            if (yc >= y0 && yc < y1) || (yc >= y1 && yc < y0) {
                let t = (yc - y0) / (y1 - y0);
                xs.push(a.0 as f64 + t * (b.0 - a.0) as f64);
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for pair in xs.chunks(2) {
            if pair.len() == 2 {
                let (x0, x1) = (pair[0].round() as i32, pair[1].round() as i32);
                if x1 > x0 {
                    out.push((x0, y, x1 - x0));
                }
            }
        }
    }
    out
}

/// Smoothly move `cur` toward the target. Returns the new position.
fn step(cur: (f64, f64), tgt: (i32, i32)) -> (f64, f64) {
    let (dx, dy) = (tgt.0 as f64 - cur.0, tgt.1 as f64 - cur.1);
    if dx.abs() < 1.0 && dy.abs() < 1.0 {
        return (tgt.0 as f64, tgt.1 as f64);
    }
    (cur.0 + dx * 0.28, cur.1 + dy * 0.28)
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use anyhow::Result;
    use x11rb::connection::Connection;
    use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
    use x11rb::protocol::xproto::*;
    use x11rb::wrapper::ConnectionExt as _;

    pub fn run() -> Result<()> {
        if crate::screen::is_wayland() && std::env::var_os("DISPLAY").is_none() {
            anyhow::bail!("no X display");
        }
        let (c, sn) = x11rb::connect(None)?;
        let screen = &c.setup().roots[sn];
        let win = c.generate_id()?;
        let white = 0xFFFFFF;
        c.create_window(
            screen.root_depth,
            win,
            screen.root,
            -100,
            -100,
            W as u16,
            H as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(white).override_redirect(1).event_mask(EventMask::EXPOSURE),
        )?;
        c.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"Glide pointer")?;
        let rects = |poly: &[(i32, i32)]| -> Vec<Rectangle> { scanlines(poly).into_iter().map(|(x, y, w)| Rectangle { x: x as i16, y: y as i16, width: w as u16, height: 1 }).collect() };
        c.shape_rectangles(SO::SET, SK::BOUNDING, ClipOrdering::UNSORTED, win, 0, 0, &rects(&OUTER))?;
        // clicks go through
        c.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, &[])?;
        let gc = c.generate_id()?;
        c.create_gc(gc, win, &CreateGCAux::new().foreground(0x4A7DFF))?;
        let inner: Vec<Point> = INNER.iter().map(|&(x, y)| Point { x: x as i16, y: y as i16 }).collect();
        let paint = |c: &x11rb::rust_connection::RustConnection| -> Result<()> {
            c.fill_poly(win, gc, PolyShape::NONCONVEX, CoordMode::ORIGIN, &inner)?;
            Ok(())
        };
        let mut mapped = false;
        let mut cur = (-100.0f64, -100.0f64);
        loop {
            while let Some(ev) = c.poll_for_event()? {
                if let x11rb::protocol::Event::Expose(_) = ev {
                    paint(&c)?;
                }
            }
            let tgt = (TX.load(Ordering::Relaxed), TY.load(Ordering::Relaxed));
            if visible() && tgt.0 != i32::MIN {
                if !mapped {
                    // appear near the target, not from the corner
                    if cur.0 < -50.0 {
                        cur = (tgt.0 as f64 - 60.0, tgt.1 as f64 - 40.0);
                    }
                    c.map_window(win)?;
                    mapped = true;
                }
                cur = step(cur, tgt);
                c.configure_window(win, &ConfigureWindowAux::new().x(cur.0.round() as i32).y(cur.1.round() as i32).stack_mode(StackMode::ABOVE))?;
                paint(&c)?;
                c.flush()?;
                std::thread::sleep(Duration::from_millis(14));
            } else {
                if mapped {
                    c.unmap_window(win)?;
                    c.flush()?;
                    mapped = false;
                    if !visible() && now_ms() > SHOW_UNTIL.load(Ordering::Relaxed) {
                        cur = (-100.0, -100.0);
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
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

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let white = CreateSolidBrush(COLORREF(0x00FFFFFF));
            let blue = CreateSolidBrush(COLORREF(0x00FF7D4A)); // BGR
            let rgn_all = CreatePolygonRgn(&OUTER.map(|(x, y)| POINT { x, y }), WINDING);
            let rgn_in = CreatePolygonRgn(&INNER.map(|(x, y)| POINT { x, y }), WINDING);
            let _ = FillRgn(dc, rgn_all, white);
            let _ = FillRgn(dc, rgn_in, blue);
            let _ = DeleteObject(rgn_all.into());
            let _ = DeleteObject(rgn_in.into());
            let _ = DeleteObject(white.into());
            let _ = DeleteObject(blue.into());
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, w, l)
    }

    pub fn run() -> Result<()> {
        unsafe {
            let class = w!("GlidePointer");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
            let h = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                class,
                w!("Glide pointer"),
                WS_POPUP,
                -100,
                -100,
                W,
                H,
                None,
                None,
                None,
                None,
            )?;
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            let rgn = CreatePolygonRgn(&OUTER.map(|(x, y)| POINT { x, y }), WINDING);
            SetWindowRgn(h, Some(rgn), true);
            // keep it out of screenshots Glide takes
            let _ = SetWindowDisplayAffinity(h, WINDOW_DISPLAY_AFFINITY(0x11));
            let mut shown = false;
            let mut cur = (-100.0f64, -100.0f64);
            loop {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let tgt = (TX.load(Ordering::Relaxed), TY.load(Ordering::Relaxed));
                if visible() && tgt.0 != i32::MIN {
                    if !shown && cur.0 < -50.0 {
                        cur = (tgt.0 as f64 - 60.0, tgt.1 as f64 - 40.0);
                    }
                    cur = step(cur, tgt);
                    let _ = SetWindowPos(h, Some(HWND_TOPMOST), cur.0.round() as i32, cur.1.round() as i32, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    shown = true;
                    std::thread::sleep(Duration::from_millis(14));
                } else {
                    if shown {
                        let _ = ShowWindow(h, SW_HIDE);
                        shown = false;
                        cur = (-100.0, -100.0);
                    }
                    std::thread::sleep(Duration::from_millis(25));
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
