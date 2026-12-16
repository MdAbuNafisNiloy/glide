//! Instant commands that need no model at all: opening apps and sites,
//! searches, common shortcuts, scrolling, typing. Zero tokens, zero wait.

use crate::apps;

#[derive(Debug, Clone, PartialEq)]
pub enum Local {
    OpenApp(String),
    OpenUrl { url: String, browser: Option<String> },
    OpenPath(String),
    Keys { keys: String, what: String },
    Type { text: String, enter: bool },
    Scroll(i32),
    Focus(String),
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
            Local::Stop => "Stopped".into(),
        }
    }
}

const BROWSERS: &[&str] = &["chrome", "google chrome", "firefox", "brave", "edge", "microsoft edge", "chromium", "opera", "vivaldi", "librewolf"];

pub fn clean(utt: &str) -> String {
    let mut t = utt.trim().trim_end_matches(['.', '!', '?']).trim().to_lowercase();
    for p in ["hey glide", "ok glide", "okay glide", "glide", "jarvis", "hey", "please", "can i", "can you", "could you", "would you", "will you", "can you please", "please", "i need you to", "i want you to", "i want to", "go ahead and", "just", "now"] {
        if let Some(rest) = t.strip_prefix(p) {
            t = rest.trim_start_matches([',', ' ']).to_string();
        }
    }
    t = t.trim_end_matches(" please").trim_end_matches(" for me").trim().to_string();
    t
}

/// Split "open firefox and then search for cats" into ("open firefox", Some("search for cats")).
pub fn split_first(utt: &str) -> (String, Option<String>) {
    let low = utt.to_lowercase();
    for sep in [", and then ", " and then ", ", then ", " then ", " and "] {
        if let Some(i) = low.find(sep) {
            let first = utt[..i].trim().to_string();
            let rest = utt[i + sep.len()..].trim().to_string();
            if !first.is_empty() && !rest.is_empty() {
                return (first, Some(rest));
            }
        }
    }
    (utt.trim().to_string(), None)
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
    x.starts_with('/') || x.starts_with("~/") || (x.len() > 2 && x.as_bytes()[1] == b':' && x.contains('\\'))
        || ["downloads", "documents", "desktop", "pictures", "music", "videos", "home"].iter().any(|w| x == *w || x == format!("my {w}") || x == format!("{w} folder") || x == format!("my {w} folder"))
}

pub fn parse(utt: &str) -> Option<Local> {
    let t = clean(utt);
    if t.is_empty() {
        return None;
    }
    if matches!(t.as_str(), "stop" | "cancel" | "never mind" | "nevermind" | "stop it" | "abort") {
        return Some(Local::Stop);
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
        "close window" | "close this window" | "close the window" | "close this app" | "close the app" => return key("alt+f4", "Closing the window"),
        "copy" | "copy that" | "copy this" => return key("ctrl+c", "Copied"),
        "paste" | "paste it" | "paste that" => return key("ctrl+v", "Pasted"),
        "cut" => return key("ctrl+x", "Cut"),
        "undo" | "undo that" => return key("ctrl+z", "Undone"),
        "redo" => return key("ctrl+y", "Redone"),
        "select all" => return key("ctrl+a", "Selected all"),
        "save" | "save it" | "save this" | "save the file" => return key("ctrl+s", "Saving"),
        "find" | "find on page" => return key("ctrl+f", "Find"),
        "zoom in" => return key("ctrl+plus", "Zooming in"),
        "zoom out" => return key("ctrl+minus", "Zooming out"),
        "reset zoom" => return key("ctrl+0", "Zoom reset"),
        "full screen" | "fullscreen" => return key("f11", "Full screen"),
        "volume up" | "turn it up" | "louder" => return key("volume_up", "Volume up"),
        "volume down" | "turn it down" | "quieter" => return key("volume_down", "Volume down"),
        "mute" | "unmute" => return key("mute", "Mute toggled"),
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
    // keep original casing for text the user dictates
    let original = utt.trim();
    for p in ["type ", "dictate "] {
        if let Some(rest) = t.strip_prefix(p) {
            if ["a reply", "an email", "a message", "a note", "a letter", "an answer", "a response", "a comment"].iter().any(|w| rest.starts_with(w)) {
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
    for p in ["search for ", "search ", "google ", "look up ", "find me "] {
        if let Some(rest) = t.strip_prefix(p) {
            let (rest, browser) = strip_browser(rest);
            let mut engine = "google";
            let mut q = rest.clone();
            for e in ["youtube", "google", "bing", "amazon", "github", "wikipedia", "duckduckgo"] {
                if let Some(x) = q.strip_suffix(&format!(" on {e}")) {
                    engine = e;
                    q = x.to_string();
                } else if let Some(x) = q.strip_prefix(&format!("{e} for ")) {
                    engine = e;
                    q = x.to_string();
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
        "who are you" | "what are you" | "what's your name" | "whats your name" => "I'm Glide. I can open apps, browse, click and type for you. Just say what you need.",
        "what can you do" | "what can you do for me" | "help" => "I can open apps and sites, search, click, type, fill forms and answer questions. Try: open YouTube and play lo-fi music.",
        "are you there" | "you there" | "are you listening" => "I'm here. Go ahead.",
        _ => return None,
    };
    Some(r.to_string())
}

#[cfg(test)]
mod small_talk_tests {
    #[test]
    fn greets() {
        assert!(super::small_talk("Hello").is_some());
        assert!(super::small_talk("hey glide, how are you?").is_some());
        assert!(super::small_talk("open firefox").is_none());
    }
}
