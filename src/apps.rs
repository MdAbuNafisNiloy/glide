//! Find and open apps, websites, files and folders locally — no model needed.

use anyhow::{anyhow, Result};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Launch Chromium-based browsers with --force-renderer-accessibility so web UI
/// elements appear in the accessibility tree without needing screenshots.
pub static CHROMIUM_A11Y: AtomicBool = AtomicBool::new(true);

pub fn is_chromium_like(name: &str, exec: &str) -> bool {
    let n = format!("{} {}", name.to_lowercase(), exec.to_lowercase());
    ["chrome", "chromium", "brave", "msedge", "edge", "vivaldi", "opera"].iter().any(|b| n.contains(b))
}

#[derive(Debug, Clone)]
pub struct App {
    pub name: String,
    /// Linux: Exec line; Windows: shortcut or exe path
    pub exec: String,
    pub keywords: String,
    pub is_browser: bool,
}

pub fn index() -> &'static Vec<App> {
    static IDX: OnceLock<Vec<App>> = OnceLock::new();
    IDX.get_or_init(|| {
        let v = platform::scan();
        crate::log::info(&format!("app index: {} apps", v.len()));
        v
    })
}

fn norm(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Common spoken names that differ from the app's own name.
fn alias(q: &str) -> &str {
    match q {
        "chrome" | "google" => "google chrome",
        "edge" => "microsoft edge",
        "files" | "file manager" | "explorer" | "file explorer" => if cfg!(windows) { "file explorer" } else { "files" },
        "terminal" | "console" | "command prompt" | "cmd" => if cfg!(windows) { "command prompt" } else { "terminal" },
        "text editor" | "editor" | "notes" => if cfg!(windows) { "notepad" } else { "text editor" },
        "vs code" | "vscode" | "code" => "visual studio code",
        "word" => "word",
        "excel" => "excel",
        "calc" => "calculator",
        _ => q,
    }
}

pub fn find(query: &str) -> Option<App> {
    let q = norm(query);
    let q = norm(alias(&q));
    if q.is_empty() {
        return None;
    }
    // misheard filler ("open from", "open a little too") is never an app name
    const NOT_APPS: [&str; 22] = ["from", "the", "a", "an", "it", "that", "this", "too", "to", "little", "a little", "a little too", "one", "me", "you", "him", "her", "them", "up", "on", "in", "something"];
    if NOT_APPS.contains(&q.as_str()) || q.len() < 3 {
        return None;
    }
    let mut best: Option<(f64, &App)> = None;
    for a in index() {
        let n = norm(&a.name);
        let score = if n == q {
            2.0
        } else if n.starts_with(&q) || n.split(' ').any(|w| w == q) {
            1.5 - (n.len() as f64 / 200.0)
        } else if n.contains(&q) {
            1.2 - (n.len() as f64 / 200.0)
        } else if norm(&a.keywords).split(' ').any(|w| w == q) {
            1.0
        } else {
            strsim::jaro_winkler(&q, &n)
        };
        if score >= 0.88 && best.map(|(s, _)| score > s).unwrap_or(true) {
            best = Some((score, a));
        }
    }
    best.map(|(_, a)| a.clone())
}

pub fn open_app(query: &str) -> Result<String> {
    let q = query.trim();
    if let Some(a) = find(q) {
        platform::launch(&a, None)?;
        return Ok(a.name);
    }
    // last resort: maybe it's a command on PATH
    if !cfg!(windows) && which(q) {
        spawn_detached(Command::new(q))?;
        return Ok(q.to_string());
    }
    #[cfg(windows)]
    {
        if win_special(q).is_ok() {
            return Ok(q.to_string());
        }
    }
    Err(anyhow!("couldn't find an app called '{q}'"))
}

#[cfg(windows)]
fn win_special(q: &str) -> Result<()> {
    let target = match norm(q).as_str() {
        "settings" => "ms-settings:",
        "calculator" | "calc" => "calculator:",
        "store" | "microsoft store" => "ms-windows-store:",
        "camera" => "microsoft.windows.camera:",
        "notepad" => "notepad",
        "file explorer" | "explorer" | "files" => "explorer",
        "task manager" => "taskmgr",
        "powershell" => "powershell",
        "command prompt" | "cmd" | "terminal" => "wt",
        _ => return Err(anyhow!("no")),
    };
    platform::start(target)
}

pub fn which(cmd: &str) -> bool {
    if cmd.contains('/') || cmd.contains(' ') {
        return false;
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

pub fn normalize_url(u: &str) -> String {
    let t = u.trim();
    if t.contains("://") || t.starts_with("mailto:") {
        t.to_string()
    } else {
        format!("https://{t}")
    }
}

/// Spoken site names → URLs.
pub fn site(name: &str) -> Option<String> {
    let n = norm(name);
    let n = n.trim_start_matches("the ").trim_end_matches(" website").trim_end_matches(" site").trim();
    let u = match n {
        "youtube" => "https://www.youtube.com",
        "youtube music" | "yt music" => "https://music.youtube.com",
        "gmail" | "email" | "mail" => "https://mail.google.com",
        "compose email" | "new email" => "https://mail.google.com/mail/?view=cm",
        "google" => "https://www.google.com",
        "github" => "https://github.com",
        "facebook" => "https://www.facebook.com",
        "messenger" => "https://www.messenger.com",
        "instagram" => "https://www.instagram.com",
        "twitter" | "x" => "https://x.com",
        "reddit" => "https://www.reddit.com",
        "whatsapp" | "whatsapp web" => "https://web.whatsapp.com",
        "telegram" | "telegram web" => "https://web.telegram.org",
        "chatgpt" => "https://chatgpt.com",
        "claude" => "https://claude.ai",
        "gemini" => "https://gemini.google.com",
        "google drive" | "drive" => "https://drive.google.com",
        "google docs" | "docs" => "https://docs.google.com",
        "google sheets" | "sheets" => "https://sheets.google.com",
        "google slides" | "slides" => "https://slides.google.com",
        "google maps" | "maps" => "https://maps.google.com",
        "linkedin" => "https://www.linkedin.com",
        "netflix" => "https://www.netflix.com",
        "amazon" => "https://www.amazon.com",
        "wikipedia" => "https://www.wikipedia.org",
        "outlook" => "https://outlook.live.com",
        "calendar" | "google calendar" => "https://calendar.google.com",
        "translate" | "google translate" => "https://translate.google.com",
        "spotify" => "https://open.spotify.com",
        "notion" => "https://www.notion.so",
        "figma" => "https://www.figma.com",
        "linear" => "https://linear.app",
        "discord" => "https://discord.com/app",
        "slack" => "https://app.slack.com",
        "stack overflow" | "stackoverflow" => "https://stackoverflow.com",
        _ => {
            if let Some(sub) = n.strip_prefix("r/") {
                if !sub.is_empty() && !sub.contains(' ') {
                    return Some(format!("https://www.reddit.com/r/{sub}"));
                }
            }
            if n.contains('.') && !n.contains(' ') {
                return Some(normalize_url(n));
            }
            return None;
        }
    };
    Some(u.to_string())
}

pub fn search_url(engine: &str, q: &str) -> String {
    let enc: String = q
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    match norm(engine).as_str() {
        "youtube" => format!("https://www.youtube.com/results?search_query={enc}"),
        "spotify" => format!("https://open.spotify.com/search/{enc}"),
        "reddit" => format!("https://www.reddit.com/search/?q={enc}"),
        "maps" | "google maps" => format!("https://www.google.com/maps/search/{enc}"),
        "stackoverflow" | "stack overflow" => format!("https://stackoverflow.com/search?q={enc}"),
        "bing" => format!("https://www.bing.com/search?q={enc}"),
        "duckduckgo" | "ddg" => format!("https://duckduckgo.com/?q={enc}"),
        "github" => format!("https://github.com/search?q={enc}"),
        "amazon" => format!("https://www.amazon.com/s?k={enc}"),
        "wikipedia" => format!("https://en.wikipedia.org/w/index.php?search={enc}"),
        _ => format!("https://www.google.com/search?q={enc}"),
    }
}

/// Open a URL in the default browser or a named one.
pub fn open_url(url: &str, browser: Option<&str>) -> Result<String> {
    let url = normalize_url(url);
    if let Some(b) = browser.filter(|b| !b.trim().is_empty()) {
        let app = find(b).ok_or_else(|| anyhow!("couldn't find a browser called '{b}'"))?;
        platform::launch(&app, Some(&url))?;
        return Ok(format!("{} in {}", url, app.name));
    }
    platform::start(&url)?;
    Ok(url)
}

pub fn open_path(p: &str) -> Result<String> {
    let path = expand_home(p);
    if !path.exists() {
        return Err(anyhow!("{} doesn't exist", path.display()));
    }
    platform::start(&path.to_string_lossy())?;
    Ok(path.display().to_string())
}

pub fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        if let Some(h) = dirs::home_dir() {
            return h.join(rest);
        }
    }
    let low = p.to_lowercase();
    for (word, dir) in [("downloads", dirs::download_dir()), ("documents", dirs::document_dir()), ("desktop", dirs::desktop_dir()), ("pictures", dirs::picture_dir()), ("music", dirs::audio_dir()), ("videos", dirs::video_dir()), ("home", dirs::home_dir())] {
        if low == word || low == format!("my {word}") || low == format!("{word} folder") {
            if let Some(d) = dir {
                return d;
            }
        }
    }
    PathBuf::from(p)
}

pub fn spawn_detached(mut c: Command) -> Result<()> {
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000 | 0x00000008); // CREATE_NO_WINDOW | DETACHED_PROCESS
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    c.spawn()?;
    Ok(())
}

