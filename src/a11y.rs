//! Accessibility tree of the active window: a short list of clickable and
//! typeable elements with their screen boxes. This is far cheaper for the
//! model than a screenshot, and clicks land exactly on the element.
//!
//! Linux: AT-SPI over D-Bus. Windows: UI Automation.

use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Elem {
    pub id: u32,
    pub role: String,
    pub name: String,
    /// Current text/value for editable fields or tooltips.
    pub value: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub focused: bool,
    /// Platform handle used to act on the element without the mouse.
    pub handle: String,
}

impl Elem {
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

struct SnapCache {
    pid: u32,
    title: String,
    at: std::time::Instant,
    elems: Vec<Elem>,
}

static SNAP_CACHE: std::sync::Mutex<Option<SnapCache>> = std::sync::Mutex::new(None);

/// Drop the short-lived snapshot cache (call after any action that changes the screen).
pub fn invalidate() {
    *SNAP_CACHE.lock().unwrap() = None;
}

/// Collect elements of the window owned by `pid` (whose title is `title`).
/// Time-boxed: whatever is found within the budget is returned.
pub fn snapshot(pid: u32, title: &str, budget: Duration, limit: usize) -> Vec<Elem> {
    {
        let g = SNAP_CACHE.lock().unwrap();
        if let Some(c) = g.as_ref() {
            if c.pid == pid && c.title == title && c.at.elapsed() < Duration::from_millis(140) && c.elems.len() <= limit {
                return c.elems.clone();
            }
        }
    }
    let mut v = platform::collect(pid, title, budget, limit * 2);
    // de-duplicate identical boxes (nested button+label) and number them
    let mut seen = std::collections::HashSet::new();
    v.retain(|e| e.w > 2 && e.h > 2 && seen.insert((e.x, e.y, e.w, e.h, e.name.clone())));
    v.truncate(limit);
    for (i, e) in v.iter_mut().enumerate() {
        e.id = i as u32 + 1;
    }
    *SNAP_CACHE.lock().unwrap() = Some(SnapCache {
        pid,
        title: title.to_string(),
        at: std::time::Instant::now(),
        elems: v.clone(),
    });
    v
}

/// Extract visible readable text from the active window (headings, paragraphs, labels, inputs)
/// so Glide can summarize pages or read errors without taking a screenshot.
pub fn read_visible_text(pid: u32, title: &str, max_chars: usize) -> String {
    platform::read_text(pid, title, Duration::from_millis(700), max_chars)
}

/// Press a button / link / menu item through accessibility, without the
/// mouse. Returns false when the element can't be activated that way.
pub fn activate(e: &Elem) -> bool {
    if !matches!(e.role.as_str(), "button" | "toggle" | "checkbox" | "radio" | "menuitem" | "link" | "tab" | "item" | "treeitem") {
        return false;
    }
    platform::activate(e)
}

/// Put keyboard focus in a field without the mouse.
pub fn focus(e: &Elem) -> bool {
    platform::focus(e)
}

/// Compact text form for prompts: `12 button "Send" @830,540`.
pub fn render(elems: &[Elem], scale: f64) -> String {
    let mut s = String::new();
    for e in elems {
        let (cx, cy) = e.center();
        let val = if !e.value.trim().is_empty() && e.value.trim() != e.name.trim() {
            format!(" val=\"{}\"", crate::plan::clip(&e.value.replace('\n', " "), 40))
        } else {
            String::new()
        };
        s.push_str(&format!(
            "{} {} \"{}\"{} @{},{}{}\n",
            e.id,
            e.role,
            crate::plan::clip(&e.name.replace('\n', " "), 60),
            val,
            (cx as f64 * scale).round(),
            (cy as f64 * scale).round(),
            if e.focused { " (focused)" } else { "" }
        ));
    }
    s
}

pub fn short_role(r: &str) -> String {
    match r {
        "push button" | "button" => "button",
        "toggle button" => "toggle",
        "check box" | "check menu item" => "checkbox",
        "radio button" | "radio menu item" => "radio",
        "menu item" => "menuitem",
        "page tab" | "tab item" => "tab",
        "entry" | "edit" => "input",
        "password text" => "password",
        "combo box" => "combo",
        "list item" => "item",
        "tree item" => "treeitem",
        "spin button" => "spin",
        other => other,
    }
    .to_string()
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{short_role, Elem};
    use std::time::{Duration, Instant};
    use zbus::blocking::Connection;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    const INTERACTIVE: &[&str] = &[
        "push button", "toggle button", "check box", "radio button", "menu item", "check menu item", "radio menu item",
        "link", "entry", "password text", "combo box", "list item", "page tab", "tree item", "spin button", "slider",
        "icon", "text", "heading", "menu", "button", "table cell",
    ];

    fn bus() -> Option<Connection> {
        static CONN: std::sync::Mutex<Option<Connection>> = std::sync::Mutex::new(None);
        let mut g = CONN.lock().unwrap();
        if let Some(c) = g.as_ref() {
            return Some(c.clone());
        }
        let session = Connection::session().ok()?;
        let reply = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &()).ok()?;
        let addr: String = reply.body().deserialize().ok()?;
        let c = zbus::blocking::connection::Builder::address(addr.as_str()).ok()?.build().ok()?;
        *g = Some(c.clone());
        Some(c)
    }

