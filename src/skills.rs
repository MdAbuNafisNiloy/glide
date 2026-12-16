//! Procedural skill & routine cache (`routines.toml`).
//!
//! Learns repeated successful multi-step workflows (and explicit user routines
//! like "save that as work mode") so they replay in <100 ms for $0.00 using
//! semantic a11y targets. Falls back seamlessly to the AI planner if a step
//! fails on a changed UI.

use crate::plan::Action;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Routine {
    pub name: String,
    /// Trigger phrases, e.g. ["work mode", "play {query} on spotify"]
    pub triggers: Vec<String>,
    pub actions: Vec<Action>,
    #[serde(default)]
    pub auto_learned: bool,
    #[serde(default)]
    pub hits: u32,
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub last_used: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutineBook {
    #[serde(default)]
    pub routines: Vec<Routine>,
}

/// Candidate kept in memory: promoted to an auto-learned Routine on 2nd clean success.
#[derive(Clone)]
struct Candidate {
    norm_goal: String,
    raw_goal: String,
    actions: Vec<Action>,
}

static BOOK: Mutex<Option<RoutineBook>> = Mutex::new(None);
static CANDIDATES: Mutex<Vec<Candidate>> = Mutex::new(Vec::new());
static LAST_PLAN: Mutex<Option<(String, Vec<Action>)>> = Mutex::new(None);

fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn path() -> PathBuf {
    crate::config::config_dir().join("routines.toml")
}

fn norm(s: &str) -> String {
    crate::local::clean(s)
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '{' || *c == '}')
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn with_book<R>(f: impl FnOnce(&mut RoutineBook) -> R) -> R {
    let mut g = BOOK.lock().unwrap();
    let b = g.get_or_insert_with(|| {
        std::fs::read_to_string(path())
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    });
    f(b)
}

fn save_book(b: &RoutineBook) {
    let p = path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(t) = toml::to_string_pretty(b) {
        let tmp = p.with_extension("toml.tmp");
        if std::fs::write(&tmp, t).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

pub fn list() -> Vec<Routine> {
    with_book(|b| b.routines.clone())
}

pub fn remove(name: &str) -> bool {
    let q = name.trim().to_lowercase();
    with_book(|b| {
        let before = b.routines.len();
        b.routines.retain(|r| !r.name.eq_ignore_ascii_case(&q));
        if b.routines.len() != before {
            save_book(b);
            true
        } else {
            false
        }
    })
}

/// Match a user goal against saved routines (exact trigger or `{slot}` template).
/// Returns `(routine_name, substituted_actions)`.
pub fn match_goal(goal: &str) -> Option<(String, Vec<Action>)> {
    let g = norm(goal);
    if g.is_empty() {
        return None;
    }
    with_book(|b| {
        for r in &b.routines {
            for trig in &r.triggers {
                if let Some(slots) = match_template(&norm(trig), &g) {
                    let acts = r.actions.iter().map(|a| apply_slots(a, &slots)).collect();
                    return Some((r.name.clone(), acts));
                }
            }
        }
        None
    })
}

/// Match `"play {query} on spotify"` against `"play lo fi on spotify"`.
pub fn match_template(template: &str, input: &str) -> Option<HashMap<String, String>> {
    if !template.contains('{') {
        return if template == input { Some(HashMap::new()) } else { None };
    }
    let t_words: Vec<&str> = template.split_whitespace().collect();
    let i_words: Vec<&str> = input.split_whitespace().collect();
    let mut slots = HashMap::new();
    let (mut ti, mut ii) = (0usize, 0usize);
    while ti < t_words.len() {
        let tw = t_words[ti];
        if tw.starts_with('{') && tw.ends_with('}') && tw.len() > 2 {
            let slot_name = &tw[1..tw.len() - 1];
            let next_lit = t_words.get(ti + 1).copied();
            match next_lit {
                None => {
                    if ii >= i_words.len() {
                        return None;
                    }
                    slots.insert(slot_name.to_string(), i_words[ii..].join(" "));
                    ii = i_words.len();
                }
                Some(lit) => {
                    let rel = i_words[ii..].iter().position(|&w| w == lit)?;
                    if rel == 0 {
                        return None;
                    }
                    slots.insert(slot_name.to_string(), i_words[ii..ii + rel].join(" "));
                    ii += rel;
                }
            }
            ti += 1;
        } else {
            if ii >= i_words.len() || i_words[ii] != tw {
                return None;
            }
            ti += 1;
            ii += 1;
        }
    }
    if ii == i_words.len() {
        Some(slots)
    } else {
        None
    }
}

fn sub_opt(o: &Option<String>, slots: &HashMap<String, String>) -> Option<String> {
    o.as_ref().map(|s| {
        let mut out = s.clone();
        for (k, v) in slots {
            out = out.replace(&format!("{{{k}}}"), v);
        }
        out
    })
}

fn apply_slots(a: &Action, slots: &HashMap<String, String>) -> Action {
    if slots.is_empty() {
        return a.clone();
    }
    let mut out = a.clone();
    out.target = sub_opt(&a.target, slots);
    out.text = sub_opt(&a.text, slots);
    out.url = sub_opt(&a.url, slots);
    out.app = sub_opt(&a.app, slots);
    out.path = sub_opt(&a.path, slots);
    out.window = sub_opt(&a.window, slots);
    out.expect = sub_opt(&a.expect, slots);
    out
}

/// Only replayable, non-destructive semantic actions qualify for caching.
fn portable_actions(actions: &[Action]) -> Option<Vec<Action>> {
    if actions.is_empty() || actions.len() > 10 {
        return None;
    }
    let mut out = vec![];
    for a in actions {
        if a.risky.is_some() || matches!(a.kind.as_str(), "look" | "note" | "say" | "circle" | "point" | "shell" | "remember" | "forget" | "remind" | "watch") {
            return None;
        }
        let mut clean = a.clone();
        // raw pixel clicks or stale numeric ids are brittle across runs; keep only semantic targets
        if clean.kind == "click" {
            if clean.target.is_none() {
                return None;
            }
            clean.id = None;
            clean.x = None;
            clean.y = None;
        }
        out.push(clean);
    }
    Some(out)
}

/// Record a cleanly completed AI task for "save that as ..." and optional auto-learning.
pub fn record_success(goal: &str, actions: &[Action], auto_learn: bool) {
    let Some(port) = portable_actions(actions) else { return };
    *LAST_PLAN.lock().unwrap() = Some((goal.to_string(), port.clone()));
    if !auto_learn {
        return;
    }
    let ng = norm(goal);
    if ng.split_whitespace().count() < 2 {
        return;
    }
    let mut cands = CANDIDATES.lock().unwrap();
    if let Some(pos) = cands.iter().position(|c| c.norm_goal == ng) {
        let c = cands.remove(pos);
        drop(cands);
        save_routine_inner(&c.raw_goal, vec![c.norm_goal], port, true);
    } else {
        cands.push(Candidate { norm_goal: ng, raw_goal: goal.to_string(), actions: port });
        if cands.len() > 24 {
            cands.remove(0);
        }
    }
}

/// Save the most recent successful task under a user-chosen name ("save that as work mode").
pub fn save_last_as(name: &str) -> Result<String, String> {
    let last = LAST_PLAN.lock().unwrap().clone();
    let Some((_, actions)) = last else {
        return Err("No recent multi-step task to save as a routine yet.".into());
    };
    let clean_name = name.trim().to_string();
    let trig = norm(&clean_name);
    save_routine_inner(&clean_name, vec![trig], actions, false);
    Ok(clean_name)
}

pub fn add_manual(name: &str, triggers: Vec<String>, actions: Vec<Action>) {
    save_routine_inner(name, triggers, actions, false);
}

fn save_routine_inner(name: &str, triggers: Vec<String>, actions: Vec<Action>, auto_learned: bool) {
    with_book(|b| {
        b.routines.retain(|r| !r.name.eq_ignore_ascii_case(name));
        b.routines.push(Routine {
            name: name.to_string(),
            triggers,
            actions,
            auto_learned,
            hits: 0,
            failures: 0,
            last_used: now_unix(),
        });
        save_book(b);
    });
}

/// Update stats after a routine replay. Auto-prunes brittle auto-learned routines after 2 failures.
pub fn record_replay(name: &str, ok: bool) {
    with_book(|b| {
        if let Some(r) = b.routines.iter_mut().find(|r| r.name == name) {
            r.last_used = now_unix();
            if ok {
                r.hits += 1;
                r.failures = 0;
            } else {
                r.failures += 1;
            }
        }
        b.routines.retain(|r| !(r.auto_learned && r.failures >= 2));
        save_book(b);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_exact_and_parameterized_templates() {
        assert!(match_template("work mode", "work mode").is_some());
        assert!(match_template("work mode", "sleep mode").is_none());
        let s = match_template("play {song} on spotify", "play lo fi beats on spotify").unwrap();
        assert_eq!(s.get("song").map(|x| x.as_str()), Some("lo fi beats"));
        let mut a = Action::simple("type");
        a.text = Some("{song}".into());
        let b = apply_slots(&a, &s);
        assert_eq!(b.text.as_deref(), Some("lo fi beats"));
    }

    #[test]
    fn rejects_brittle_pixel_clicks_from_routines() {
        let mut px = Action::simple("click");
        px.x = Some(100.0);
        px.y = Some(200.0);
        assert!(portable_actions(&[px]).is_none());

        let mut sem = Action::simple("click");
        sem.target = Some("Compose".into());
        assert!(portable_actions(&[sem]).is_some());
    }
}