#[cfg(not(windows))]
mod platform {
    use super::{spawn_detached, App};
    use anyhow::{anyhow, Result};
    use std::process::Command;

    pub fn scan() -> Vec<App> {
        let mut dirs = vec![];
        if let Some(d) = dirs::data_dir() {
            dirs.push(d.join("applications"));
            dirs.push(d.join("flatpak/exports/share/applications"));
        }
        let xdg = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        for d in xdg.split(':') {
            dirs.push(std::path::PathBuf::from(d).join("applications"));
        }
        dirs.push("/var/lib/flatpak/exports/share/applications".into());
        dirs.push("/var/lib/snapd/desktop/applications".into());
        let mut out: Vec<App> = vec![];
        let mut seen = std::collections::HashSet::new();
        for d in dirs {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some("desktop") {
                    continue;
                }
                let fname = p.file_name().unwrap().to_string_lossy().to_string();
                if !seen.insert(fname) {
                    continue; // user entries shadow system ones
                }
                if let Some(a) = parse_desktop(&std::fs::read_to_string(&p).unwrap_or_default()) {
                    out.push(a);
                }
            }
        }
        out
    }

    fn parse_desktop(t: &str) -> Option<App> {
        let mut in_main = false;
        let (mut name, mut exec, mut kw, mut cats) = (String::new(), String::new(), String::new(), String::new());
        let (mut hidden, mut is_app) = (false, false);
        let mut generic = String::new();
        for line in t.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_main = line == "[Desktop Entry]";
                continue;
            }
            if !in_main {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "Name" => name = v.trim().into(),
                    "GenericName" => generic = v.trim().into(),
                    "Exec" => exec = v.trim().into(),
                    "Keywords" => kw = v.replace(';', " "),
                    "Categories" => cats = v.to_string(),
                    "NoDisplay" | "Hidden" => hidden |= v.trim() == "true",
                    "Type" => is_app = v.trim() == "Application",
                    _ => {}
                }
            }
        }
        if !is_app || hidden || name.is_empty() || exec.is_empty() {
            return None;
        }
        let is_browser = cats.contains("WebBrowser");
        Some(App { name, exec, keywords: format!("{kw} {generic}"), is_browser })
    }

    pub fn launch(a: &App, arg: Option<&str>) -> Result<()> {
        let mut words = shell_words::split(&a.exec).map_err(|e| anyhow!("bad Exec line: {e}"))?;
        let mut used = false;
        let mut out = vec![];
        for w in words.drain(..) {
            match w.as_str() {
                "%u" | "%U" | "%f" | "%F" => {
                    if let Some(x) = arg {
                        out.push(x.to_string());
                        used = true;
                    }
                }
                "%i" | "%c" | "%k" => {}
                _ => out.push(w.replace("%%", "%").replace("%u", "").replace("%U", "").replace("%f", "").replace("%F", "")),
            }
        }
        if let (Some(x), false) = (arg, used) {
            out.push(x.to_string());
        }
        out.retain(|w| !w.is_empty());
        if out.is_empty() {
            return Err(anyhow!("empty Exec"));
        }
        let mut c = Command::new(&out[0]);
        if super::CHROMIUM_A11Y.load(super::Ordering::Relaxed) && super::is_chromium_like(&a.name, &a.exec) {
            if !out.iter().any(|w| w.contains("force-renderer-accessibility")) {
                c.arg("--force-renderer-accessibility");
            }
        }
        c.args(&out[1..]);
        spawn_detached(c)
    }

    pub fn start(target: &str) -> Result<()> {
        for opener in ["xdg-open", "gio"] {
            if super::which(opener) {
                let mut c = Command::new(opener);
                if opener == "gio" {
                    c.arg("open");
                }
                c.arg(target);
                return spawn_detached(c);
            }
        }
        Err(anyhow!("no xdg-open found"))
    }
}

