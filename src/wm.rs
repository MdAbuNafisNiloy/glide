//! Window list, active window and focus switching.

#[derive(Debug, Clone)]
pub struct Win {
    pub id: u64,
    pub title: String,
    pub app: String,
    pub pid: u32,
    pub rect: (i32, i32, i32, i32), // x, y, w, h
}

pub use platform::{active, close, compositor_running, focus, keep_above_own, list, maximize, minimize, snap};

pub fn own_pid() -> u32 {
    std::process::id()
}

/// Windows other than Glide's own.
pub fn others() -> Vec<Win> {
    list().into_iter().filter(|w| w.pid != own_pid() && !w.title.is_empty()).collect()
}

/// Best window match for a title or app name fragment.
pub fn find(query: &str) -> Option<Win> {
    let q = query.to_lowercase();
    let mut best: Option<(f64, Win)> = None;
    for w in others() {
        let t = w.title.to_lowercase();
        let a = w.app.to_lowercase();
        let score = if t.contains(&q) || a.contains(&q) {
            1.0
        } else {
            strsim::jaro_winkler(&q, &a).max(strsim::jaro_winkler(&q, &t) * 0.9)
        };
        if score > 0.82 && best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
            best = Some((score, w));
        }
    }
    best.map(|(_, w)| w)
}

#[cfg(target_os = "linux")]
mod platform {
    use super::Win;
    use std::sync::Mutex;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::*;
    use x11rb::rust_connection::RustConnection;

    struct X {
        c: RustConnection,
        root: Window,
        a: Atoms,
    }

    struct Atoms {
        client_list: Atom,
        active: Atom,
        name: Atom,
        utf8: Atom,
        pid: Atom,
        wm_state: Atom,
        max_vert: Atom,
        max_horz: Atom,
        state_above: Atom,
        state_sticky: Atom,
        close_win: Atom,
        change_state: Atom,
    }

    static X11: Mutex<Option<X>> = Mutex::new(None);

    fn atom(c: &RustConnection, n: &str) -> Atom {
        c.intern_atom(false, n.as_bytes()).ok().and_then(|r| r.reply().ok()).map(|r| r.atom).unwrap_or(0)
    }

    fn with<R: Default>(f: impl FnOnce(&X) -> Option<R>) -> R {
        let mut g = X11.lock().unwrap();
        if g.is_none() {
            if let Ok((c, n)) = x11rb::connect(None) {
                let root = c.setup().roots[n].root;
                let a = Atoms {
                    client_list: atom(&c, "_NET_CLIENT_LIST"),
                    active: atom(&c, "_NET_ACTIVE_WINDOW"),
                    name: atom(&c, "_NET_WM_NAME"),
                    utf8: atom(&c, "UTF8_STRING"),
                    pid: atom(&c, "_NET_WM_PID"),
                    wm_state: atom(&c, "_NET_WM_STATE"),
                    max_vert: atom(&c, "_NET_WM_STATE_MAXIMIZED_VERT"),
                    max_horz: atom(&c, "_NET_WM_STATE_MAXIMIZED_HORZ"),
                    state_above: atom(&c, "_NET_WM_STATE_ABOVE"),
                    state_sticky: atom(&c, "_NET_WM_STATE_STICKY"),
                    close_win: atom(&c, "_NET_CLOSE_WINDOW"),
                    change_state: atom(&c, "WM_CHANGE_STATE"),
                };
                *g = Some(X { c, root, a });
            }
        }
        match g.as_ref() {
            Some(x) => match f(x) {
                Some(r) => r,
                None => R::default(),
            },
            None => R::default(),
        }
    }

