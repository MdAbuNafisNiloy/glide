//! Decides which steps must pause for your OK: sending messages, paying,
//! deleting, submitting, installing, shell commands and the like.

use crate::plan::Action;

use crate::config::ConfirmLevel;

/// Buttons that spend money or destroy things: asked about unless confirmations are off.
const MONEY_WORDS: &[&str] = &[
    "pay", "pay now", "buy", "buy now", "purchase", "place order", "checkout", "check out", "complete order", "transfer",
    "withdraw", "donate", "delete", "delete forever", "delete account", "erase", "wipe", "format", "uninstall",
    "empty trash", "deactivate", "close account", "factory reset",
];

/// Buttons that send or publish something: asked about on the careful level.
const SEND_WORDS: &[&str] = &["send", "post", "publish", "tweet", "reply all", "forward", "submit"];

fn risk_word(l: &str, level: ConfirmLevel) -> Option<&'static str> {
    if level == ConfirmLevel::Off {
        return None;
    }
    MONEY_WORDS
        .iter()
        .find(|w| has_word(l, w))
        .or_else(|| if level == ConfirmLevel::Careful { SEND_WORDS.iter().find(|w| has_word(l, w)) } else { None })
        .copied()
}

/// What pressing a button with this word in it does, in plain words.
fn effect(w: &str) -> &'static str {
    match w {
        "send" | "reply all" | "forward" | "tweet" => "which sends it",
        "post" | "publish" | "share" | "upload" => "which shares it with others",
        "pay" | "pay now" | "buy" | "buy now" | "purchase" | "place order" | "checkout" | "check out" | "complete order" | "donate" | "transfer" | "withdraw" => "which may spend money",
        "delete" | "delete forever" | "delete account" | "erase" | "wipe" | "empty trash" | "format" | "factory reset" => "which deletes something",
        "uninstall" => "which removes an app",
        "submit" => "which sends the form",
        _ => "which is hard to undo",
    }
}

const CHAT_APPS: &[&str] = &[
    "gmail", "mail", "inbox", "whatsapp", "telegram", "messenger", "slack", "discord", "outlook", "thunderbird", "teams",
    "signal", "chat", "message", "compose", "reply", "linkedin", "x.com", "twitter", "facebook", "instagram", "reddit",
];

const FILE_APPS: &[&str] = &["files", "nemo", "nautilus", "thunar", "dolphin", "file explorer", "explorer", "caja", "pcmanfm"];

const DANGEROUS_SHELL: &[&str] = &[
    "rm ", "rm\t", "rmdir", "del ", "erase ", "format", "mkfs", "dd ", "shutdown", "reboot", "poweroff", "sudo", "chmod -r",
    "chown -r", "> /dev/", "| sh", "|sh", "| bash", "curl ", "wget ", "remove-item", "rd /s", "diskpart", "reg delete",
    "apt remove", "apt purge", "apt-get remove", "dnf remove", "pip uninstall", "git push", "git reset --hard", "kill",
];

fn has_word(hay: &str, w: &str) -> bool {
    let h = hay.to_lowercase();
    let mut start = 0;
    while let Some(i) = h[start..].find(w) {
        let a = start + i;
        let b = a + w.len();
        let before_ok = a == 0 || !h.as_bytes()[a - 1].is_ascii_alphanumeric();
        let after_ok = b >= h.len() || !h.as_bytes()[b].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = b;
    }
    false
}

pub fn shell_is_dangerous(cmd: &str) -> bool {
    let c = format!("{} ", cmd.to_lowercase());
    DANGEROUS_SHELL.iter().any(|d| c.contains(d))
}

