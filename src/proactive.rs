//! Proactive background engine (zero LLM cost by default):
//! - Timers & reminders (persisted in reminders.json)
//! - Active window/build/download watchers ("tell me when this finishes")
//! - Opt-in privacy-guarded clipboard quick-actions (Explain error / Summarize / Open)
//! - Local daily/session briefing

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reminder {
    pub id: u64,
    pub text: String,
    /// Unix epoch seconds when this fires.
    pub fire_at: u64,
}

#[derive(Debug, Clone)]
pub struct Watcher {
    pub id: u64,
    pub window_hint: String,
    pub initial_title: String,
    pub expect: String,
    pub say: String,
    pub created: Instant,
    pub quiet_ticks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// Short pill label ("Explain error", "Summarize text", "Open & summarize")
    pub label: String,
    /// Full prompt sent to Glide if the user clicks the pill
    pub prompt: String,
}

#[derive(Debug, Clone)]
pub enum ProactiveEv {
    /// Timer, reminder, or watcher fired: speak & show Island alert.
    Alert(String),
    /// Opt-in 1-click contextual chip under the Island (zero AI cost unless clicked).
    Suggest(Suggestion),
}

static REMINDERS: Mutex<Option<Vec<Reminder>>> = Mutex::new(None);
static WATCHERS: Mutex<Vec<Watcher>> = Mutex::new(Vec::new());
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
pub static CLIPBOARD_PROACTIVE: AtomicBool = AtomicBool::new(true);
pub static PROACTIVE_ENABLED: AtomicBool = AtomicBool::new(true);

fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn reminders_path() -> PathBuf {
    crate::config::data_dir().join("reminders.json")
}

fn with_reminders<R>(f: impl FnOnce(&mut Vec<Reminder>) -> R) -> R {
    let mut g = REMINDERS.lock().unwrap();
    let v = g.get_or_insert_with(|| {
        std::fs::read_to_string(reminders_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    });
    f(v)
}

fn save_reminders(v: &[Reminder]) {
    let _ = std::fs::create_dir_all(crate::config::data_dir());
    let _ = std::fs::write(reminders_path(), serde_json::to_string(v).unwrap_or_default());
}

pub fn add_reminder(in_secs: u64, text: String) -> Reminder {
    let r = Reminder {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed) + now_unix() * 100,
        text: if text.trim().is_empty() { "Timer".into() } else { text.trim().to_string() },
        fire_at: now_unix() + in_secs.max(1),
    };
    with_reminders(|v| {
        v.push(r.clone());
        v.sort_by_key(|x| x.fire_at);
        save_reminders(v);
    });
    r
}

pub fn list_reminders() -> Vec<Reminder> {
    let now = now_unix();
    with_reminders(|v| v.iter().filter(|r| r.fire_at > now).cloned().collect())
}

/// Closest upcoming timer/reminder `(remaining_secs, label)` for the Dynamic Island badge.
pub fn next_timer() -> Option<(u64, String)> {
    let now = now_unix();
    with_reminders(|v| {
        v.iter()
            .filter(|r| r.fire_at > now)
            .min_by_key(|r| r.fire_at)
            .map(|r| (r.fire_at - now, r.text.clone()))
    })
}

pub fn cancel_all_reminders() -> usize {
    with_reminders(|v| {
        let n = v.len();
        v.clear();
        save_reminders(v);
        n
    })
}

pub fn add_watcher(window_hint: String, expect: String, say: String) {
    let initial_title = crate::wm::active().map(|w| w.title).unwrap_or_default();
    let mut g = WATCHERS.lock().unwrap();
    g.push(Watcher {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        window_hint,
        initial_title,
        expect,
        say: if say.trim().is_empty() { "Your watched task finished.".into() } else { say },
        created: Instant::now(),
        quiet_ticks: 0,
    });
    if g.len() > 8 {
        g.remove(0);
    }
}

pub fn watcher_count() -> usize {
    WATCHERS.lock().unwrap().len()
}