    fn prop32(x: &X, w: Window, p: Atom, t: impl Into<Atom>) -> Vec<u32> {
        x.c.get_property(false, w, p, t.into(), 0, 4096)
            .ok()
            .and_then(|r| r.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    fn info(x: &X, w: Window) -> Win {
        let title = x
            .c
            .get_property(false, w, x.a.name, x.a.utf8, 0, 1024)
            .ok()
            .and_then(|r| r.reply().ok())
            .map(|r| String::from_utf8_lossy(&r.value).to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                x.c.get_property(false, w, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 1024)
                    .ok()
                    .and_then(|r| r.reply().ok())
                    .map(|r| String::from_utf8_lossy(&r.value).to_string())
            })
            .unwrap_or_default();
        let app = x
            .c
            .get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()
            .and_then(|r| r.reply().ok())
            .map(|r| {
                let parts: Vec<String> = r.value.split(|b| *b == 0).map(|p| String::from_utf8_lossy(p).to_string()).filter(|s| !s.is_empty()).collect();
                parts.last().cloned().unwrap_or_default()
            })
            .unwrap_or_default();
        let pid = prop32(x, w, x.a.pid, AtomEnum::CARDINAL).first().copied().unwrap_or(0);
        let rect = x
            .c
            .get_geometry(w)
            .ok()
            .and_then(|r| r.reply().ok())
            .and_then(|g| {
                let t = x.c.translate_coordinates(w, x.root, 0, 0).ok()?.reply().ok()?;
                Some((t.dst_x as i32, t.dst_y as i32, g.width as i32, g.height as i32))
            })
            .unwrap_or((0, 0, 0, 0));
        Win { id: w as u64, title, app, pid, rect }
    }

    /// A transparent overlay needs a compositing manager on X11.
    pub fn compositor_running() -> bool {
        if std::env::var("WAYLAND_DISPLAY").is_ok() {
            return true;
        }
        with(|x| {
            let a = atom(&x.c, "_NET_WM_CM_S0");
            let o = x.c.get_selection_owner(a).ok()?.reply().ok()?;
            Some(o.owner != 0)
        })
    }

    pub fn list() -> Vec<Win> {
        with(|x| Some(prop32(x, x.root, x.a.client_list, AtomEnum::WINDOW).into_iter().map(|w| info(x, w)).collect()))
    }

    pub fn active() -> Option<Win> {
        with(|x| {
            let w = *prop32(x, x.root, x.a.active, AtomEnum::WINDOW).first()?;
            if w == 0 {
                return Some(None);
            }
            Some(Some(info(x, w)))
        })
    }

    pub fn focus(id: u64) -> bool {
        with(|x| {
            let ev = ClientMessageEvent::new(32, id as Window, x.a.active, [2u32, 0, 0, 0, 0]);
            x.c.send_event(false, x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).ok()?;
            x.c.flush().ok()?;
            Some(true)
        })
    }

    pub fn minimize(id: u64) -> bool {
        with(|x| {
            // IconicState = 3
            let ev = ClientMessageEvent::new(32, id as Window, x.a.change_state, [3u32, 0, 0, 0, 0]);
            x.c.send_event(false, x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).ok()?;
            x.c.flush().ok()?;
            Some(true)
        })
    }

    pub fn maximize(id: u64) -> bool {
        with(|x| {
            // _NET_WM_STATE_ADD = 1
            let ev = ClientMessageEvent::new(32, id as Window, x.a.wm_state, [1u32, x.a.max_vert, x.a.max_horz, 1, 0]);
            x.c.send_event(false, x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).ok()?;
            x.c.flush().ok()?;
            Some(true)
        })
    }

    pub fn snap(id: u64, left: bool) -> bool {
        let (sw, sh) = crate::screen::screen_size();
        with(|x| {
            // remove maximized state first so configure_window takes effect
            let unmax = ClientMessageEvent::new(32, id as Window, x.a.wm_state, [0u32, x.a.max_vert, x.a.max_horz, 1, 0]);
            let _ = x.c.send_event(false, x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, unmax);
            let hw = (sw / 2).max(320);
            let x_pos = if left { 0i32 } else { hw as i32 };
            let _ = x.c.configure_window(id as Window, &ConfigureWindowAux::new().x(x_pos).y(0).width(hw).height(sh.saturating_sub(36)));
            x.c.flush().ok()?;
            Some(true)
        })
    }

    pub fn close(id: u64) -> bool {
        with(|x| {
            let ev = ClientMessageEvent::new(32, id as Window, x.a.close_win, [0u32, 1, 0, 0, 0]);
            x.c.send_event(false, x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).ok()?;
            x.c.flush().ok()?;
            Some(true)
        })
    }

    /// Reinforce `_NET_WM_STATE_ABOVE` + `_NET_WM_STATE_STICKY` on Glide's own window
    /// so newly launched or focused apps on X11/Cinnamon never cover the top island.
    pub fn keep_above_own() {
        let me = super::own_pid();
        with(|x| {
            for w in prop32(x, x.root, x.a.client_list, AtomEnum::WINDOW) {
                let pid = prop32(x, w, x.a.pid, AtomEnum::CARDINAL).first().copied().unwrap_or(0);
                if pid == me {
                    let ev = ClientMessageEvent::new(32, w, x.a.wm_state, [1u32, x.a.state_above, x.a.state_sticky, 1, 0]);
                    let _ = x.c.send_event(false, x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev);
                    let _ = x.c.configure_window(w, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
                }
            }
            let _ = x.c.flush();
            Some(())
        });
    }
}

#[cfg(windows)]
mod platform {
    use super::Win;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_MENU};
    use windows::Win32::UI::WindowsAndMessaging::*;

    fn exe_name(pid: u32) -> String {
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
            let _ = CloseHandle(h);
            if !ok {
                return String::new();
            }
            let p = String::from_utf16_lossy(&buf[..len as usize]);
            std::path::Path::new(&p).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
        }
    }

