//! Token and cost meter. Keeps today's total on disk so the daily budget holds
//! across restarts.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub cost: f64,
    pub calls: u64,
}

impl Usage {
    pub fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cached += o.cached;
        self.cost += o.cost;
        self.calls += o.calls;
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Day {
    date: String,
    main: Usage,
    decision: Usage,
}

#[derive(Default)]
struct Meter {
    day: Day,
    session_main: Usage,
    session_decision: Usage,
    task_main: Usage,
    task_decision: Usage,
    loaded: bool,
}

static M: Mutex<Option<Meter>> = Mutex::new(None);

fn today() -> String {
    // days since epoch is enough to roll over daily without a date crate
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) / 86400;
    format!("day-{d}")
}

fn path() -> std::path::PathBuf {
    crate::config::data_dir().join("usage.json")
}

fn with<R>(f: impl FnOnce(&mut Meter) -> R) -> R {
    let mut g = M.lock().unwrap();
    let m = g.get_or_insert_with(Meter::default);
    if !m.loaded {
        m.loaded = true;
        if let Ok(t) = std::fs::read_to_string(path()) {
            if let Ok(d) = serde_json::from_str::<Day>(&t) {
                m.day = d;
            }
        }
    }
    let t = today();
    if m.day.date != t {
        m.day = Day { date: t, ..Default::default() };
    }
    f(m)
}

pub fn record(decision: bool, u: Usage) {
    with(|m| {
        if decision {
            m.day.decision.add(&u);
            m.session_decision.add(&u);
            m.task_decision.add(&u);
        } else {
            m.day.main.add(&u);
            m.session_main.add(&u);
            m.task_main.add(&u);
        }
        let _ = std::fs::create_dir_all(crate::config::data_dir());
        let _ = std::fs::write(path(), serde_json::to_string(&m.day).unwrap_or_default());
    })
}

pub fn start_task() {
    with(|m| {
        m.task_main = Usage::default();
        m.task_decision = Usage::default();
    })
}

/// (today main, today decision, this task main, this task decision)
pub fn snapshot() -> (Usage, Usage, Usage, Usage) {
    with(|m| (m.day.main, m.day.decision, m.task_main, m.task_decision))
}

pub fn today_cost() -> f64 {
    with(|m| m.day.main.cost + m.day.decision.cost)
}

pub fn cost_of(settings: &crate::config::Settings, model: &str, input: u64, output: u64, cached: u64) -> f64 {
    match settings.price(model) {
        Some(p) => {
            let cached_price = if p.cached > 0.0 { p.cached } else { p.input };
            let fresh = input.saturating_sub(cached);
            (fresh as f64 * p.input + cached as f64 * cached_price + output as f64 * p.output) / 1_000_000.0
        }
        None => 0.0,
    }
}