    fn call<T: serde::de::DeserializeOwned + zbus::zvariant::Type>(c: &Connection, dest: &str, path: &str, iface: &str, m: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) -> Option<T> {
        let r = c.call_method(Some(dest), path, Some(iface), m, body).ok()?;
        r.body().deserialize::<T>().ok()
    }

    fn prop_string(c: &Connection, dest: &str, path: &str, name: &str) -> String {
        let v: Option<OwnedValue> = call(c, dest, path, "org.freedesktop.DBus.Properties", "Get", &("org.a11y.atspi.Accessible", name));
        v.and_then(|v| String::try_from(v).ok()).unwrap_or_default()
    }

    fn children(c: &Connection, dest: &str, path: &str) -> Vec<(String, OwnedObjectPath)> {
        call(c, dest, path, "org.a11y.atspi.Accessible", "GetChildren", &()).unwrap_or_default()
    }

    fn states(c: &Connection, dest: &str, path: &str) -> u64 {
        let v: Vec<u32> = call(c, dest, path, "org.a11y.atspi.Accessible", "GetState", &()).unwrap_or_default();
        (v.first().copied().unwrap_or(0) as u64) | ((v.get(1).copied().unwrap_or(0) as u64) << 32)
    }


    pub fn activate(e: &Elem) -> bool {
        let Some((dest, path)) = e.handle.split_once('|') else { return false };
        let Some(c) = bus() else { return false };
        let n: Option<i32> = call(&c, dest, path, "org.freedesktop.DBus.Properties", "Get", &("org.a11y.atspi.Action", "NActions")).and_then(|v: OwnedValue| i32::try_from(v).ok());
        if n.unwrap_or(0) < 1 {
            return false;
        }
        call::<bool>(&c, dest, path, "org.a11y.atspi.Action", "DoAction", &(0i32,)).unwrap_or(false)
    }

    pub fn focus(e: &Elem) -> bool {
        let Some((dest, path)) = e.handle.split_once('|') else { return false };
        let Some(c) = bus() else { return false };
        call::<bool>(&c, dest, path, "org.a11y.atspi.Component", "GrabFocus", &()).unwrap_or(false)
    }

    const ACTIVE: u64 = 1 << 1;
    const EDITABLE: u64 = 1 << 7;
    const FOCUSABLE: u64 = 1 << 11;
    const FOCUSED: u64 = 1 << 12;
    const SHOWING: u64 = 1 << 25;
    const VISIBLE: u64 = 1 << 30;

    fn text_value(c: &Connection, dest: &str, path: &str) -> String {
        call::<String>(c, dest, path, "org.a11y.atspi.Text", "GetText", &(0i32, 60i32)).unwrap_or_default()
    }

    /// Cache pid -> (atspi_dest, app_path) to skip scanning every registered app on each snapshot.
    static PID_MAP: std::sync::Mutex<Option<std::collections::HashMap<u32, (String, String)>>> = std::sync::Mutex::new(None);