    fn info(h: HWND) -> Win {
        unsafe {
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(h, &mut buf);
            let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            Win { id: h.0 as u64, title, app: exe_name(pid), pid, rect: (r.left, r.top, r.right - r.left, r.bottom - r.top) }
        }
    }

    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let v = &mut *(l.0 as *mut Vec<HWND>);
        if IsWindowVisible(h).as_bool() && GetWindowTextLengthW(h) > 0 {
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOOLWINDOW.0 == 0 {
                v.push(h);
            }
        }
        BOOL(1)
    }

    pub fn compositor_running() -> bool {
        true
    }

    pub fn list() -> Vec<Win> {
        let mut v: Vec<HWND> = vec![];
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
        }
        v.into_iter().map(info).collect()
    }

    pub fn active() -> Option<Win> {
        unsafe {
            let h = GetForegroundWindow();
            if h.0.is_null() {
                None
            } else {
                Some(info(h))
            }
        }
    }

    pub fn focus(id: u64) -> bool {
        unsafe {
            let h = HWND(id as usize as *mut _);
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            // Windows only lets the foreground app hand over focus; a tap of Alt unlocks it.
            keybd_event(VK_MENU.0 as u8, 0, Default::default(), 0);
            keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
            SetForegroundWindow(h).as_bool()
        }
    }

    pub fn minimize(id: u64) -> bool {
        unsafe { ShowWindow(HWND(id as usize as *mut _), SW_MINIMIZE).as_bool() }
    }

    pub fn maximize(id: u64) -> bool {
        unsafe { ShowWindow(HWND(id as usize as *mut _), SW_MAXIMIZE).as_bool() }
    }

    pub fn snap(id: u64, left: bool) -> bool {
        unsafe {
            let h = HWND(id as usize as *mut _);
            let _ = ShowWindow(h, SW_RESTORE);
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN).saturating_sub(40);
            let hw = (sw / 2).max(320);
            let x = if left { 0 } else { hw };
            SetWindowPos(h, None, x, 0, hw, sh, SWP_NOZORDER | SWP_NOACTIVATE).is_ok()
        }
    }

    pub fn close(id: u64) -> bool {
        unsafe { PostMessageW(Some(HWND(id as usize as *mut _)), WM_CLOSE, windows::Win32::Foundation::WPARAM(0), LPARAM(0)).is_ok() }
    }

    pub fn keep_above_own() {}
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::Win;
    pub fn compositor_running() -> bool {
        true
    }
    pub fn list() -> Vec<Win> {
        vec![]
    }
    pub fn active() -> Option<Win> {
        None
    }
    pub fn focus(_id: u64) -> bool {
        false
    }
    pub fn minimize(_id: u64) -> bool {
        false
    }
    pub fn maximize(_id: u64) -> bool {
        false
    }
    pub fn snap(_id: u64, _left: bool) -> bool {
        false
    }
    pub fn close(_id: u64) -> bool {
        false
    }
    pub fn keep_above_own() {}
}