/// Why this step needs your OK, or None when it can just run.
/// `label` is the name of the element being clicked, when known.
pub fn needs_ok(a: &Action, label: Option<&str>, window: &str, typed_before: bool, s: &crate::config::Settings) -> Option<String> {
    let level = if s.confirm_risky { s.confirm_level } else { ConfirmLevel::Off };
    // the model's own "risky" flag counts only when it is about something this level asks for
    if let Some(r) = a.risky.as_ref().filter(|r| !r.trim().is_empty() && r.trim() != "false") {
        if risk_word(r, level).is_some() {
            return Some(r.clone());
        }
    }
    let win = window.to_lowercase();
    match a.kind.as_str() {
        "shell" => {
            let cmd = a.cmd.as_deref().unwrap_or("");
            if !s.allow_shell {
                return Some("run a terminal command (shell commands are turned off in Settings)".into());
            }
            if shell_is_dangerous(cmd) || (!s.shell_without_asking && level != ConfirmLevel::Off) {
                return Some(format!("run the command `{}`", crate::plan::clip(cmd, 80)));
            }
            None
        }
        "click" => {
            let l = label.or(a.target.as_deref()).unwrap_or("");
            risk_word(l, level).map(|w| format!("press \"{}\", {}", crate::plan::clip(l, 50), effect(w)))
        }
        "key" => {
            let k = a.keys.as_deref().unwrap_or("").to_lowercase().replace(' ', "");
            let enterish = k == "enter" || k == "return" || k == "ctrl+enter" || k == "ctrl+return";
            if level == ConfirmLevel::Careful && enterish && typed_before && CHAT_APPS.iter().any(|c| win.contains(c)) {
                return Some("press Enter, which may send the message".into());
            }
            if level == ConfirmLevel::Off {
                return None;
            }
            if k == "shift+delete" {
                return Some("permanently delete the selection".into());
            }
            if k == "delete" && FILE_APPS.iter().any(|f| win.contains(f)) {
                return Some("delete the selected files".into());
            }
            None
        }
        "type" => {
            let t = a.text.as_deref().unwrap_or("");
            let terminal = ["terminal", "konsole", "xterm", "powershell", "command prompt", "cmd.exe", "bash", "tilix", "alacritty", "kitty"].iter().any(|x| win.contains(x));
            if terminal && a.enter == Some(true) && shell_is_dangerous(t) {
                return Some(format!("run `{}` in the terminal", crate::plan::clip(t, 60)));
            }
            if level == ConfirmLevel::Careful && a.enter == Some(true) && CHAT_APPS.iter().any(|c| win.contains(c)) {
                return Some("type and press Enter, which may send a message".into());
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flags_risky_steps() {
        let s = crate::config::Settings::default();
        let mut a = Action::simple("click");
        assert!(needs_ok(&a, Some("Send"), "Inbox - Gmail", false, &s).is_some());
        assert!(needs_ok(&a, Some("Sender settings"), "Gmail", false, &s).is_none());
        assert!(needs_ok(&a, Some("Compose"), "Gmail", false, &s).is_none());
        a = Action::simple("key");
        a.keys = Some("enter".into());
        assert!(needs_ok(&a, None, "WhatsApp - Firefox", true, &s).is_some());
        assert!(needs_ok(&a, None, "Google - Firefox", true, &s).is_none());
        a = Action::simple("shell");
        a.cmd = Some("ls".into());
        assert!(needs_ok(&a, None, "", false, &s).is_none(), "harmless commands run without asking");
        a.cmd = Some("xdg-open settings://".into());
        assert!(needs_ok(&a, None, "", false, &s).is_none());
        a.cmd = Some("sudo rm -rf /tmp/x".into());
        assert!(needs_ok(&a, None, "", false, &s).is_some());
        assert!(shell_is_dangerous("sudo rm -rf /tmp/x"));
        // everyday buttons never ask
        a = Action::simple("click");
        for l in ["Settings", "Remove filter", "Accept cookies", "Install extension", "Sort order", "Share screen"] {
            assert!(needs_ok(&a, Some(l), "Firefox", false, &s).is_none(), "{l}");
        }
        assert!(needs_ok(&a, Some("Place order"), "Amazon", false, &s).is_some());
        // a model that flags a harmless step as risky is ignored
        a.risky = Some("opens a menu".into());
        assert!(needs_ok(&a, Some("Menu"), "Firefox", false, &s).is_none());
        // money only: sending no longer asks
        let mut m = crate::config::Settings::default();
        m.confirm_level = ConfirmLevel::Money;
        a.risky = None;
        assert!(needs_ok(&a, Some("Send"), "Gmail", false, &m).is_none());
        assert!(needs_ok(&a, Some("Buy now"), "Shop", false, &m).is_some());
    }
}