    fn find_app(c: &Connection, pid: u32) -> Option<(String, String)> {
        {
            let g = PID_MAP.lock().unwrap();
            if let Some(m) = g.as_ref() {
                if let Some((dest, path)) = m.get(&pid) {
                    // verify the cached app still responds quickly
                    if !children(c, dest, path).is_empty() {
                        return Some((dest.clone(), path.clone()));
                    }
                }
            }
        }
        let root = "/org/a11y/atspi/accessible/root";
        let apps = children(c, "org.a11y.atspi.Registry", root);
        let mut found = None;
        let mut map = PID_MAP.lock().unwrap();
        let m = map.get_or_insert_with(std::collections::HashMap::new);
        for (dest, path) in &apps {
            let p: Option<u32> = call(c, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID", &(dest.as_str(),));
            if let Some(p) = p {
                m.insert(p, (dest.clone(), path.to_string()));
                if p == pid {
                    found = Some((dest.clone(), path.to_string()));
                }
            }
        }
        found
    }

    fn active_frame(c: &Connection, dest: &str, app_path: &str, title: &str) -> Option<String> {
        let frames = children(c, dest, app_path);
        for (_, fp) in &frames {
            if states(c, dest, fp.as_str()) & ACTIVE != 0 {
                return Some(fp.to_string());
            }
        }
        for (_, fp) in &frames {
            let n = prop_string(c, dest, fp.as_str(), "Name");
            if !n.is_empty() && (title.contains(&n) || n.contains(title)) {
                return Some(fp.to_string());
            }
        }
        frames.first().map(|f| f.1.to_string())
    }

    pub fn collect(pid: u32, title: &str, budget: Duration, limit: usize) -> Vec<Elem> {
        let t0 = Instant::now();
        let Some(c) = bus() else { return vec![] };
        let Some((dest, app_path)) = find_app(&c, pid) else { return vec![] };
        let Some(start) = active_frame(&c, &dest, &app_path, title) else { return vec![] };
        let mut out = vec![];
        let mut stack = vec![(start, 0u32)];
        let mut visited = 0;
        while let Some((path, depth)) = stack.pop() {
            if t0.elapsed() > budget || out.len() >= limit || visited > 4000 {
                break;
            }
            visited += 1;
            let st = states(&c, &dest, &path);
            if depth > 0 && st & SHOWING == 0 {
                continue; // hidden subtree
            }
            let role: String = call(&c, &dest, &path, "org.a11y.atspi.Accessible", "GetRoleName", &()).unwrap_or_default();
            if INTERACTIVE.contains(&role.as_str()) && st & VISIBLE != 0 {
                let is_text = role == "text" || role == "table cell";
                let editable = st & EDITABLE != 0;
                let keep = if is_text { editable || (st & FOCUSABLE != 0) } else { true };
                if keep {
                    let mut name = prop_string(&c, &dest, &path, "Name");
                    if name.trim().is_empty() {
                        // icon-only buttons often store their label in Description
                        name = prop_string(&c, &dest, &path, "Description");
                    }
                    let ext: Option<(i32, i32, i32, i32)> = call(&c, &dest, &path, "org.a11y.atspi.Component", "GetExtents", &(0u32,));
                    if let Some((x, y, w, h)) = ext {
                        if (!name.trim().is_empty() || editable) && w > 0 && h > 0 && x > -10000 {
                            let r = if editable && is_text { "input".to_string() } else { short_role(&role) };
                            let value = if editable || r == "input" || r == "combo" {
                                text_value(&c, &dest, &path).trim().to_string()
                            } else {
                                String::new()
                            };
                            out.push(Elem { id: 0, role: r, name, value, x, y, w, h, focused: st & FOCUSED != 0, handle: format!("{dest}|{path}") });
                        }
                    }
                }
            }
            // don't descend into leaf widgets or decorative chrome
            if matches!(
                role.as_str(),
                "push button" | "link" | "entry" | "menu item" | "combo box" | "terminal" | "label" | "image" | "separator" | "scroll bar" | "status bar" | "icon"
            ) {
                continue;
            }
            let kids = children(&c, &dest, &path);
            for (_, kp) in kids.into_iter().rev() {
                stack.push((kp.to_string(), depth + 1));
            }
        }
        // reading order: top to bottom, left to right
        out.sort_by_key(|e| (e.y / 8, e.x));
        out
    }

    pub fn read_text(pid: u32, title: &str, budget: Duration, max_chars: usize) -> String {
        let t0 = Instant::now();
        let Some(c) = bus() else { return String::new() };
        let Some((dest, app_path)) = find_app(&c, pid) else { return String::new() };
        let Some(start) = active_frame(&c, &dest, &app_path, title) else { return String::new() };
        let mut out = String::new();
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![(start, 0u32)];
        let mut visited = 0;
        while let Some((path, depth)) = stack.pop() {
            if t0.elapsed() > budget || out.len() >= max_chars || visited > 3500 {
                break;
            }
            visited += 1;
            let st = states(&c, &dest, &path);
            if depth > 0 && st & SHOWING == 0 {
                continue;
            }
            let role: String = call(&c, &dest, &path, "org.a11y.atspi.Accessible", "GetRoleName", &()).unwrap_or_default();
            if matches!(role.as_str(), "paragraph" | "heading" | "label" | "text" | "document web" | "document frame" | "static" | "list item" | "link" | "entry" | "terminal") {
                let mut txt = call::<String>(&c, &dest, &path, "org.a11y.atspi.Text", "GetText", &(0i32, 400i32)).unwrap_or_default();
                if txt.trim().is_empty() {
                    txt = prop_string(&c, &dest, &path, "Name");
                }
                let cleaned = txt.split_whitespace().collect::<Vec<_>>().join(" ");
                if cleaned.len() >= 2 && seen.insert(cleaned.clone()) {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&cleaned);
                }
            }
            if matches!(role.as_str(), "scroll bar" | "separator" | "image" | "icon") {
                continue;
            }
            let kids = children(&c, &dest, &path);
            for (_, kp) in kids.into_iter().rev() {
                stack.push((kp.to_string(), depth + 1));
            }
        }
        crate::plan::clip(&out, max_chars)
    }
}

