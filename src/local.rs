//! Instant commands that need no model at all: opening apps and sites,
//! multi-clause chains, searches, shortcuts, window control, direct a11y clicks,
//! math & unit conversions, timers/reminders, memory & routines, and small talk.
//! Zero tokens, <20 ms.

use crate::apps;

#[derive(Debug, Clone, PartialEq)]
pub enum WinOp {
    Minimize,
    Maximize,
    SnapLeft,
    SnapRight,
    Close,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OutputPatch {
    pub size_delta: f32,
    pub size_abs: Option<f32>,
    pub color: Option<[u8; 3]>,
    pub bg: Option<[u8; 3]>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub mono: Option<bool>,
    pub pin: Option<bool>,
    pub hide: bool,
    pub reset: bool,
    pub copy: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Local {
    OpenApp(String),
    OpenUrl { url: String, browser: Option<String> },
    OpenPath(String),
    Keys { keys: String, what: String },
    Type { text: String, enter: bool },
    Scroll(i32),
    Focus(String),
    /// Direct local click on an element in the active window (zero LLM tokens).
    Click { target: String, button: String, n: u32 },
    /// Instant window management on the active or named window.
    Window { op: WinOp, target: Option<String> },
    /// Instant spoken/shown answer computed locally (math, units, time, battery, etc.).
    Answer(String),
    /// Read clipboard aloud or report it.
    ReadClipboard,
    /// Save screenshot to Pictures / Desktop.
    TakeScreenshot,
    /// Lock the workstation.
    LockScreen,
    /// Set a timer or reminder (seconds from now, label).
    Remind { in_secs: u64, text: String },
    /// List active timers/reminders.
    ListReminders,
    /// Cancel all timers/reminders or a matching one.
    CancelReminders,
    /// Persist a personal fact in memory.toml.
    Remember(String),
    /// Forget a fact matching query.
    Forget(String),
    /// List remembered facts.
    ListMemory,
    /// Save the last successful task as a named routine.
    SaveRoutine(String),
    /// Instant local catch-me-up briefing.
    Briefing,
    /// Style/control Glide's own on-screen reply card (size, color, bold, underline, pin, hide, copy).
    Output(OutputPatch),
    /// Toggle optional spoken audio replies on or off.
    SetAudio(bool),
    /// Start or stop Gemini Live trial session hands-free.
    SetLive(bool),
    Stop,
}

impl Local {
    pub fn describe(&self) -> String {
        match self {
            Local::OpenApp(a) => format!("Opening {a}"),
            Local::OpenUrl { url, browser } => match browser {
                Some(b) => format!("Opening {url} in {b}"),
                None => format!("Opening {url}"),
            },
            Local::OpenPath(p) => format!("Opening {p}"),
            Local::Keys { what, .. } => what.clone(),
            Local::Type { text, .. } => format!("Typing \"{}\"", crate::plan::clip(text, 40)),
            Local::Scroll(n) => if *n > 0 { "Scrolling down".into() } else { "Scrolling up".into() },
            Local::Focus(w) => format!("Switching to {w}"),
            Local::Click { target, .. } => format!("Clicking {target}"),
            Local::Window { op, target } => {
                let verb = match op {
                    WinOp::Minimize => "Minimizing",
                    WinOp::Maximize => "Maximizing",
                    WinOp::SnapLeft => "Snapping left",
                    WinOp::SnapRight => "Snapping right",
                    WinOp::Close => "Closing",
                };
                match target {
                    Some(t) => format!("{verb} {t}"),
                    None => verb.into(),
                }
            }
            Local::Answer(a) => a.clone(),
            Local::ReadClipboard => "Reading clipboard".into(),
            Local::TakeScreenshot => "Saving screenshot".into(),
            Local::LockScreen => "Locking screen".into(),
            Local::Remind { in_secs, text } => format!("Timer set ({}) for {text}", format_duration(*in_secs)),
            Local::ListReminders => "Checking reminders".into(),
            Local::CancelReminders => "Clearing reminders".into(),
            Local::Remember(f) => format!("Remembered: {}", crate::plan::clip(f, 50)),
            Local::Forget(q) => format!("Forgot matching \"{q}\""),
            Local::ListMemory => "Checking memory".into(),
            Local::SaveRoutine(n) => format!("Saved routine \"{n}\""),
            Local::Briefing => "Preparing your briefing".into(),
            Local::Output(p) => {
                if p.hide {
                    "Hid output".into()
                } else if p.copy {
                    "Copied output".into()
                } else if p.reset {
                    "Reset output style".into()
                } else {
                    "Updated output".into()
                }
            }
            Local::SetAudio(on) => if *on { "Audio replies on".into() } else { "Audio replies off (text only)".into() },
            Local::SetLive(on) => if *on { "Starting Gemini Live session".into() } else { "Stopping Gemini Live session".into() },
            Local::Stop => "Stopped".into(),
        }
    }
}

const BROWSERS: &[&str] = &["chrome", "google chrome", "firefox", "brave", "edge", "microsoft edge", "chromium", "opera", "vivaldi", "librewolf"];

pub fn clean(utt: &str) -> String {
    let mut t = utt.trim().trim_end_matches(['.', '!', '?']).trim().to_lowercase();
    for p in [
        "hey glide", "ok glide", "okay glide", "glide", "jarvis", "hey", "please", "can i", "can you",
        "could you", "would you", "will you", "can you please", "please", "i need you to", "i want you to",
        "i want to", "go ahead and", "just", "now",
    ] {
        if let Some(rest) = t.strip_prefix(p) {
            if rest.is_empty() || rest.starts_with([' ', ',']) {
                t = rest.trim_start_matches([',', ' ']).to_string();
            }
        }
    }
    t = t.trim_end_matches(" please").trim_end_matches(" for me").trim().to_string();
    t
}

/// Split "open firefox and then search for cats" into ("open firefox", Some("search for cats")).
pub fn split_first(utt: &str) -> (String, Option<String>) {
    let low = utt.to_lowercase();
    for sep in [", and then ", " and then ", ", then ", " then ", ", and ", " and "] {
        if let Some(i) = find_unquoted(&low, sep) {
            let first = utt[..i].trim().to_string();
            let rest = utt[i + sep.len()..].trim().to_string();
            if !first.is_empty() && !rest.is_empty() {
                return (first, Some(rest));
            }
        }
    }
    (utt.trim().to_string(), None)
}

/// Split a multi-step command into sequential clauses ("open firefox, go to github, and search glide")
/// while respecting quoted text and not breaking math or "search for cats and dogs".
pub fn split_clauses(utt: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = utt.trim().to_string();
    for _ in 0..8 {
        let low = cur.to_lowercase();
        let mut best: Option<(usize, usize)> = None;
        for sep in [", and then ", " and then ", ", then ", " then ", ", and ", " and ", ", "] {
            if let Some(i) = find_unquoted(&low, sep) {
                let left = cur[..i].trim();
                let right = cur[i + sep.len()..].trim();
                if left.is_empty() || right.is_empty() {
                    continue;
                }
                // don't split "search for cats and dogs" or comma phrases unless right side looks like a fresh action
                if matches!(sep, " and " | ", ") && !looks_like_clause_start(right) {
                    continue;
                }
                // pick the earliest separator left-to-right (prefer longer separator at same position)
                if best.map(|(bi, bl)| i < bi || (i == bi && sep.len() > bl)).unwrap_or(true) {
                    best = Some((i, sep.len()));
                }
            }
        }
        match best {
            Some((i, len)) => {
                out.push(cur[..i].trim().to_string());
                cur = cur[i + len..].trim().to_string();
            }
            None => break,
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn find_unquoted(s: &str, pat: &str) -> Option<usize> {
    let mut in_q = false;
    let bytes = s.as_bytes();
    let pbytes = pat.as_bytes();
    if pbytes.is_empty() || bytes.len() < pbytes.len() {
        return None;
    }
    for i in 0..=bytes.len() - pbytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            in_q = !in_q;
            continue;
        }
        if !in_q && &bytes[i..i + pbytes.len()] == pbytes {
            return Some(i);
        }
    }
    None
}

fn looks_like_clause_start(s: &str) -> bool {
    let w = clean(s);
    let first = w.split_whitespace().next().unwrap_or("");
    matches!(
        first,
        "open" | "launch" | "start" | "go" | "visit" | "navigate" | "search" | "google" | "play" | "watch"
            | "type" | "dictate" | "press" | "click" | "tap" | "double" | "right" | "scroll" | "switch"
            | "focus" | "close" | "minimize" | "maximize" | "snap" | "copy" | "paste" | "save" | "undo"
            | "refresh" | "reload" | "new" | "next" | "previous" | "mute" | "unmute" | "turn" | "volume"
            | "remind" | "set" | "remember" | "take" | "lock" | "find" | "look"
    )
}

fn strip_browser(x: &str) -> (String, Option<String>) {
    for b in BROWSERS {
        for pat in [format!(" in {b}"), format!(" on {b}"), format!(" using {b}"), format!(" with {b}")] {
            if let Some(i) = x.find(&pat) {
                if i + pat.len() == x.len() {
                    return (x[..i].trim().to_string(), Some(b.to_string()));
                }
            }
        }
    }
    (x.to_string(), None)
}

fn looks_like_path(x: &str) -> bool {
    x.starts_with('/')
        || x.starts_with("~/")
        || (x.len() > 2 && x.as_bytes()[1] == b':' && x.contains('\\'))
        || ["downloads", "documents", "desktop", "pictures", "music", "videos", "home"]
            .iter()
            .any(|w| x == *w || x == format!("my {w}") || x == format!("{w} folder") || x == format!("my {w} folder"))
}

pub fn format_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 && m > 0 {
        format!("{h}h {m}m")
    } else if h > 0 {
        format!("{h}h")
    } else if m > 0 && s > 0 {
        format!("{m}m {s}s")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

/// Parse durations like "5 minutes", "1 hour 30 minutes", "45 seconds", "2m", "1.5 hours".
pub fn parse_duration_secs(s: &str) -> Option<u64> {
    let words: Vec<&str> = s.split_whitespace().collect();
    let mut total = 0.0f64;
    let mut found = false;
    let mut i = 0;
    while i < words.len() {
        let w = words[i].trim_matches([',', '.']);
        // compact forms: "5m", "30s", "2h"
        if let Some(n) = w.strip_suffix("ms") {
            let _ = n;
        } else if let Some(n) = w.strip_suffix('s').and_then(|x| x.parse::<f64>().ok()) {
            total += n;
            found = true;
            i += 1;
            continue;
        } else if let Some(n) = w.strip_suffix('m').and_then(|x| x.parse::<f64>().ok()) {
            total += n * 60.0;
            found = true;
            i += 1;
            continue;
        } else if let Some(n) = w.strip_suffix('h').and_then(|x| x.parse::<f64>().ok()) {
            total += n * 3600.0;
            found = true;
            i += 1;
            continue;
        }
        let num = w.parse::<f64>().ok().or_else(|| word_number(w));
        if let (Some(n), Some(unit)) = (num, words.get(i + 1)) {
            let u = unit.trim_matches([',', '.']);
            let mult = match u {
                "second" | "seconds" | "sec" | "secs" => Some(1.0),
                "minute" | "minutes" | "min" | "mins" => Some(60.0),
                "hour" | "hours" | "hr" | "hrs" => Some(3600.0),
                _ => None,
            };
            if let Some(m) = mult {
                total += n * m;
                found = true;
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    if found && total >= 1.0 && total <= 86400.0 * 7.0 {
        Some(total.round() as u64)
    } else {
        None
    }
}

fn word_number(w: &str) -> Option<f64> {
    Some(match w {
        "a" | "an" | "one" => 1.0,
        "two" => 2.0,
        "three" => 3.0,
        "four" => 4.0,
        "five" => 5.0,
        "six" => 6.0,
        "seven" => 7.0,
        "eight" => 8.0,
        "nine" => 9.0,
        "ten" => 10.0,
        "fifteen" => 15.0,
        "twenty" => 20.0,
        "thirty" => 30.0,
        "forty" => 40.0,
        "forty-five" => 45.0,
        "sixty" => 60.0,
        "half" => 0.5,
        _ => return None,
    })
}

/// Instant local math & unit conversion evaluator ("15% of 80", "245 * 18", "100 km to miles").
pub fn eval_math_or_units(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_end_matches('?').trim().to_lowercase();
    for p in ["what is ", "what's ", "whats ", "calculate ", "compute ", "convert ", "how much is ", "how many is "] {
        if let Some(r) = s.strip_prefix(p) {
            s = r.trim().to_string();
        }
    }
    // percentage: "15% of 80" or "15 percent of 80"
    let s_pct = s.replace(" percent ", "% ");
    if let Some((a, b)) = s_pct.split_once("% of ") {
        if let (Ok(p), Ok(v)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
            return Some(format_num(v * p / 100.0));
        }
    }
    // unit conversions: "<num> <u1> to/in <u2>"
    let u_s = s.replace(" into ", " to ").replace(" in ", " to ");
    if let Some((left, right)) = u_s.split_once(" to ") {
        let mut lp = left.split_whitespace();
        if let (Some(num_s), Some(u1)) = (lp.next(), lp.next()) {
            let u2 = right.trim();
            if lp.next().is_none() {
                if let Ok(val) = num_s.parse::<f64>() {
                    if let Some((res, label)) = convert_unit(val, u1, u2) {
                        return Some(format!("{} {label}", format_num(res)));
                    }
                }
            }
        }
    }
    // spoken operators -> symbols
    let expr = s
        .replace(" plus ", " + ")
        .replace(" minus ", " - ")
        .replace(" times ", " * ")
        .replace(" multiplied by ", " * ")
        .replace(" divided by ", " / ")
        .replace(" over ", " / ")
        .replace('×', "*")
        .replace('÷', "/");
    // must contain an arithmetic operator and only valid math chars
    if !expr.chars().any(|c| matches!(c, '+' | '-' | '*' | '/')) {
        return None;
    }
    if !expr.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | '*' | '/' | '(' | ')' | ' ')) {
        return None;
    }
    let val = eval_expr(&expr)?;
    if !val.is_finite() {
        return None;
    }
    Some(format_num(val))
}

fn format_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn convert_unit(v: f64, u1: &str, u2: &str) -> Option<(f64, &'static str)> {
    let norm_u = |u: &str| match u {
        "c" | "celsius" | "°c" => "c",
        "f" | "fahrenheit" | "°f" => "f",
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => "km",
        "mi" | "mile" | "miles" => "mi",
        "m" | "meter" | "meters" | "metre" | "metres" => "m",
        "ft" | "foot" | "feet" => "ft",
        "cm" | "centimeter" | "centimeters" => "cm",
        "in" | "inch" | "inches" => "in",
        "kg" | "kilogram" | "kilograms" | "kilo" | "kilos" => "kg",
        "lb" | "lbs" | "pound" | "pounds" => "lb",
        "gb" | "gigabyte" | "gigabytes" => "gb",
        "mb" | "megabyte" | "megabytes" => "mb",
        _ => "",
    };
    match (norm_u(u1), norm_u(u2)) {
        ("c", "f") => Some((v * 9.0 / 5.0 + 32.0, "°F")),
        ("f", "c") => Some(((v - 32.0) * 5.0 / 9.0, "°C")),
        ("km", "mi") => Some((v * 0.621371, "miles")),
        ("mi", "km") => Some((v * 1.60934, "km")),
        ("m", "ft") => Some((v * 3.28084, "feet")),
        ("ft", "m") => Some((v * 0.3048, "meters")),
        ("cm", "in") => Some((v / 2.54, "inches")),
        ("in", "cm") => Some((v * 2.54, "cm")),
        ("kg", "lb") => Some((v * 2.20462, "lbs")),
        ("lb", "kg") => Some((v * 0.453592, "kg")),
        ("gb", "mb") => Some((v * 1024.0, "MB")),
        ("mb", "gb") => Some((v / 1024.0, "GB")),
        _ => None,
    }
}

/// Tiny recursive-descent arithmetic parser (supports +, -, *, /, parentheses).
fn eval_expr(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut pos = 0usize;
    let v = parse_add(bytes, &mut pos)?;
    skip_ws(bytes, &mut pos);
    if pos == bytes.len() {
        Some(v)
    } else {
        None
    }
}

fn skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && b[*pos] == b' ' {
        *pos += 1;
    }
}

fn parse_add(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut v = parse_mul(b, pos)?;
    loop {
        skip_ws(b, pos);
        if *pos >= b.len() {
            break;
        }
        match b[*pos] {
            b'+' => {
                *pos += 1;
                v += parse_mul(b, pos)?;
            }
            b'-' => {
                *pos += 1;
                v -= parse_mul(b, pos)?;
            }
            _ => break,
        }
    }
    Some(v)
}

fn parse_mul(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut v = parse_atom(b, pos)?;
    loop {
        skip_ws(b, pos);
        if *pos >= b.len() {
            break;
        }
        match b[*pos] {
            b'*' => {
                *pos += 1;
                v *= parse_atom(b, pos)?;
            }
            b'/' => {
                *pos += 1;
                let d = parse_atom(b, pos)?;
                if d == 0.0 {
                    return None;
                }
                v /= d;
            }
            _ => break,
        }
    }
    Some(v)
}

fn parse_atom(b: &[u8], pos: &mut usize) -> Option<f64> {
    skip_ws(b, pos);
    if *pos >= b.len() {
        return None;
    }
    if b[*pos] == b'-' {
        *pos += 1;
        return Some(-parse_atom(b, pos)?);
    }
    if b[*pos] == b'(' {
        *pos += 1;
        let v = parse_add(b, pos)?;
        skip_ws(b, pos);
        if *pos < b.len() && b[*pos] == b')' {
            *pos += 1;
            return Some(v);
        }
        return None;
    }
    let start = *pos;
    let mut dot = false;
    while *pos < b.len() && (b[*pos].is_ascii_digit() || (!dot && b[*pos] == b'.')) {
        if b[*pos] == b'.' {
            dot = true;
        }
        *pos += 1;
    }
    if *pos == start {
        return None;
    }
    std::str::from_utf8(&b[start..*pos]).ok()?.parse::<f64>().ok()
}

/// Fast local system info queries (time, date, battery).
fn local_info(t: &str) -> Option<String> {
    match t {
        "what time is it" | "whats the time" | "what's the time" | "current time" | "time" => {
            #[cfg(not(windows))]
            let out = std::process::Command::new("date").arg("+%I:%M %p").output().ok();
            #[cfg(windows)]
            let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", "Get-Date -Format 'h:mm tt'"]).output().ok();
            let s = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            if !s.is_empty() {
                return Some(format!("It's {}.", s.trim_start_matches('0')));
            }
        }
        "what's today's date" | "whats todays date" | "what is the date" | "what day is it" | "today's date" | "todays date" => {
            #[cfg(not(windows))]
            let out = std::process::Command::new("date").arg("+%A, %B %e, %Y").output().ok();
            #[cfg(windows)]
            let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", "Get-Date -Format 'dddd, MMMM d, yyyy'"]).output().ok();
            let s = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
            if !s.is_empty() {
                return Some(format!("Today is {s}."));
            }
        }
        "battery" | "battery level" | "how much battery" | "what's my battery" | "whats my battery" | "check battery" => {
            #[cfg(target_os = "linux")]
            {
                for bat in ["BAT0", "BAT1"] {
                    let p = format!("/sys/class/power_supply/{bat}/capacity");
                    if let Ok(cap) = std::fs::read_to_string(&p) {
                        let st = std::fs::read_to_string(format!("/sys/class/power_supply/{bat}/status")).unwrap_or_default();
                        return Some(format!("Battery is at {}% ({}).", cap.trim(), st.trim().to_lowercase()));
                    }
                }
            }
        }
        _ => {}
    }
    None
}

/// URL-encode a search query cleanly without extra crates.
fn url_encode_query(q: &str) -> String {
    let mut out = String::with_capacity(q.len() * 2);
    for b in q.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Instant 0 ms direct web searches ("open youtube and search lo-fi music",
/// "search google for rust tutorials", "search the web for today's weather").
pub fn parse_direct_search(utt: &str) -> Option<Local> {
    let t = clean(utt);
    let yt_prefixes = [
        "open youtube and search for ",
        "open youtube and search ",
        "open youtube and look up ",
        "open youtube and find ",
        "open youtube and play ",
        "search youtube for ",
        "search on youtube for ",
        "search youtube ",
        "youtube search ",
        "youtube ",
    ];
    for p in yt_prefixes {
        if let Some(q) = t.strip_prefix(p) {
            let q = q.trim();
            if !q.is_empty() && q.len() <= 120 {
                return Some(Local::OpenUrl {
                    url: format!("https://www.youtube.com/results?search_query={}", url_encode_query(q)),
                    browser: None,
                });
            }
        }
    }
    let google_prefixes = [
        "search the web for ",
        "search web for ",
        "search google for ",
        "search on google for ",
        "open google and search for ",
        "open google and search ",
        "google ",
    ];
    for p in google_prefixes {
        if let Some(q) = t.strip_prefix(p) {
            let q = q.trim();
            if !q.is_empty() && q.len() <= 140 {
                return Some(Local::OpenUrl {
                    url: format!("https://www.google.com/search?q={}", url_encode_query(q)),
                    browser: None,
                });
            }
        }
    }
    for p in ["search github for ", "open github and search for ", "open github and search "] {
        if let Some(q) = t.strip_prefix(p) {
            let q = q.trim();
            if !q.is_empty() {
                return Some(Local::OpenUrl {
                    url: format!("https://github.com/search?q={}", url_encode_query(q)),
                    browser: None,
                });
            }
        }
    }
    for p in ["search wikipedia for ", "wikipedia "] {
        if let Some(q) = t.strip_prefix(p) {
            let q = q.trim();
            if !q.is_empty() {
                return Some(Local::OpenUrl {
                    url: format!("https://en.wikipedia.org/w/index.php?search={}", url_encode_query(q)),
                    browser: None,
                });
            }
        }
    }
    None
}

pub fn parse(utt: &str) -> Option<Local> {
    if let Some(s) = parse_direct_search(utt) {
        return Some(s);
    }
    let t = clean(utt);
    if t.is_empty() {
        return None;
    }
    if matches!(t.as_str(), "stop" | "cancel" | "never mind" | "nevermind" | "stop it" | "abort") {
        return Some(Local::Stop);
    }
    if matches!(t.as_str(), "catch me up" | "daily briefing" | "my briefing" | "status report" | "morning briefing") {
        return Some(Local::Briefing);
    }
    if matches!(t.as_str(), "read clipboard" | "what's on my clipboard" | "whats on my clipboard" | "what did i copy") {
        return Some(Local::ReadClipboard);
    }
    if matches!(t.as_str(), "take a screenshot" | "take screenshot" | "screenshot" | "capture screen") {
        return Some(Local::TakeScreenshot);
    }
    if matches!(t.as_str(), "lock screen" | "lock my computer" | "lock the computer" | "lock pc") {
        return Some(Local::LockScreen);
    }
    if matches!(t.as_str(), "list reminders" | "my reminders" | "what timers are running" | "show timers" | "show reminders") {
        return Some(Local::ListReminders);
    }
    if matches!(t.as_str(), "cancel timer" | "cancel timers" | "clear timers" | "cancel reminders" | "clear reminders") {
        return Some(Local::CancelReminders);
    }
    if matches!(t.as_str(), "what do you remember" | "what do you remember about me" | "show memory" | "list memory") {
        return Some(Local::ListMemory);
    }
    // Optional spoken audio reply toggles
    if matches!(
        t.as_str(),
        "mute voice" | "mute replies" | "turn off audio replies" | "turn off voice replies" | "no audio" | "text only" | "silent mode" | "be quiet" | "stop talking"
    ) {
        return Some(Local::SetAudio(false));
    }
    if matches!(
        t.as_str(),
        "unmute voice" | "unmute replies" | "turn on audio replies" | "turn on voice replies" | "speak replies" | "talk back"
    ) {
        return Some(Local::SetAudio(true));
    }
    if matches!(t.as_str(), "start live" | "go live" | "live mode" | "start live mode" | "turn on live mode" | "connect live") {
        return Some(Local::SetLive(true));
    }
    if matches!(t.as_str(), "stop live" | "end live" | "leave live" | "exit live mode" | "turn off live mode" | "disconnect live") {
        return Some(Local::SetLive(false));
    }
    // Instant local styling/control over Glide's on-screen reply card (0 ms, $0)
    if let Some(patch) = parse_output_style(&t) {
        return Some(Local::Output(patch));
    }
    // remember / forget / save routine
    for p in ["remember that ", "remember "] {
        if let Some(rest) = t.strip_prefix(p) {
            if !rest.is_empty() && !rest.starts_with("to ") {
                let start = utt.to_lowercase().find(rest).unwrap_or(utt.len() - rest.len());
                let fact = utt[start..].trim().trim_end_matches('.').to_string();
                return Some(Local::Remember(fact));
            }
        }
    }
    if let Some(rest) = t.strip_prefix("forget ") {
        let q = rest.trim_start_matches("that ").trim();
        if !q.is_empty() {
            return Some(Local::Forget(q.to_string()));
        }
    }
    for p in ["save that as ", "save this as ", "save routine ", "save as routine "] {
        if let Some(name) = t.strip_prefix(p) {
            let name = name.trim_matches(['"', '\'', ' ']);
            if !name.is_empty() {
                return Some(Local::SaveRoutine(name.to_string()));
            }
        }
    }
    // timers & reminders: "set a timer for 5 minutes", "remind me in 10 minutes to check the build"
    if let Some(rem) = parse_reminder(&t) {
        return Some(rem);
    }
    // local instant math / units / time / battery
    if let Some(ans) = eval_math_or_units(&t) {
        return Some(Local::Answer(ans));
    }
    if let Some(info) = local_info(&t) {
        return Some(Local::Answer(info));
    }

    let key = |k: &str, w: &str| Some(Local::Keys { keys: k.into(), what: w.into() });
    match t.as_str() {
        "go back" | "back" => return key("alt+left", "Going back"),
        "go forward" | "forward" => return key("alt+right", "Going forward"),
        "refresh" | "reload" | "refresh the page" | "reload the page" | "refresh page" | "reload page" => return key("f5", "Reloading"),
        "new tab" | "open a new tab" | "open new tab" => return key("ctrl+t", "New tab"),
        "close tab" | "close the tab" | "close this tab" => return key("ctrl+w", "Closing the tab"),
        "next tab" => return key("ctrl+tab", "Next tab"),
        "previous tab" | "last tab" => return key("ctrl+shift+tab", "Previous tab"),
        "reopen tab" | "reopen closed tab" | "reopen the closed tab" => return key("ctrl+shift+t", "Reopening the tab"),
        "close window" | "close this window" | "close the window" | "close this app" | "close the app" => {
            return Some(Local::Window { op: WinOp::Close, target: None });
        }
        "minimize" | "minimize window" | "minimize this window" | "minimize this" => {
            return Some(Local::Window { op: WinOp::Minimize, target: None });
        }
        "maximize" | "maximize window" | "maximize this window" | "maximize this" => {
            return Some(Local::Window { op: WinOp::Maximize, target: None });
        }
        "snap left" | "move window left" | "put window on the left" | "left half" => {
            return Some(Local::Window { op: WinOp::SnapLeft, target: None });
        }
        "snap right" | "move window right" | "put window on the right" | "right half" => {
            return Some(Local::Window { op: WinOp::SnapRight, target: None });
        }
        "copy" | "copy that" | "copy this" => return key("ctrl+c", "Copied"),
        "paste" | "paste it" | "paste that" => return key("ctrl+v", "Pasted"),
        "cut" => return key("ctrl+x", "Cut"),
        "undo" | "undo that" => return key("ctrl+z", "Undone"),
        "redo" => return key("ctrl+y", "Redone"),
        "select all" => return key("ctrl+a", "Selected all"),
        "press enter" | "hit enter" => return key("enter", "Enter"),
        "press escape" | "hit escape" | "press esc" => return key("escape", "Escape"),
        "save" | "save it" | "save this" | "save the file" => return key("ctrl+s", "Saving"),
        "find" | "find on page" => return key("ctrl+f", "Find"),
        "zoom in" => return key("ctrl+plus", "Zooming in"),
        "zoom out" => return key("ctrl+minus", "Zooming out"),
        "reset zoom" => return key("ctrl+0", "Zoom reset"),
        "full screen" | "fullscreen" => return key("f11", "Full screen"),
        "volume up" | "turn it up" | "turn volume up" | "turn the volume up" | "louder" => return key("volume_up", "Volume up"),
        "volume down" | "turn it down" | "turn volume down" | "turn the volume down" | "quieter" => return key("volume_down", "Volume down"),
        "mute" | "unmute" | "mute volume" => return key("mute", "Mute toggled"),
        "play" | "pause" | "play pause" | "resume" => return key("play_pause", "Play/pause"),
        "next song" | "next track" | "skip" | "skip song" => return key("next", "Next track"),
        "previous song" | "previous track" => return key("prev", "Previous track"),
        "show desktop" => return key(if cfg!(windows) { "super+d" } else { "ctrl+alt+d" }, "Showing the desktop"),
        "switch window" | "switch windows" => return key("alt+tab", "Switching windows"),
        "scroll down" | "page down" => return Some(Local::Scroll(5)),
        "scroll up" | "page up" => return Some(Local::Scroll(-5)),
        "scroll down a lot" | "scroll to the bottom" => return Some(Local::Scroll(25)),
        "scroll up a lot" | "scroll to the top" => return Some(Local::Scroll(-25)),
        _ => {}
    }

    // window ops on a named window: "close firefox", "minimize spotify", "snap chrome left"
    for (p, op) in [("close ", WinOp::Close), ("minimize ", WinOp::Minimize), ("maximize ", WinOp::Maximize)] {
        if let Some(rest) = t.strip_prefix(p) {
            let name = rest.trim_start_matches("the ").trim_end_matches(" window").trim();
            if !name.is_empty() && name != "tab" && crate::wm::find(name).is_some() {
                return Some(Local::Window { op, target: Some(name.to_string()) });
            }
        }
    }

    // direct click via a11y or fast Decision API ("click Compose", "hit subscribe", "tap Play", "select dark mode")
    for (p, btn, n) in [
        ("double click ", "left", 2),
        ("double-click ", "left", 2),
        ("right click ", "right", 1),
        ("right-click ", "right", 1),
        ("click on ", "left", 1),
        ("click ", "left", 1),
        ("tap on ", "left", 1),
        ("tap ", "left", 1),
        ("hit ", "left", 1),
        ("select ", "left", 1),
    ] {
        if let Some(rest) = t.strip_prefix(p) {
            let target = rest.trim_start_matches("the ").trim();
            // avoid catching vague ordinal references like "click the second one" (needs session context / AI)
            let vague = ["first ", "second ", "third ", "fourth ", "last ", "next ", "that ", "this ", "it"]
                .iter()
                .any(|v| target == v.trim() || target.starts_with(v));
            if !target.is_empty() && !vague && target.split_whitespace().count() <= 5 {
                return Some(Local::Click { target: target.to_string(), button: btn.into(), n });
            }
        }
    }

    // keep original casing for text the user dictates
    let original = utt.trim();
    for p in ["type ", "dictate "] {
        if let Some(rest) = t.strip_prefix(p) {
            if ["a reply", "an email", "a message", "a note", "a letter", "an answer", "a response", "a comment"]
                .iter()
                .any(|w| rest.starts_with(w))
            {
                break; // that is a writing task for the model, not dictation
            }
            let start = original.to_lowercase().find(rest).unwrap_or(original.len() - rest.len());
            let mut text = original[start..].trim().to_string();
            let mut enter = false;
            for suffix in [" and press enter", " and hit enter", " then press enter"] {
                if text.to_lowercase().ends_with(suffix) {
                    text.truncate(text.len() - suffix.len());
                    enter = true;
                }
            }
            let text = text.trim_matches(['"', '\'']).to_string();
            if !text.is_empty() {
                return Some(Local::Type { text, enter });
            }
        }
    }
    if let Some(rest) = t.strip_prefix("press ") {
        let keys = rest.replace(" plus ", "+").replace(" and ", "+").replace("control", "ctrl").replace(' ', "+");
        if keys.split('+').all(|k| crate::input::parse_key(k).is_some()) {
            return Some(Local::Keys { what: format!("Pressing {rest}"), keys });
        }
    }
    // search
    for p in ["search the web for ", "search for ", "search ", "google ", "look up ", "find me "] {
        if let Some(rest) = t.strip_prefix(p) {
            let (rest, browser) = strip_browser(rest);
            let mut engine = "google";
            let mut q = rest.clone();
            for e in ["youtube", "spotify", "reddit", "google maps", "maps", "stackoverflow", "stack overflow", "google", "bing", "amazon", "github", "wikipedia", "duckduckgo"] {
                if let Some(x) = q.strip_suffix(&format!(" on {e}")) {
                    engine = e;
                    q = x.to_string();
                    break;
                } else if let Some(x) = q.strip_prefix(&format!("{e} for ")) {
                    engine = e;
                    q = x.to_string();
                    break;
                }
            }
            let q = q.trim_start_matches("for ").trim();
            if !q.is_empty() && q.split_whitespace().count() <= 14 {
                return Some(Local::OpenUrl { url: apps::search_url(engine, q), browser });
            }
        }
    }
    for p in ["play ", "watch "] {
        if let Some(rest) = t.strip_prefix(p) {
            if let Some(q) = rest.strip_suffix(" on youtube") {
                return Some(Local::OpenUrl { url: apps::search_url("youtube", q), browser: None });
            }
            if let Some(q) = rest.strip_suffix(" on spotify") {
                return Some(Local::OpenUrl { url: apps::search_url("spotify", q), browser: None });
            }
        }
    }
    for p in ["switch to ", "go to the ", "focus "] {
        if let Some(rest) = t.strip_prefix(p) {
            let name = rest.trim_end_matches(" window").trim();
            if let Some(w) = crate::wm::find(name) {
                return Some(Local::Focus(w.title));
            }
        }
    }
    for p in ["go to ", "visit ", "navigate to ", "take me to "] {
        if let Some(rest) = t.strip_prefix(p) {
            let (rest, browser) = strip_browser(rest);
            if let Some(url) = apps::site(&rest) {
                return Some(Local::OpenUrl { url, browser });
            }
        }
    }
    for p in ["open up ", "open ", "launch ", "start ", "run ", "bring up "] {
        if let Some(rest) = t.strip_prefix(p) {
            let (rest, browser) = strip_browser(rest.trim_start_matches("the ").trim_start_matches("my "));
            let rest = rest.trim_end_matches(" app").trim_end_matches(" application").trim().to_string();
            if rest.is_empty() {
                return None;
            }
            if looks_like_path(&rest) {
                return Some(Local::OpenPath(rest));
            }
            // "open youtube" (a site) beats an app with a similar name, unless a browser was named as the app
            if BROWSERS.contains(&rest.as_str()) {
                if apps::find(&rest).is_some() {
                    return Some(Local::OpenApp(rest));
                }
                return None;
            }
            if let Some(url) = apps::site(&rest) {
                return Some(Local::OpenUrl { url, browser });
            }
            if browser.is_none() && apps::find(&rest).is_some() {
                return Some(Local::OpenApp(rest));
            }
            return None;
        }
    }
    None
}

fn parse_reminder(t: &str) -> Option<Local> {
    // "remind me in 10 minutes to check the build" / "remind me to stretch in 20 minutes"
    if let Some(rest) = t.strip_prefix("remind me ").or_else(|| t.strip_prefix("set a reminder ")) {
        if let Some((dur_part, msg_part)) = rest.strip_prefix("in ").and_then(|r| r.split_once(" to ")) {
            if let Some(secs) = parse_duration_secs(dur_part) {
                return Some(Local::Remind { in_secs: secs, text: msg_part.trim().to_string() });
            }
        }
        if let Some((msg_part, dur_part)) = rest.strip_prefix("to ").and_then(|r| r.rsplit_once(" in ")) {
            if let Some(secs) = parse_duration_secs(dur_part) {
                return Some(Local::Remind { in_secs: secs, text: msg_part.trim().to_string() });
            }
        }
    }
    // "set a timer for 5 minutes" / "timer 3 minutes for tea" / "set a 5 minute timer"
    for p in ["set a timer for ", "set timer for ", "start a timer for ", "timer for ", "timer "] {
        if let Some(rest) = t.strip_prefix(p) {
            if let Some((dur_part, label)) = rest.split_once(" for ") {
                if let Some(secs) = parse_duration_secs(dur_part) {
                    return Some(Local::Remind { in_secs: secs, text: label.trim().to_string() });
                }
            }
            if let Some(secs) = parse_duration_secs(rest) {
                return Some(Local::Remind { in_secs: secs, text: "Timer".into() });
            }
        }
    }
    if let Some(rest) = t.strip_prefix("set a ").or_else(|| t.strip_prefix("start a ")) {
        if let Some(dur_part) = rest.strip_suffix(" timer") {
            if let Some(secs) = parse_duration_secs(dur_part) {
                return Some(Local::Remind { in_secs: secs, text: "Timer".into() });
            }
        }
    }
    None
}

/// Parse a color name or `#RRGGBB` hex into RGB.
pub fn parse_color(s: &str) -> Option<[u8; 3]> {
    let t = s.trim().to_lowercase();
    if let Some(hex) = t.strip_prefix('#') {
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some([r, g, b]);
        }
    }
    Some(match t.as_str() {
        "red" | "crimson" => [248, 113, 113],
        "green" | "emerald" | "lime" => [74, 222, 128],
        "blue" | "sky" => [96, 165, 250],
        "cyan" | "aqua" | "teal" => [34, 211, 238],
        "yellow" | "gold" | "amber" => [250, 204, 21],
        "orange" => [251, 146, 60],
        "purple" | "violet" | "lavender" => [167, 139, 250],
        "pink" | "rose" | "magenta" => [244, 114, 182],
        "white" => [255, 255, 255],
        "black" | "dark" => [20, 22, 34],
        "gray" | "grey" | "silver" => [180, 186, 204],
        _ => return None,
    })
}

/// Instant local parser for controlling Glide's on-screen output card:
/// "make the text bigger", "make it cyan and bold", "hide reply", "pin output", "copy reply".
fn parse_output_style(t: &str) -> Option<OutputPatch> {
    if matches!(t, "hide reply" | "hide output" | "close reply" | "close output" | "dismiss reply" | "clear output" | "hide card") {
        return Some(OutputPatch { hide: true, ..Default::default() });
    }
    if matches!(t, "copy reply" | "copy the reply" | "copy output" | "copy the output" | "copy answer" | "copy the answer") {
        return Some(OutputPatch { copy: true, ..Default::default() });
    }
    if matches!(t, "pin reply" | "pin output" | "pin it" | "keep this on screen") {
        return Some(OutputPatch { pin: Some(true), ..Default::default() });
    }
    if matches!(t, "unpin reply" | "unpin output" | "unpin it") {
        return Some(OutputPatch { pin: Some(false), ..Default::default() });
    }
    if matches!(t, "reset style" | "reset text" | "normal text" | "default style" | "reset output style") {
        return Some(OutputPatch { reset: true, ..Default::default() });
    }
    // Require clear styling intent so normal computer commands aren't hijacked
    let style_cue = [
        "make the text", "make text", "make it ", "make the reply", "make reply", "make output", "make the output",
        "text bigger", "text smaller", "font bigger", "font smaller", "bigger text", "smaller text",
        "increase font", "decrease font", "increase text", "decrease text", "change color", "change the color",
        "add color", "text color", "bold text", "bold it", "make bold", "italicize", "monospace",
    ]
    .iter()
    .any(|k| t.contains(k));
    if !style_cue {
        return None;
    }
    // If the user is asking to rewrite/edit content rather than just style it, let the AI handle it
    if ["rewrite", "summarize", "translate", "add a ", "explain", "bullet", "shorter", "longer", "change it to say"].iter().any(|w| t.contains(w)) {
        return None;
    }
    let mut p = OutputPatch::default();
    let mut touched = false;
    if t.contains("huge") || t.contains("giant") || t.contains("extra big") || t.contains("very big") {
        p.size_abs = Some(28.0);
        touched = true;
    } else if t.contains("bigger") || t.contains("larger") || t.contains("increase") || t.contains("big") {
        p.size_delta = 4.0;
        touched = true;
    } else if t.contains("tiny") {
        p.size_abs = Some(12.0);
        touched = true;
    } else if t.contains("smaller") || t.contains("decrease") || t.contains("small") {
        p.size_delta = -3.0;
        touched = true;
    }
    if t.contains("unbold") || t.contains("not bold") {
        p.bold = Some(false);
        touched = true;
    } else if t.contains("bold") {
        p.bold = Some(true);
        touched = true;
    }
    if t.contains("italic") {
        p.italic = Some(true);
        touched = true;
    }
    if t.contains("no underline") || t.contains("remove underline") {
        p.underline = Some(false);
        touched = true;
    } else if t.contains("underline") {
        p.underline = Some(true);
        touched = true;
    }
    if t.contains("mono") || t.contains("code font") {
        p.mono = Some(true);
        touched = true;
    }
    // Match color word or hex
    for w in t.split(|c: char| !c.is_alphanumeric() && c != '#') {
        if let Some(rgb) = parse_color(w) {
            if t.contains("background") || t.contains("bg") {
                p.bg = Some(rgb);
            } else {
                p.color = Some(rgb);
            }
            touched = true;
            break;
        }
    }
    // Generic "add color" with no named color -> default crisp cyan accent
    if !touched && t.contains("add color") {
        p.color = Some([34, 211, 238]);
        touched = true;
    }
    if touched { Some(p) } else { None }
}

/// Instant answers to greetings and thanks, so they never wait for a model.
pub fn small_talk(goal: &str) -> Option<String> {
    let l: String = goal.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '\'').collect();
    let l = l.trim().trim_start_matches("hey glide").trim_start_matches("ok glide").trim_start_matches("glide").trim();
    let l = l.trim_end_matches(" glide").trim();
    let r = match l {
        "" | "hello" | "hi" | "hey" | "hello there" | "hi there" | "hey there" | "yo" => "Hi! What can I do for you?",
        "good morning" => "Good morning! What can I do for you?",
        "good afternoon" => "Good afternoon! What do you need?",
        "good evening" => "Good evening! What do you need?",
        "thanks" | "thank you" | "thanks a lot" | "thank you so much" | "cheers" => "Anytime.",
        "how are you" | "how are you doing" | "how's it going" | "hows it going" => "All systems running. What can I do for you?",
        "who are you" | "what are you" | "what's your name" | "whats your name" => "I'm Glide. I can open apps, browse, click, set timers and remember your preferences. Just say what you need.",
        "what can you do" | "what can you do for me" | "help" => "I can open apps and sites, search, click, type, manage windows, set reminders, save routines and answer questions.",
        "are you there" | "you there" | "are you listening" => "I'm here. Go ahead.",
        _ => return None,
    };
    Some(r.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_commands() {
        assert_eq!(parse("Go back."), Some(Local::Keys { keys: "alt+left".into(), what: "Going back".into() }));
        match parse("please search for rust egui on youtube").unwrap() {
            Local::OpenUrl { url, .. } => assert!(url.contains("youtube.com/results?search_query=rust+egui")),
            o => panic!("{o:?}"),
        }
        match parse("open youtube in firefox").unwrap() {
            Local::OpenUrl { url, browser } => {
                assert_eq!(url, "https://www.youtube.com");
                assert_eq!(browser.as_deref(), Some("firefox"));
            }
            o => panic!("{o:?}"),
        }
        assert_eq!(parse("Type Hello World and press enter"), Some(Local::Type { text: "Hello World".into(), enter: true }));
        assert_eq!(parse("open my downloads"), Some(Local::OpenPath("downloads".into())));
        assert_eq!(parse("write an email to my boss about the report and send it"), None);
        assert_eq!(parse("type a reply to Sam saying I am late"), None);
        assert_eq!(parse("summarize this page"), None);
        let (a, b) = split_first("open firefox and then search for cats");
        assert_eq!(a, "open firefox");
        assert_eq!(b.as_deref(), Some("search for cats"));
    }

    #[test]
    fn multi_clause_and_new_locals() {
        let cs = split_clauses("open firefox, go to github, and search for rust");
        assert_eq!(cs, vec!["open firefox", "go to github", "search for rust"]);
        // preserves "cats and dogs" inside a single search query
        let cs2 = split_clauses("search for cats and dogs");
        assert_eq!(cs2, vec!["search for cats and dogs"]);

        assert_eq!(parse("what's 15% of 80?"), Some(Local::Answer("12".into())));
        assert_eq!(parse("calculate (12 + 8) * 3"), Some(Local::Answer("60".into())));
        assert_eq!(parse("convert 100 c to f"), Some(Local::Answer("212 °F".into())));
        assert_eq!(parse("remind me in 5 minutes to check the build"), Some(Local::Remind { in_secs: 300, text: "check the build".into() }));
        assert_eq!(parse("set a timer for 2m for tea"), Some(Local::Remind { in_secs: 120, text: "tea".into() }));
        assert_eq!(parse("remember that I prefer Brave"), Some(Local::Remember("I prefer Brave".into())));
        assert_eq!(parse("click Compose"), Some(Local::Click { target: "compose".into(), button: "left".into(), n: 1 }));
        // vague ordinal click stays with AI for context
        assert_eq!(parse("click the second one"), None);
        assert_eq!(parse("snap left"), Some(Local::Window { op: WinOp::SnapLeft, target: None }));
        assert_eq!(parse("save that as work mode"), Some(Local::SaveRoutine("work mode".into())));
        assert_eq!(parse("turn off audio replies"), Some(Local::SetAudio(false)));
        assert_eq!(parse("turn on audio replies"), Some(Local::SetAudio(true)));
        match parse("make the text bigger and cyan and bold").unwrap() {
            Local::Output(p) => {
                assert!(p.size_delta > 0.0);
                assert_eq!(p.color, Some([34, 211, 238]));
                assert_eq!(p.bold, Some(true));
            }
            o => panic!("{o:?}"),
        }
        assert_eq!(parse("rewrite that in bullet points and make it cyan"), None);
        assert_eq!(
            parse_direct_search("Open YouTube and search lo-fi music"),
            Some(Local::OpenUrl {
                url: "https://www.youtube.com/results?search_query=lo-fi+music".into(),
                browser: None,
            })
        );
    }

    #[test]
    fn greets() {
        assert!(small_talk("Hello").is_some());
        assert!(small_talk("hey glide, how are you?").is_some());
        assert!(small_talk("open firefox").is_none());
    }
}
