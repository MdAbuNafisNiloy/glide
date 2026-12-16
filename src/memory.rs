//! Persistent personal memory (`memory.toml`) so Glide remembers who you are,
//! your preferred apps, contacts, aliases and standing facts across sessions.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Fact {
    pub text: String,
    #[serde(default)]
    pub added: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Memory {
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub facts: Vec<Fact>,
}

static MEM: Mutex<Option<Memory>> = Mutex::new(None);

fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn path() -> PathBuf {
    crate::config::config_dir().join("memory.toml")
}

fn with_mem<R>(f: impl FnOnce(&mut Memory) -> R) -> R {
    let mut g = MEM.lock().unwrap();
    let m = g.get_or_insert_with(|| {
        std::fs::read_to_string(path())
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    });
    f(m)
}

fn save_mem(m: &Memory) {
    let p = path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(t) = toml::to_string_pretty(m) {
        let tmp = p.with_extension("toml.tmp");
        if std::fs::write(&tmp, t).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

pub fn snapshot() -> Memory {
    with_mem(|m| m.clone())
}

pub fn set_user_name(name: &str) {
    let clean = name.trim().to_string();
    with_mem(|m| {
        m.user_name = clean;
        save_mem(m);
    });
}

/// Add a fact (deduplicating case-insensitively and capping at 40 facts).
pub fn remember(text: &str) -> String {
    let clean = text.trim().trim_end_matches('.').to_string();
    if clean.is_empty() {
        return String::new();
    }
    // spot "my name is X" and store it in user_name too
    let low = clean.to_lowercase();
    if let Some(rest) = low.strip_prefix("my name is ") {
        let name = clean[clean.len() - rest.len()..].trim().to_string();
        if !name.is_empty() && name.split_whitespace().count() <= 3 {
            set_user_name(&name);
        }
    }
    with_mem(|m| {
        m.facts.retain(|f| !f.text.eq_ignore_ascii_case(&clean));
        m.facts.push(Fact { text: clean.clone(), added: now_unix() });
        if m.facts.len() > 40 {
            let drop_n = m.facts.len() - 40;
            m.facts.drain(0..drop_n);
        }
        save_mem(m);
    });
    clean
}

/// Remove facts containing `query` (case-insensitive). Returns count removed.
pub fn forget(query: &str) -> usize {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return 0;
    }
    with_mem(|m| {
        let before = m.facts.len();
        m.facts.retain(|f| !f.text.to_lowercase().contains(&q));
        let removed = before - m.facts.len();
        if removed > 0 {
            save_mem(m);
        }
        removed
    })
}

pub fn remove_index(idx: usize) {
    with_mem(|m| {
        if idx < m.facts.len() {
            m.facts.remove(idx);
            save_mem(m);
        }
    });
}

pub fn clear() {
    with_mem(|m| {
        m.facts.clear();
        save_mem(m);
    });
}

/// Compact prompt block (capped to `max_chars` to keep token cost negligible).
pub fn prompt_block(max_chars: usize) -> String {
    with_mem(|m| format_block(m, max_chars))
}

pub fn format_block(m: &Memory, max_chars: usize) -> String {
    if (m.user_name.trim().is_empty() && m.facts.is_empty()) || max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    if !m.user_name.trim().is_empty() {
        let line = format!("User's name: {}\n", m.user_name.trim());
        if line.len() <= max_chars {
            out.push_str(&line);
        }
    }
    if !m.facts.is_empty() {
        let header = "Remembered facts about the user:\n";
        let mut header_added = false;
        for f in m.facts.iter().rev() {
            let line = format!("- {}\n", f.text);
            let need = if header_added { line.len() } else { header.len() + line.len() };
            if out.len() + need > max_chars {
                break;
            }
            if !header_added {
                out.push_str(header);
                header_added = true;
            }
            out.push_str(&line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_caps_memory_block() {
        let m = Memory {
            user_name: "Niloy".into(),
            facts: vec![
                Fact { text: "Prefers Brave browser".into(), added: 1 },
                Fact { text: "Projects live in ~/Desktop".into(), added: 2 },
            ],
        };
        let b = format_block(&m, 500);
        assert!(b.contains("Niloy"));
        assert!(b.contains("Brave"));
        assert!(format_block(&m, 45).len() <= 45);
    }
}