#[cfg(windows)]
mod platform {
    use super::App;
    use anyhow::Result;

    pub fn scan() -> Vec<App> {
        let mut roots = vec![];
        if let Ok(p) = std::env::var("ProgramData") {
            roots.push(std::path::PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs"));
        }
        if let Ok(p) = std::env::var("APPDATA") {
            roots.push(std::path::PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs"));
        }
        let mut out = vec![];
        let mut stack = roots;
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
                if ext != "lnk" && ext != "url" {
                    continue;
                }
                let name = p.file_stem().unwrap().to_string_lossy().to_string();
                let low = name.to_lowercase();
                if low.contains("uninstall") || low.contains("readme") || low.contains("help") {
                    continue;
                }
                let is_browser = ["chrome", "firefox", "edge", "brave", "opera", "vivaldi", "chromium"].iter().any(|b| low.contains(b));
                out.push(App { name, exec: p.to_string_lossy().to_string(), keywords: String::new(), is_browser });
            }
        }
        // Edge is often only in the taskbar; add it by path if present
        for (n, p) in [("Microsoft Edge", "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe")] {
            if std::path::Path::new(p).exists() && !out.iter().any(|a| a.name == n) {
                out.push(App { name: n.into(), exec: p.into(), keywords: "browser".into(), is_browser: true });
            }
        }
        out
    }

    fn shell_open(file: &str, params: Option<&str>) -> Result<()> {
        use windows::core::HSTRING;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let f = HSTRING::from(file);
        let verb = HSTRING::from("open");
        let p = HSTRING::from(params.unwrap_or(""));
        let r = unsafe { ShellExecuteW(None, &verb, &f, &p, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            anyhow::bail!("Windows couldn't open {file} (code {})", r.0 as isize);
        }
        Ok(())
    }

    pub fn launch(a: &App, arg: Option<&str>) -> Result<()> {
        let mut parts: Vec<String> = vec![];
        if super::CHROMIUM_A11Y.load(super::Ordering::Relaxed) && super::is_chromium_like(&a.name, &a.exec) {
            parts.push("--force-renderer-accessibility".into());
        }
        if let Some(x) = arg {
            parts.push(format!("\"{}\"", x.replace('"', "%22")));
        }
        let joined = if parts.is_empty() { None } else { Some(parts.join(" ")) };
        shell_open(&a.exec, joined.as_deref())
    }

    pub fn start(target: &str) -> Result<()> {
        shell_open(target, None)
    }
}
