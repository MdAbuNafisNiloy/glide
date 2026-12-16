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

/// Collect elements of the window owned by `pid` (whose title is `title`).
/// Time-boxed: whatever is found within the budget is returned.
pub fn snapshot(pid: u32, title: &str, budget: Duration, limit: usize) -> Vec<Elem> {
    let mut v = platform::collect(pid, title, budget, limit * 2);
    // de-duplicate identical boxes (nested button+label) and number them
    let mut seen = std::collections::HashSet::new();
    v.retain(|e| e.w > 2 && e.h > 2 && seen.insert((e.x, e.y, e.w, e.h, e.name.clone())));
    v.truncate(limit);
    for (i, e) in v.iter_mut().enumerate() {
        e.id = i as u32 + 1;
    }
    v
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
        s.push_str(&format!(
            "{} {} \"{}\" @{},{}{}\n",
            e.id,
            e.role,
            crate::plan::clip(&e.name.replace('\n', " "), 60),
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

    pub fn collect(pid: u32, title: &str, budget: Duration, limit: usize) -> Vec<Elem> {
        let t0 = Instant::now();
        let Some(c) = bus() else { return vec![] };
        let root = "/org/a11y/atspi/accessible/root";
        let apps = children(&c, "org.a11y.atspi.Registry", root);
        // which application belongs to the active window's process?
        let mut app = None;
        for (dest, path) in &apps {
            let p: Option<u32> = call(&c, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID", &(dest.as_str(),));
            if p == Some(pid) {
                app = Some((dest.clone(), path.to_string()));
                break;
            }
        }
        let Some((dest, app_path)) = app else { return vec![] };
        // pick the active frame, or the one named like the window
        let frames = children(&c, &dest, &app_path);
        let mut start = None;
        for (_, fp) in &frames {
            let st = states(&c, &dest, fp.as_str());
            if st & ACTIVE != 0 {
                start = Some(fp.to_string());
                break;
            }
        }
        if start.is_none() {
            for (_, fp) in &frames {
                let n = prop_string(&c, &dest, fp.as_str(), "Name");
                if !n.is_empty() && (title.contains(&n) || n.contains(title)) {
                    start = Some(fp.to_string());
                    break;
                }
            }
        }
        let Some(start) = start.or_else(|| frames.first().map(|f| f.1.to_string())) else { return vec![] };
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
                let keep = if is_text { st & (EDITABLE | FOCUSABLE) != 0 } else { true };
                if keep {
                    let name = prop_string(&c, &dest, &path, "Name");
                    let ext: Option<(i32, i32, i32, i32)> = call(&c, &dest, &path, "org.a11y.atspi.Component", "GetExtents", &(0u32,));
                    if let Some((x, y, w, h)) = ext {
                        let editable = st & EDITABLE != 0;
                        if (!name.trim().is_empty() || editable) && w > 0 && h > 0 && x > -10000 {
                            let r = if editable && is_text { "input".to_string() } else { short_role(&role) };
                            out.push(Elem { id: 0, role: r, name, x, y, w, h, focused: st & FOCUSED != 0, handle: format!("{dest}|{path}") });
                        }
                    }
                }
            }
            // don't descend into big leaf-ish widgets
            if matches!(role.as_str(), "push button" | "link" | "entry" | "menu item" | "combo box" | "terminal") {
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
        cache.AddProperty(UIA_ControlTypePropertyId)?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
        cache.AddProperty(UIA_HasKeyboardFocusPropertyId)?;
        cache.AddProperty(UIA_IsPasswordPropertyId)?;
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
            let name = e.CachedName().map(|b| b.to_string()).unwrap_or_default();
            if name.trim().is_empty() && role != "input" {
                continue;
            }
            let Ok(r) = e.CachedBoundingRectangle() else { continue };
            let focused = e.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false);
            let role = if role == "input" && e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false) { "password" } else { role };
            out.push(Elem { id: 0, role: short_role(role), name, x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, focused, handle: String::new() });
        }
        out.sort_by_key(|e| (e.y / 8, e.x));
        Ok(out)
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
}