/// Compile a fast local catch-me-up briefing (zero tokens).
pub fn briefing() -> String {
    let mut parts = vec![];
    let mem = crate::memory::snapshot();
    if !mem.user_name.is_empty() {
        parts.push(format!("Hey {}.", mem.user_name));
    }
    let rems = list_reminders();
    if rems.is_empty() {
        parts.push("You have no active reminders.".into());
    } else if let Some((secs, label)) = next_timer() {
        parts.push(format!("You have {} active reminder(s); next is \"{}\" in {}.", rems.len(), label, crate::local::format_duration(secs)));
    }
    let wc = watcher_count();
    if wc > 0 {
        parts.push(format!("Watching {wc} background task(s)."));
    }
    let wins = crate::wm::others();
    if !wins.is_empty() {
        let top: Vec<String> = wins.iter().take(3).map(|w| if w.app.is_empty() { crate::plan::clip(&w.title, 20) } else { w.app.clone() }).collect();
        parts.push(format!("{} open windows including {}.", wins.len(), top.join(", ")));
    }
    parts.join(" ")
}

/// Privacy-guarded local classifier for clipboard text.
/// Returns a 1-click contextual Suggestion, or None (never triggers on secrets/passwords).
pub fn classify_clipboard(text: &str, active_app: &str) -> Option<Suggestion> {
    let t = text.trim();
    if t.len() < 12 || t.len() > 16_000 {
        return None;
    }
    // never inspect copies from password managers or auth dialogs
    let app = active_app.to_lowercase();
    if ["keepass", "bitwarden", "1password", "lastpass", "dashlane", "keychain", "keyring", "polkit", "auth"]
        .iter()
        .any(|p| app.contains(p))
    {
        return None;
    }
    // never suggest anything on API keys, tokens, or private keys
    if looks_like_secret(t) {
        return None;
    }
    // 1) Compiler / runtime error or stack trace
    let low = t.to_lowercase();
    let is_error = low.contains("traceback (most recent call last)")
        || low.contains("error[e")
        || low.contains("panicked at")
        || low.contains("exception in thread")
        || low.contains("syntaxerror:")
        || low.contains("typeerror:")
        || low.contains("referenceerror:")
        || low.contains("segmentation fault")
        || (low.contains("error:") && t.lines().count() >= 2);
    if is_error {
        return Some(Suggestion {
            label: "Explain error".into(),
            prompt: format!("Explain this error concisely and suggest the fix:\n{}", crate::plan::clip(t, 1200)),
        });
    }
    // 2) Single clean HTTP(S) URL
    if !t.contains('\n') && !t.contains(' ') && (t.starts_with("https://") || t.starts_with("http://")) && t.len() <= 260 {
        return Some(Suggestion {
            label: "Open & summarize".into(),
            prompt: format!("Open {t} and summarize the page in 2 sentences"),
        });
    }
    // 3) Long prose block -> Summarize
    if t.len() >= 450 && t.split_whitespace().count() >= 65 {
        return Some(Suggestion {
            label: "Summarize clipboard".into(),
            prompt: format!("Summarize this in 2 concise sentences:\n{}", crate::plan::clip(t, 2400)),
        });
    }
    // 4) Non-Latin script (Bengali, Arabic, CJK, Cyrillic, Devanagari) -> Translate
    let non_latin = t.chars().filter(|c| !c.is_ascii() && c.is_alphabetic()).count();
    if non_latin >= 8 && non_latin * 3 >= t.chars().filter(|c| c.is_alphabetic()).count().max(1) {
        return Some(Suggestion {
            label: "Translate to English".into(),
            prompt: format!("Translate this to natural English:\n{}", crate::plan::clip(t, 1000)),
        });
    }
    None
}

fn looks_like_secret(t: &str) -> bool {
    // known key prefixes or PEM blocks
    if ["sk-", "ghp_", "gho_", "github_pat_", "AIza", "AKIA", "xoxb-", "xoxp-", "Bearer ", "-----BEGIN ", "ssh-rsa ", "ssh-ed25519 "]
        .iter()
        .any(|p| t.contains(p))
    {
        return true;
    }
    // single dense high-entropy token (e.g. copied password or JWT)
    if !t.contains(' ') && !t.contains('\n') && !t.starts_with("http") && t.len() >= 18 {
        let has_digit = t.chars().any(|c| c.is_ascii_digit());
        let has_upper = t.chars().any(|c| c.is_ascii_uppercase());
        let has_sym = t.chars().any(|c| !c.is_ascii_alphanumeric());
        if has_digit && has_upper && has_sym {
            return true;
        }
    }
    // also skip if it matches any stored user API key
    if crate::keys::redact(t) != t {
        return true;
    }
    false
}