#[cfg(windows)]
mod platform {
    use super::{short_role, Elem};
    use std::time::Duration;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    fn role_of(t: UIA_CONTROLTYPE_ID) -> Option<&'static str> {
        Some(match t {
            x if x == UIA_ButtonControlTypeId => "button",
            x if x == UIA_CheckBoxControlTypeId => "checkbox",
            x if x == UIA_ComboBoxControlTypeId => "combo",
            x if x == UIA_EditControlTypeId => "input",
            x if x == UIA_HyperlinkControlTypeId => "link",
            x if x == UIA_ListItemControlTypeId => "item",
            x if x == UIA_MenuItemControlTypeId => "menuitem",
            x if x == UIA_RadioButtonControlTypeId => "radio",
            x if x == UIA_SliderControlTypeId => "slider",
            x if x == UIA_SpinnerControlTypeId => "spin",
            x if x == UIA_TabItemControlTypeId => "tab",
            x if x == UIA_TreeItemControlTypeId => "treeitem",
            x if x == UIA_SplitButtonControlTypeId => "button",
            x if x == UIA_DataItemControlTypeId => "item",
            x if x == UIA_DocumentControlTypeId => "document",
            _ => return None,
        })
    }


    /// Invoke whatever sits at the element's centre, if it is that element.
    pub fn activate(e: &Elem) -> bool {
        let e = e.clone();
        std::thread::spawn(move || unsafe { act(&e, false).unwrap_or(false) }).join().unwrap_or(false)
    }

    pub fn focus(e: &Elem) -> bool {
        let e = e.clone();
        std::thread::spawn(move || unsafe { act(&e, true).unwrap_or(false) }).join().unwrap_or(false)
    }

    unsafe fn act(e: &Elem, focus_only: bool) -> windows::core::Result<bool> {
        use windows::core::Interface;
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let (x, y) = e.center();
        let mut el = uia.ElementFromPoint(windows::Win32::Foundation::POINT { x, y })?;
        // walk up a little until we reach the element with the same name
        let walker = uia.ControlViewWalker()?;
        for _ in 0..4 {
            let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
            if name.trim() == e.name.trim() {
                break;
            }
            match walker.GetParentElement(&el) {
                Ok(p) => el = p,
                Err(_) => return Ok(false),
            }
        }
        if el.CurrentName().map(|b| b.to_string()).unwrap_or_default().trim() != e.name.trim() {
            return Ok(false);
        }
        if focus_only {
            return Ok(el.SetFocus().is_ok());
        }
        if let Ok(p) = el.GetCurrentPattern(UIA_InvokePatternId) {
            if let Ok(ip) = p.cast::<IUIAutomationInvokePattern>() {
                return Ok(ip.Invoke().is_ok());
            }
        }
        if let Ok(p) = el.GetCurrentPattern(UIA_TogglePatternId) {
            if let Ok(tp) = p.cast::<IUIAutomationTogglePattern>() {
                return Ok(tp.Toggle().is_ok());
            }
        }
        if let Ok(p) = el.GetCurrentPattern(UIA_SelectionItemPatternId) {
            if let Ok(sp) = p.cast::<IUIAutomationSelectionItemPattern>() {
                return Ok(sp.Select().is_ok());
            }
        }
        Ok(false)
    }

    pub fn collect(_pid: u32, _title: &str, _budget: Duration, limit: usize) -> Vec<Elem> {
        // UIA wants its own COM apartment; run on a short-lived thread.
        std::thread::spawn(move || unsafe { inner(limit).unwrap_or_default() }).join().unwrap_or_default()
    }

    unsafe fn inner(limit: usize) -> windows::core::Result<Vec<Elem>> {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let fg: HWND = GetForegroundWindow();
        if fg.0.is_null() {
            return Ok(vec![]);
        }
        let root = uia.ElementFromHandle(fg)?;
        let cache = uia.CreateCacheRequest()?;
        cache.AddProperty(UIA_NamePropertyId)?;
        cache.AddProperty(UIA_HelpTextPropertyId)?;
        cache.AddProperty(UIA_ControlTypePropertyId)?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
        cache.AddProperty(UIA_HasKeyboardFocusPropertyId)?;
        cache.AddProperty(UIA_IsPasswordPropertyId)?;
        cache.AddPattern(UIA_ValuePatternId)?;
        cache.AddProperty(UIA_ValueValuePropertyId)?;
        let cond = uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
        let arr = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache)?;
        let n = arr.Length()?;
        let mut out = vec![];
        for i in 0..n {
            if out.len() >= limit {
                break;
            }
            let Ok(e) = arr.GetElement(i) else { continue };
            let Ok(ct) = e.CachedControlType() else { continue };
            let Some(role) = role_of(ct) else { continue };
            let mut name = e.CachedName().map(|b| b.to_string()).unwrap_or_default();
            if name.trim().is_empty() {
                name = e.CachedHelpText().map(|b| b.to_string()).unwrap_or_default();
            }
            if name.trim().is_empty() && role != "input" {
                continue;
            }
            let Ok(r) = e.CachedBoundingRectangle() else { continue };
            let focused = e.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false);
            let role = if role == "input" && e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false) { "password" } else { role };
            let value = if matches!(role, "input" | "combo") {
                use windows::core::Interface;
                e.GetCachedPattern(UIA_ValuePatternId)
                    .ok()
                    .and_then(|p| p.cast::<IUIAutomationValuePattern>().ok())
                    .and_then(|vp| vp.CachedValue().ok())
                    .map(|b| b.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            out.push(Elem { id: 0, role: short_role(role), name, value, x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, focused, handle: String::new() });
        }
        out.sort_by_key(|e| (e.y / 8, e.x));
        Ok(out)
    }

    pub fn read_text(_pid: u32, _title: &str, _budget: Duration, max_chars: usize) -> String {
        std::thread::spawn(move || unsafe { read_inner(max_chars).unwrap_or_default() }).join().unwrap_or_default()
    }

    unsafe fn read_inner(max_chars: usize) -> windows::core::Result<String> {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let fg: HWND = GetForegroundWindow();
        if fg.0.is_null() {
            return Ok(String::new());
        }
        let root = uia.ElementFromHandle(fg)?;
        let cache = uia.CreateCacheRequest()?;
        cache.AddProperty(UIA_NamePropertyId)?;
        cache.AddProperty(UIA_ControlTypePropertyId)?;
        let cond = uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
        let arr = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache)?;
        let n = arr.Length()?;
        let mut out = String::new();
        let mut seen = std::collections::HashSet::new();
        for i in 0..n {
            if out.len() >= max_chars {
                break;
            }
            let Ok(e) = arr.GetElement(i) else { continue };
            let Ok(ct) = e.CachedControlType() else { continue };
            if ct == UIA_TextControlTypeId || ct == UIA_DocumentControlTypeId || ct == UIA_EditControlTypeId || ct == UIA_ListItemControlTypeId || ct == UIA_HyperlinkControlTypeId {
                let name = e.CachedName().map(|b| b.to_string()).unwrap_or_default();
                let cleaned = name.split_whitespace().collect::<Vec<_>>().join(" ");
                if cleaned.len() >= 2 && seen.insert(cleaned.clone()) {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&cleaned);
                }
            }
        }
        Ok(crate::plan::clip(&out, max_chars))
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::Elem;
    pub fn collect(_pid: u32, _title: &str, _b: std::time::Duration, _l: usize) -> Vec<Elem> {
        vec![]
    }
    pub fn activate(_e: &Elem) -> bool {
        false
    }
    pub fn focus(_e: &Elem) -> bool {
        false
    }
    pub fn read_text(_pid: u32, _title: &str, _b: std::time::Duration, _max: usize) -> String {
        String::new()
    }
}
