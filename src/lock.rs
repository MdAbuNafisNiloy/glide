//! Knows when the screen is locked or a password prompt is up, so Glide never
//! clicks, types or runs anything against a lock screen. It waits instead.

use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// the session is locked
    Locked,
    /// a system password / authentication prompt is in front
    Password(String),
}

impl Block {
    pub fn spoken(&self) -> String {
        match self {
            Block::Locked => "Your screen is locked. I'll wait until you unlock it.".into(),
            Block::Password(_) => "There's a password prompt on screen. That part is yours, so I'll wait.".into(),
        }
    }
}

/// Apps whose windows are lock screens or password prompts.
const LOCKERS: &[&str] = &[
    "cinnamon-screensaver", "gnome-screensaver", "mate-screensaver", "xfce4-screensaver", "xscreensaver", "light-locker",
    "i3lock", "slock", "xsecurelock", "swaylock", "kscreenlocker", "kscreenlocker_greet", "lightdm", "gdm",
];
const PROMPTS: &[&str] = &[
    "polkit", "pkexec", "gcr-prompter", "gnome-keyring", "kwalletd", "ksshaskpass", "ssh-askpass", "x11-ssh-askpass", "lxpolkit",
    "consent.exe", "credentialuibroker", "logonui",
];
const PROMPT_TITLES: &[&str] = &["authenticate", "authentication required", "unlock keyring", "unlock login keyring", "enter password", "password required", "user account control"];

pub fn classify(app: &str, title: &str) -> Option<Block> {
    let a = app.to_lowercase();
    let t = title.to_lowercase();
    if LOCKERS.iter().any(|l| a.contains(l)) || t == "screensaver" || t.contains("screen locked") || t.contains("lock screen") {
        return Some(Block::Locked);
    }
    if PROMPTS.iter().any(|p| a.contains(p)) || PROMPT_TITLES.iter().any(|p| t.contains(p)) {
        return Some(Block::Password(title.to_string()));
    }
    None
}

/// Is something in the way that only the user may deal with? Cheap; cached for 400 ms.
pub fn check() -> Option<Block> {
    static CACHE: Mutex<Option<(Instant, Option<Block>)>> = Mutex::new(None);
    if let Some((t, b)) = CACHE.lock().unwrap().as_ref() {
        if t.elapsed() < Duration::from_millis(400) {
            return b.clone();
        }
    }
    let b = if platform::session_locked() {
        Some(Block::Locked)
    } else {
        crate::wm::active().filter(|w| w.pid != crate::wm::own_pid()).and_then(|w| classify(&w.app, &w.title))
    };
    *CACHE.lock().unwrap() = Some((Instant::now(), b.clone()));
    b
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use zbus::blocking::Connection;

    fn has_owner(c: &Connection, name: &str) -> bool {
        c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "NameHasOwner", &(name,))
            .ok()
            .and_then(|r| r.body().deserialize::<bool>().ok())
            .unwrap_or(false)
    }

    fn get_active(c: &Connection, name: &str, path: &str) -> Option<bool> {
        // only ask a screensaver that is already running (asking would start it)
        if !has_owner(c, name) {
            return None;
        }
        c.call_method(Some(name), path, Some(name), "GetActive", &()).ok()?.body().deserialize::<bool>().ok()
    }

    pub fn session_locked() -> bool {
        static CONN: std::sync::Mutex<Option<Connection>> = std::sync::Mutex::new(None);
        let c = {
            let mut g = CONN.lock().unwrap();
            if g.is_none() {
                *g = Connection::session().ok();
            }
            match g.as_ref() {
                Some(c) => c.clone(),
                None => return false,
            }
        };
        for (name, path) in [
            ("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
            ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
            ("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
            ("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver"),
            ("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver"),
            ("org.freedesktop.ScreenSaver", "/ScreenSaver"),
        ] {
            if get_active(&c, name, path) == Some(true) {
                return true;
            }
        }
        logind_locked()
    }

    /// logind's LockedHint for our own session.
    fn logind_locked() -> bool {
        static SYS: std::sync::Mutex<Option<Connection>> = std::sync::Mutex::new(None);
        let c = {
            let mut g = SYS.lock().unwrap();
            if g.is_none() {
                *g = Connection::system().ok();
            }
            match g.as_ref() {
                Some(c) => c.clone(),
                None => return false,
            }
        };
        let r = c.call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1/session/auto",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.login1.Session", "LockedHint"),
        );
        r.ok()
            .and_then(|m| m.body().deserialize::<zbus::zvariant::OwnedValue>().ok())
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false)
    }
}

#[cfg(windows)]
mod platform {
    use windows::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, UOI_NAME};

    /// When Windows is locked (or UAC is up) the input desktop is "Winlogon", not "Default".
    pub fn session_locked() -> bool {
        unsafe {
            let d = match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, windows::Win32::System::StationsAndDesktops::DESKTOP_ACCESS_FLAGS(0x0001)) {
                Ok(d) => d,
                Err(_) => return true, // can't open it: we're not on the user's desktop
            };
            let mut buf = [0u16; 64];
            let mut need = 0u32;
            let ok = GetUserObjectInformationW(windows::Win32::Foundation::HANDLE(d.0), UOI_NAME, Some(buf.as_mut_ptr() as *mut _), (buf.len() * 2) as u32, Some(&mut need)).is_ok();
            let _ = CloseDesktop(d);
            if !ok {
                return false;
            }
            let name = String::from_utf16_lossy(&buf).trim_end_matches('\0').to_string();
            !name.eq_ignore_ascii_case("Default")
        }
    }
}

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
mod platform {
    pub fn session_locked() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spots_lock_screens_and_prompts() {
        assert_eq!(classify("cinnamon-screensaver", ""), Some(Block::Locked));
        assert!(matches!(classify("polkit-gnome-authentication-agent-1", "Authenticate"), Some(Block::Password(_))));
        assert!(matches!(classify("gcr-prompter", "Unlock Login Keyring"), Some(Block::Password(_))));
        assert_eq!(classify("firefox", "Gmail - Mozilla Firefox"), None);
        assert_eq!(classify("nemo", "Documents"), None);
    }
}