/// Start the lightweight background proactive loop (1 s tick, 0 tokens).
pub fn start(tx: Sender<ProactiveEv>, notify: Arc<dyn Fn() + Send + Sync>) {
    std::thread::Builder::new()
        .name("proactive".into())
        .spawn(move || {
            let mut last_clip = read_clip_quiet().unwrap_or_default();
            let mut clip_tick = 0u32;
            loop {
                std::thread::sleep(Duration::from_secs(1));
                if !PROACTIVE_ENABLED.load(Ordering::Relaxed) {
                    continue;
                }
                // 1) Check due reminders
                let now = now_unix();
                let fired: Vec<Reminder> = with_reminders(|v| {
                    let (due, keep): (Vec<_>, Vec<_>) = v.drain(..).partition(|r| r.fire_at <= now);
                    *v = keep;
                    if !due.is_empty() {
                        save_reminders(v);
                    }
                    due
                });
                for r in fired {
                    let msg = if r.text.eq_ignore_ascii_case("timer") {
                        "Time's up!".into()
                    } else {
                        format!("Reminder: {}", r.text)
                    };
                    let _ = tx.send(ProactiveEv::Alert(msg));
                    notify();
                }

                // 2) Check window/task watchers
                let triggered_watchers = poll_watchers();
                for msg in triggered_watchers {
                    let _ = tx.send(ProactiveEv::Alert(msg));
                    notify();
                }

                // 3) Check clipboard every 2 seconds if opt-in enabled
                clip_tick = clip_tick.wrapping_add(1);
                if clip_tick % 2 == 0 && CLIPBOARD_PROACTIVE.load(Ordering::Relaxed) {
                    if let Some(cur) = read_clip_quiet() {
                        if cur != last_clip {
                            last_clip = cur.clone();
                            let app = crate::wm::active().map(|w| w.app).unwrap_or_default();
                            if let Some(sug) = classify_clipboard(&cur, &app) {
                                let _ = tx.send(ProactiveEv::Suggest(sug));
                                notify();
                            }
                        }
                    }
                }
            }
        })
        .ok();
}

fn read_clip_quiet() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

fn poll_watchers() -> Vec<String> {
    let mut g = WATCHERS.lock().unwrap();
    if g.is_empty() {
        return vec![];
    }
    let wins = crate::wm::others();
    let mut done_msgs = vec![];
    g.retain_mut(|w| {
        if w.created.elapsed() > Duration::from_secs(7200) {
            return false; // expire after 2h
        }
        let target_win = if w.window_hint.is_empty() {
            wins.iter().find(|win| win.title == w.initial_title).or_else(|| wins.first())
        } else {
            let h = w.window_hint.to_lowercase();
            wins.iter().find(|win| win.title.to_lowercase().contains(&h) || win.app.to_lowercase().contains(&h))
        };
        let exp = w.expect.to_lowercase();
        let matched = match target_win {
            None => !w.window_hint.is_empty(), // watched window closed
            Some(win) => {
                let tl = win.title.to_lowercase();
                if !exp.is_empty() && tl.contains(&exp) {
                    true
                } else if exp.is_empty() && !w.initial_title.is_empty() && win.title != w.initial_title {
                    w.quiet_ticks += 1;
                    w.quiet_ticks >= 2
                } else {
                    false
                }
            }
        };
        if matched {
            done_msgs.push(w.say.clone());
            false
        } else {
            true
        }
    });
    done_msgs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_clipboard_safely() {
        let err = "error[E0308]: mismatched types\n  --> src/main.rs:10:5";
        assert_eq!(classify_clipboard(err, "Terminal").unwrap().label, "Explain error");
        assert_eq!(classify_clipboard("https://github.com/MdAbuNafisNiloy/glide", "Firefox").unwrap().label, "Open & summarize");
        // blocks secrets and password managers
        assert!(classify_clipboard("sk-proj-1234567890abcdefghijklmnop", "Firefox").is_none());
        assert!(classify_clipboard("error[E0308]: mismatched types\nline2", "Bitwarden").is_none());
        assert!(classify_clipboard("MyS3cur3!P@ssw0rd2026", "Firefox").is_none());
        // translates non-Latin
        assert_eq!(classify_clipboard("আমি আজকে অনেক খুশি আছি বন্ধু", "Firefox").unwrap().label, "Translate to English");
    }
}
