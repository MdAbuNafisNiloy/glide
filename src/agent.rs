//! The Glide v0.6 ("Jarvis Engine") agent loop.
//!
//! Execution layers (cheapest & fastest first):
//! 0. Local fast path (multi-clause chains, math/units/info, window ops, direct
//!    local a11y clicks, timers, memory, routines) — <25 ms, $0.
//! 1. Procedural Routine Cache (`skills.rs`) — replays learned workflows via
//!    semantic a11y targets in <100 ms for $0, falling back seamlessly on miss.
//! 2. Parallel speculative observation + Decision Router — overlaps fast a11y
//!    capture with routing; plain questions go to the Quick Model with
//!    sentence-streaming TTS and rolling session context.
//! 3. Main Planner — compact cached system prompt + personal memory + rolling
//!    session turns, streamed JSON actions, lazy pixel capture with Set-of-Mark
//!    tags and diff-cropped updates only when actually needed.
//! 4. Local zero-cost `expect` verification first, text-only Decision check
//!    second, vision check only when a11y is thin.

use crate::a11y::{self, Elem};
use crate::config::Settings;
use crate::decision::{self, Q};
use crate::input::Input;
use crate::local::{self, Local, WinOp};
use crate::plan::{self, Action, Event, StreamParser};
use crate::providers::{self, ImageData, Msg};
use crate::screen::{self, Frame, Tiles};
use crate::voice::earcon::{self, Earcon};
use crate::wm::{self, Win};
use anyhow::{anyhow, Result};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum Ev {
    Status(String),
    Say(String),
    Step(String),
    /// short phrase worth saying out loud ("Opening Firefox")
    Progress(String),
    Ask(String),
    Done(String),
    Error(String),
    /// Toggle optional spoken replies on/off from a command
    AudioToggle(bool),
    /// Start or stop Gemini Live trial session from a command
    LiveToggle(bool),
}

/// Persistent, live-stylable on-screen reply card that Glide & the user can
/// resize, recolor, bold, underline, pin, rewrite, copy, or dismiss at any time.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyState {
    pub visible: bool,
    pub title: String,
    pub text: String,
    pub font_size: f32,
    pub color: Option<[u8; 3]>,
    pub bg: Option<[u8; 3]>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub mono: bool,
    pub pinned: bool,
    pub rev: u64,
}

impl Default for ReplyState {
    fn default() -> Self {
        ReplyState {
            visible: false,
            title: String::new(),
            text: String::new(),
            font_size: 15.0,
            color: None,
            bg: None,
            bold: false,
            italic: false,
            underline: false,
            mono: false,
            pinned: false,
            rev: 0,
        }
    }
}

impl ReplyState {
    pub fn set_text(&mut self, text: impl Into<String>) {
        let t = text.into();
        if !t.trim().is_empty() {
            self.text = t;
            self.visible = true;
            self.rev += 1;
        }
    }

    pub fn append_inline(&mut self, piece: &str) {
        let t = piece.trim();
        if t.is_empty() {
            return;
        }
        if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
            self.text.push(' ');
        }
        self.text.push_str(t);
        self.visible = true;
        self.rev += 1;
    }

    pub fn apply_patch(&mut self, p: &crate::local::OutputPatch) {
        self.rev += 1;
        if p.hide {
            self.visible = false;
            self.pinned = false;
            return;
        }
        if p.reset {
            self.font_size = 15.0;
            self.color = None;
            self.bg = None;
            self.bold = false;
            self.italic = false;
            self.underline = false;
            self.mono = false;
            self.visible = !self.text.is_empty();
            return;
        }
        if let Some(sz) = p.size_abs {
            self.font_size = sz.clamp(11.0, 42.0);
        } else if p.size_delta.abs() > 0.01 {
            self.font_size = (self.font_size + p.size_delta).clamp(11.0, 42.0);
        }
        if let Some(c) = p.color {
            self.color = Some(c);
        }
        if let Some(b) = p.bg {
            self.bg = Some(b);
        }
        if let Some(b) = p.bold {
            self.bold = b;
        }
        if let Some(it) = p.italic {
            self.italic = it;
        }
        if let Some(u) = p.underline {
            self.underline = u;
        }
        if let Some(m) = p.mono {
            self.mono = m;
        }
        if let Some(pin) = p.pin {
            self.pinned = pin;
        }
        if !self.text.is_empty() {
            self.visible = true;
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Note {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub r: i32,
    pub until: Option<Instant>,
}

#[derive(Default)]
pub struct Overlay {
    pub cursor: Option<(i32, i32, Instant)>,
    pub notes: Vec<Note>,
    pub busy: bool,
    pub thinking: bool,
}

/// Context for the review card: which window, and a small picture of what would be pressed.
#[derive(Clone, Default)]
pub struct OkView {
    pub window: String,
    pub app: String,
    /// width, height, RGBA8 and where the target is inside it
    pub shot: Option<(u32, u32, Vec<u8>, (u32, u32))>,
}

/// One turn of rolling short-term session memory for natural follow-ups.
#[derive(Clone)]
pub struct Turn {
    pub at: Instant,
    pub goal: String,
    pub window: String,
    pub outcome: String,
}

#[derive(Default)]
pub struct Shared {
    pub stop: AtomicBool,
    pub busy: AtomicBool,
    pub paused: AtomicBool,
    pub last_user_input_ms: AtomicU64,
    pub pending_ok: Mutex<Option<String>>,
    pub ok_answer: Mutex<Option<bool>>,
    /// what the review card shows next to the question: the window and a crop around the target
    pub ok_view: Mutex<Option<OkView>>,
    pub steering: Mutex<Vec<String>>,
    pub overlay: Mutex<Overlay>,
    /// rolling 15-minute session memory (last 8 turns)
    pub recent: Mutex<Vec<Turn>>,
    pub target_window: Mutex<Option<Win>>,
    /// the task came from the microphone (it may be speech that wasn't meant for Glide)
    pub from_voice: AtomicBool,
    /// persistent on-screen reply card (styled/updated by both user and Glide)
    pub reply: Mutex<ReplyState>,
    /// something opened while the user was still talking: (what, when, window)
    pub pre_opened: Mutex<Option<PreOpen>>,
    /// when the last task ended (ms): a follow-up right after needs no "was this for me?" check
    pub last_end_ms: AtomicU64,
}

#[derive(Clone, Debug)]
pub struct PreOpen {
    /// normalized URL, or lowercase app name
    pub key: String,
    pub at: Instant,
    pub win: Option<u64>,
}

/// Act before the user has finished talking. Once a partial transcript
/// reads "open gmail and ..." (the name is complete because more follows),
/// open it now; when the full request arrives the open step finds it ready.
/// Only opening is done this early: it is harmless and it is the slow part.
pub fn early_open(sh: &Arc<Shared>, partial: &str) {
    let Some(target) = early_target(partial) else {
        return;
    };
    let key = match &target {
        Ok(u) => u.clone(),
        Err(a) => a.to_lowercase(),
    };
    {
        let mut g = sh.pre_opened.lock().unwrap();
        if g.as_ref().map(|p| p.key == key && p.at.elapsed() < Duration::from_secs(30)).unwrap_or(false) {
            return;
        }
        *g = Some(PreOpen { key: key.clone(), at: Instant::now(), win: None });
    }
    crate::log::info(&format!("early open (still listening): {key}"));
    let sh = sh.clone();
    std::thread::spawn(move || {
        let r = match &target {
            Ok(url) => crate::apps::open_url(url, None).map(|_| ()),
            Err(app) => match running_app(app) {
                Some(w) => {
                    wm::focus(w.id);
                    Ok(())
                }
                None => crate::apps::open_app(app).map(|_| ()),
            },
        };
        if let Err(e) = r {
            crate::log::warn(&format!("early open failed: {e}"));
            *sh.pre_opened.lock().unwrap() = None;
            return;
        }
        // note the window it landed in, so the task can pick it up
        for _ in 0..80 {
            if let Some(w) = wm::active().filter(|w| w.pid != wm::own_pid()) {
                let hit = match &target {
                    Ok(_) => is_browser(&w),
                    Err(app) => app_matches(&w, &app.to_lowercase()),
                };
                if hit {
                    if let Some(p) = sh.pre_opened.lock().unwrap().as_mut().filter(|p| p.key == key) {
                        p.win = Some(w.id);
                    }
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

/// What a half-finished request will open: Ok(url) or Err(app name).
/// None until the name is complete ("open gmail and" yes, "open gma" no).
fn early_target(partial: &str) -> Option<std::result::Result<String, String>> {
    let t = local::clean(partial);
    let t = t.trim();
    let rest = ["open ", "launch ", "start ", "go to "].iter().find_map(|p| t.strip_prefix(p))?;
    // the name must be finished: something has to follow it
    let cut = [" and ", " then ", ", ", " to "].iter().filter_map(|d| rest.find(d)).min()?;
    let name = rest[..cut].trim();
    if name.is_empty() || name.split_whitespace().count() > 4 {
        return None;
    }
    match local::parse(&format!("open {name}")) {
        Some(Local::OpenUrl { url, browser: None }) => Some(Ok(crate::apps::normalize_url(&url))),
        Some(Local::OpenApp(a)) => Some(Err(a)),
        _ => None,
    }
}

#[cfg(test)]
mod early_tests {
    use super::*;
    #[test]
    fn opens_only_finished_names() {
        assert_eq!(early_target("open gmail and write a mail to sam"), Some(Ok("https://mail.google.com".into())));
        assert_eq!(early_target("hey glide open youtube and play"), Some(Ok("https://www.youtube.com".into())));
        assert_eq!(early_target("open gmail"), None);
        assert_eq!(early_target("open gma"), None);
        assert_eq!(early_target("write a mail and open gmail"), None);
    }
}

/// The early-opened thing, if it is `key` and recent; it is used up once taken.
fn take_pre_opened(sh: &Shared, key: &str) -> Option<PreOpen> {
    let mut g = sh.pre_opened.lock().unwrap();
    if g.as_ref().map(|p| p.key == key && p.at.elapsed() < Duration::from_secs(30)).unwrap_or(false) {
        return g.take();
    }
    None
}

/// Result of a voice task that turned out not to be meant for Glide.
pub const IGNORED: &str = "__not_for_glide__";

pub type Notify = Arc<dyn Fn() + Send + Sync>;

struct Ctx {
    s: Settings,
    sh: Arc<Shared>,
    tx: Sender<Ev>,
    notify: Notify,
    input: Input,
    /// what was last said in this task, so a model that repeats "On it." each round is only heard once
    last_said: std::sync::Mutex<String>,
    /// browser window this task already opened a page in: later pages reuse its tab
    web_win: Option<u64>,
    stats: Stats,
}

/// Where a task's time went, written to the log when it ends.
#[derive(Default)]
struct Stats {
    plan_ms: AtomicU64,
    plan_calls: AtomicU64,
    ground_ms: AtomicU64,
    ground_calls: AtomicU64,
    act_ms: AtomicU64,
    steps: AtomicU64,
}

impl Stats {
    fn add(c: &AtomicU64, v: u64) {
        c.fetch_add(v, Ordering::Relaxed);
    }
    fn line(&self, total: Duration) -> String {
        let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
        format!(
            "time {:.1}s: plan {:.1}s ({} calls), ground {:.1}s ({} calls), act {:.1}s ({} steps)",
            total.as_secs_f32(),
            g(&self.plan_ms) as f32 / 1000.0,
            g(&self.plan_calls),
            g(&self.ground_ms) as f32 / 1000.0,
            g(&self.ground_calls),
            g(&self.act_ms) as f32 / 1000.0,
            g(&self.steps)
        )
    }
}

impl Ctx {
    fn emit(&self, e: Ev) {
        let e = match e {
            Ev::Say(t) => match plan::clean_text(&t) {
                c if c.is_empty() => return,
                c => {
                    let mut last = self.last_said.lock().unwrap();
                    if last.eq_ignore_ascii_case(&c) {
                        return;
                    }
                    *last = c.clone();
                    Ev::Say(c)
                }
            },
            Ev::Ask(t) => match plan::clean_text(&t) {
                c if c.is_empty() => return,
                c => Ev::Ask(c),
            },
            other => other,
        };
        let _ = self.tx.send(e);
        (self.notify)();
    }
    fn stopped(&self) -> bool {
        self.sh.stop.load(Ordering::Relaxed)
    }
}

struct Obs {
    win: Option<Win>,
    elems: Vec<Elem>,
    frame: Option<Frame>,
    tiles: Option<Tiles>,
    scale: f64,
    screen: (u32, u32),
    /// When a cropped region was sent to the model, (origin_x, origin_y, crop_scale).
    crop: Option<(u32, u32, f64)>,
}

const SYSTEM: &str = r##"You are Glide, a super-fast computer-use assistant on {OS}. Reply with ONE JSON object only, no markdown or tool calls:
{"say":"<under 14 words, or null>","plan":[<actions>],"done":<true ONLY when the ENTIRE task is finished>,"ask":"<only if you must ask the user>"}
Actions (coords use the element/image space; numbered tags [id] in screenshots match element ids):
{"do":"click","id":12}  {"do":"click","target":"Compose button"}  {"do":"click","x":300,"y":200}  (+"n":2 double, "button":"right", "repeat":5, "interval_ms":80)
{"do":"type","text":"hi","enter":true}  {"do":"key","keys":"ctrl+l"}  {"do":"key","keys":"left,up,right,down","repeat":6,"interval_ms":40}  {"do":"scroll","dy":5,"repeat":3}  {"do":"drag","x":1,"y":2,"x2":3,"y2":4}
{"do":"stroke","points":[[x1,y1],[x2,y2],[x3,y3]]}  (fast continuous drawing curve/polygon!)
{"do":"open","app":"firefox"}  {"do":"open","url":"https://..."}  {"do":"open","path":"~/Downloads"}  {"do":"focus","window":"title"}
{"do":"window","op":"minimize|maximize|snap_left|snap_right|close","window":"optional"}
{"do":"read"}  {"do":"clipboard","op":"read|write","text":"..."}  {"do":"shell","cmd":"..."}
{"do":"remember","fact":"..."}  {"do":"remind","in_secs":300,"text":"..."}  {"do":"watch","window":"title","expect":"done","say":"Finished!"}
{"do":"wait_visual","expect":"stage shot on screen","ms":12000,"interval_ms":400,"then_key":"space"}  (watch video/screen until visual cue appears, then optionally press key!)
{"do":"output","text":"...","title":"...","size":22,"color":"#22d3ee","bg":"#14182e","bold":true,"italic":false,"underline":false,"mono":false,"pin":true,"op":"show|append|clear|hide|reset"}
{"do":"note","text":"Click here","x":1,"y":2}  {"do":"wait","ms":300}  {"do":"look"}
Put "expect":"<what should be visible>" ONLY on app/page transitions (like open or submit), NOT between burst clicks/drags/strokes.
Add "risky":"<why>" only for paying, buying, deleting or sending a message.
HOW TO WORK (fast and right):
1. Plan the WHOLE task in this one reply, including steps on screens you can't see yet. Name those targets by their visible label ({"do":"click","target":"Compose"}, {"do":"click","target":"To"}); Glide waits for each to appear and finds it. You get called again only if a step fails.
2. Targets: use the numbered box id when the element is on screen now, else "target" with its label. Raw x,y ONLY for drawing/canvas or when there is no element.
3. Prefer keyboard shortcuts and URLs over clicking through menus (Gmail compose: open https://mail.google.com/mail/?view=cm&to=<addr>&su=<subject>&body=<text>).
4. Set done:true when the plan you send finishes the task. Set done:false only when you truly need to see the result before going on.
5. Never repeat a step that already failed or did nothing: try a different way or stop and say why.
Rules: Plan up to 50 burst steps in one reply (use comma-separated keys or "repeat" for 300+ actions/min in games like 2048 or scrubbing)! Use "output" to display/reformat/resize/recolor/underline/clear your own on-screen reply card or scoreboard. Use "wait_visual" to pause a video or wait for a visual event. For drawing tasks, open the drawing app first (done:false), then on the next turn draw the WHOLE picture in one burst using multiple "stroke" actions. Never set done:true until EVERY part of the user's request is actually complete. Prefer read/clipboard/open/URLs/shortcuts/window over menus. To play a song or video: open https://www.youtube.com/results?search_query=<words>&sp=EgIQAQ%3D%3D (videos only), click the FIRST video result, then done:true. Take the first reasonable match; never re-search, re-check or switch tracks once something plays. Keep "say" null unless something needs the user's attention. Never type passwords or touch lock screens."##;

pub fn system_prompt(s: &Settings) -> String {
    let os = if cfg!(windows) { "Windows" } else { "Linux" };
    let mut p = SYSTEM.replace("{OS}", os);
    let mem = crate::memory::prompt_block(600);
    if !mem.is_empty() {
        p.push_str("\n\n");
        p.push_str(mem.trim());
    }
    if !s.custom_instructions.trim().is_empty() {
        p.push_str("\n\nThe user's standing instructions (always follow):\n");
        p.push_str(s.custom_instructions.trim());
    }
    p
}

/// Start a task on a background thread.
pub fn spawn(s: Settings, sh: Arc<Shared>, tx: Sender<Ev>, notify: Notify, goal: String) {
    if sh.busy.swap(true, Ordering::SeqCst) {
        // already working: treat as steering
        sh.steering.lock().unwrap().push(goal);
        notify();
        return;
    }
    sh.stop.store(false, Ordering::SeqCst);
    sh.paused.store(false, Ordering::SeqCst);
    crate::apps::CHROMIUM_A11Y.store(s.chromium_a11y, Ordering::Relaxed);
    std::thread::spawn(move || {
        let speed = s.action_speed;
        let earcons = s.earcons;
        let result = match Input::new(speed) {
            Ok(input) => {
                let mut cx = Ctx { s, sh: sh.clone(), tx: tx.clone(), notify: notify.clone(), input, last_said: Default::default(), web_win: None, stats: Stats::default() };
                crate::log::info(&format!("start: {goal}"));
                let t_task = Instant::now();
                // a panic must end the task, not leave Glide "working" forever
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut cx, &goal))).unwrap_or_else(|p| {
                    let why = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
                    crate::log::error(&format!("task panicked: {why}"));
                    Err(anyhow!("Something broke inside Glide, so I stopped."))
                });
                // never leave a mouse button held down after a task
                cx.input.release_left();
                crate::log::info(&format!("  {}", cx.stats.line(t_task.elapsed())));
                if !matches!(&r, Ok(m) if m == IGNORED) {
                    sh.last_end_ms.store(crate::input::now_ms(), Ordering::SeqCst);
                }
                r
            }
            Err(e) => Err(e),
        };
        {
            let mut o = sh.overlay.lock().unwrap();
            o.busy = false;
            o.thinking = false;
            o.cursor = None;
            o.notes.retain(|n| n.until.is_none());
        }
        let (outcome, ev) = match result {
            Ok(msg) => {
                let m = if msg == IGNORED { msg.clone() } else { plan::clean_text(&msg) };
                let m = if m.is_empty() { "Done".to_string() } else { m };
                crate::log::info(&format!("end: {}", plan::clip(&m, 120)));
                if m != IGNORED && m != "Stopped" {
                    earcon::play(Earcon::Done, earcons);
                }
                (m.clone(), Ev::Done(m))
            }
            Err(e) => {
                let m = crate::keys::redact(&e.to_string());
                crate::log::error(&m);
                (m.clone(), Ev::Error(m))
            }
        };
        if outcome != IGNORED {
            let win = wm::active().filter(|w| w.pid != wm::own_pid()).map(|w| w.title).unwrap_or_default();
            let mut r = sh.recent.lock().unwrap();
            r.push(Turn { at: Instant::now(), goal: goal.clone(), window: win, outcome });
            if r.len() > 8 {
                r.remove(0);
            }
        }
        *sh.pending_ok.lock().unwrap() = None;
        sh.busy.store(false, Ordering::SeqCst);
        crate::cursor::linger(1200);
        let _ = tx.send(ev);
        notify();
    });
}

fn run(cx: &mut Ctx, goal: &str) -> Result<String> {
    crate::usage::start_task();
    cx.sh.overlay.lock().unwrap().busy = true;
    crate::log::info(&format!("task: {goal}"));
    if cx.s.daily_budget_usd > 0.0 && crate::usage::today_cost() >= cx.s.daily_budget_usd {
        return Err(anyhow!("Today's budget of ${:.2} is used up. Raise it in Settings → Behavior.", cx.s.daily_budget_usd));
    }

    if !wait_until_clear(cx) {
        return Ok("Stopped".into());
    }

    // Bring back the window the user was in before they opened Glide.
    if let Some(w) = cx.sh.target_window.lock().unwrap().take() {
        if w.pid != wm::own_pid() {
            wm::focus(w.id);
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    // 0) Small talk gets an instant answer
    if let Some(r) = local::small_talk(goal) {
        cx.emit(Ev::Say(r.clone()));
        return Ok(r);
    }

    // 0b) Heard, not typed, and not an obvious command: make sure it was said to
    // Glide before anything acts on it (a local shortcut would happily "open"
    // whatever app sounds like background chatter)
    let voice = cx.sh.from_voice.load(Ordering::SeqCst);
    let mut routed = false;
    let follow_up = crate::input::now_ms().saturating_sub(cx.sh.last_end_ms.load(Ordering::SeqCst)) < 10_000;
    if follow_up && voice {
        crate::log::info("follow-up right after a task: no noise check");
    }
    if voice && !follow_up && decision::enabled(&cx.s) && !is_obvious_computer_task(goal) {
        let choices = vec![
            ("computer".into(), "a clear request to operate this computer: open, click, type, play, search, write".into()),
            ("knowledge".into(), "a question or small talk clearly said to the assistant".into()),
            ("ignore".into(), "not said to an assistant: background TV or video, music lyrics, talking to someone else, half sentences, or speech-recognition garbage".into()),
        ];
        let qs = [Q::pick("route", "This was picked up by the always-on microphone of a voice assistant that operates this computer. Most of what it hears is NOT meant for it. What is it?", choices)];
        if let Ok(a) = decision::decide(&cx.s, goal, None, &qs) {
            routed = true;
            let (pick, conf) = (a[0].pick.as_str(), a[0].confidence);
            if pick == "ignore" && conf > 0.5 || pick == "computer" && conf < 0.75 || pick == "knowledge" && conf < 0.75 {
                crate::log::info(&format!("not for Glide ({pick} {conf:.2}): {goal}"));
                return Ok(IGNORED.into());
            }
            if pick == "knowledge" && !references_screen(goal) {
                return answer_only(cx, goal);
            }
        }
    }

    // 1) Instant direct web search (0 ms) + multi-clause local fast path
    if let Some(l) = local::parse_direct_search(goal) {
        if let Ok(LocalOut::Done(msg)) = do_local(cx, &l) {
            return Ok(msg);
        }
    }
    let clauses = local::split_clauses(goal);
    let mut done_descs: Vec<String> = vec![];
    let mut remaining_idx = 0usize;
    let mut local_failed_click = false;
    for (idx, cl) in clauses.iter().enumerate() {
        if cx.stopped() {
            return Ok("Stopped".into());
        }
        let Some(l) = local::parse(cl) else {
            break;
        };
        if l == Local::Stop {
            return Ok("Stopped".into());
        }
        match do_local(cx, &l) {
            Ok(LocalOut::Done(msg)) => {
                done_descs.push(msg);
                remaining_idx = idx + 1;
            }
            Ok(LocalOut::Spoken(msg)) => {
                cx.emit(Ev::Say(msg.clone()));
                done_descs.push(msg);
                remaining_idx = idx + 1;
            }
            Ok(LocalOut::NeedsAi) => {
                // e.g. local click didn't find a confident match in a11y -> fall through to AI
                local_failed_click = true;
                break;
            }
            Err(e) => return Err(e),
        }
    }
    if remaining_idx == clauses.len() && !done_descs.is_empty() {
        let summary = done_descs.join(", then ");
        return Ok(summary);
    }
    // Single full-goal local parse fallback (if splitting wasn't right)
    if remaining_idx == 0 && !local_failed_click && clauses.len() > 1 {
        if let Some(l) = local::parse(goal) {
            if l == Local::Stop {
                return Ok("Stopped".into());
            }
            match do_local(cx, &l)? {
                LocalOut::Done(msg) => return Ok(msg),
                LocalOut::Spoken(msg) => {
                    cx.emit(Ev::Say(msg.clone()));
                    return Ok(msg);
                }
                LocalOut::NeedsAi => {}
            }
        }
    }
    let already = if done_descs.is_empty() {
        String::new()
    } else {
        format!("Already done for the user: {}. ", done_descs.join(", then "))
    };
    let tail_goal = if remaining_idx > 0 && remaining_idx < clauses.len() {
        clauses[remaining_idx..].join(" and ")
    } else {
        goal.to_string()
    };

    // 2) Layer 1: Procedural Routine Cache (zero tokens, <100 ms)
    if remaining_idx == 0 {
        if let Some((rname, actions)) = crate::skills::match_goal(goal) {
            crate::log::info(&format!("routine hit: {rname} ({} steps)", actions.len()));
            cx.emit(Ev::Status(format!("Running routine: {rname}")));
            let mut cur = observe_fast(cx);
            let mut stale = false;
            let mut typed_before = false;
            let mut rlog = vec![];
            let mut ok = true;
            for a in &actions {
                if cx.stopped() {
                    return Ok("Stopped".into());
                }
                match exec_timed(cx, a, &mut cur, &mut stale, &mut typed_before, goal, &mut rlog) {
                    Ok(Flow::Next) => {}
                    Ok(Flow::Replan(_)) | Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            crate::skills::record_replay(&rname, ok);
            if ok {
                let msg = format!("Ran routine {rname}.");
                cx.emit(Ev::Say(msg.clone()));
                return Ok(msg);
            }
            // graceful fallback to AI with steps already completed
            let note = if rlog.is_empty() {
                String::new()
            } else {
                format!("Routine \"{rname}\" started these steps before UI changed: {}. Finish the task. ", rlog.join("; "))
            };
            return agent_loop(cx, goal, &note, None);
        }
    }

    // 3) Parallel speculative observation + Decision Router
    // Skip the ~700 ms router call when the request is obviously a computer-use or output-styling action!
    let obvious_action = is_obvious_computer_task(&tail_goal);
    let mut pre_obs: Option<Obs> = None;
    if decision::enabled(&cx.s) && cx.s.use_router && !routed && !obvious_action && (voice || looks_like_question(&tail_goal)) && remaining_idx == 0 {
        // Speculatively read a11y tree on a background thread while the router runs!
        let s_obs = cx.s.clone();
        let obs_handle = std::thread::spawn(move || observe_fast_settings(&s_obs));

        let mut choices = vec![
            ("computer".into(), "needs clicking, typing, opening apps/sites, reading the screen, or referencing what is on screen".into()),
            ("knowledge".into(), "small talk, or a general question (facts, how-to, writing, math) with no need to see or touch the computer".into()),
        ];
        if voice {
            choices.push(("ignore".into(), "not said to an assistant: background TV or video, talking to someone else, or speech-recognition garbage that makes no sense".into()));
        }
        let what = if voice {
            "This was heard by the microphone of a voice assistant that operates this computer. What is it?"
        } else {
            "Does the user's request need operating apps on the computer or looking at the screen, or is it a general question answerable from knowledge alone?"
        };
        let qs = [Q::pick("route", what, choices)];
        let route = decision::decide(&cx.s, &tail_goal, None, &qs);
        let spec = obs_handle.join().ok();
        if let Ok(a) = route {
            if a[0].pick == "ignore" && a[0].confidence > 0.6 {
                crate::log::info(&format!("not for Glide: {goal}"));
                return Ok(IGNORED.into());
            }
            if a[0].pick == "knowledge" && a[0].confidence > 0.72 && !references_screen(&tail_goal) {
                return answer_only(cx, &tail_goal);
            }
        }
        pre_obs = spec;
    }

    agent_loop(cx, &tail_goal, &already, pre_obs)
}

fn is_obvious_computer_task(g: &str) -> bool {
    let l = local::clean(g);
    let first = l.split_whitespace().next().unwrap_or("");
    let action_verb = matches!(
        first,
        "open" | "launch" | "start" | "draw" | "click" | "type" | "write" | "send" | "reply" | "compose"
            | "scroll" | "close" | "move" | "drag" | "create" | "make" | "edit" | "fill" | "download"
            | "install" | "find" | "show" | "switch" | "play" | "search" | "select" | "copy" | "paste"
            | "save" | "delete" | "run" | "press" | "go" | "visit" | "navigate" | "rewrite" | "highlight"
    );
    action_verb && l.split_whitespace().count() >= 2
}

fn looks_like_question(g: &str) -> bool {
    let l = g.trim().to_lowercase();
    l.ends_with('?')
        || ["what", "why", "how", "who", "when", "where", "which", "is ", "are ", "can ", "does ", "do ", "tell me", "explain", "calculate", "define", "translate", "summarize"]
            .iter()
            .any(|w| l.starts_with(w))
}

fn references_screen(g: &str) -> bool {
    let l = g.to_lowercase();
    ["this page", "this screen", "on screen", "this window", "this tab", "this error", "this file", "this email", "this video", "what's on", "whats on", "here", "open "]
        .iter()
        .any(|w| l.contains(w))
}

/// Answer a general knowledge question using the Quick Model (if configured)
/// with sentence-streaming TTS so the first sentence starts speaking in ~0.4 s.
fn answer_only(cx: &mut Ctx, goal: &str) -> Result<String> {
    cx.emit(Ev::Status("Thinking".into()));
    let mut sys = "You are Glide, a quick, warm, witty voice assistant that also operates this computer. Answer in at most 2–3 short sentences, plain words, no markdown.".to_string();
    let mem = crate::memory::prompt_block(400);
    if !mem.is_empty() {
        sys.push_str("\n");
        sys.push_str(mem.trim());
    }
    if !cx.s.custom_instructions.trim().is_empty() {
        sys.push_str(&format!("\nUser's instructions: {}", cx.s.custom_instructions.trim()));
    }
    let mut msgs = vec![Msg::system(sys)];
    // Include recent conversation turns for natural follow-up Q&A
    let recent: Vec<Turn> = cx
        .sh
        .recent
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.at.elapsed() < Duration::from_secs(900))
        .cloned()
        .collect();
    for t in recent.iter().rev().take(4).rev() {
        msgs.push(Msg::user(t.goal.clone()));
        msgs.push(Msg::assistant(t.outcome.clone()));
    }
    msgs.push(Msg::user(goal));

    let mref = cx.s.quick_model().clone();
    let mut buf = String::new();
    let mut sent_any = false;
    let r = providers::chat(&cx.s, &mref, &msgs, 260, false, &cx.sh.stop, &mut |d| {
        buf.push_str(d);
        // Stream completed sentences immediately to TTS!
        while let Some(end) = find_sentence_end(&buf) {
            let sentence = buf[..=end].trim().to_string();
            buf = buf[end + 1..].to_string();
            if sentence.len() >= 4 {
                cx.emit(Ev::Say(sentence));
                sent_any = true;
            }
        }
    })?;
    crate::usage::record(false, r.usage);
    let rem = buf.trim().to_string();
    if !rem.is_empty() {
        cx.emit(Ev::Say(rem));
        sent_any = true;
    }
    let full = r.text.trim().to_string();
    if !sent_any && !full.is_empty() {
        cx.emit(Ev::Say(full.clone()));
    }
    Ok(full)
}

fn find_sentence_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if i >= 12 && matches!(b, b'.' | b'!' | b'?' | b'\n') {
            if b == b'\n' || bytes.get(i + 1).map(|n| *n == b' ' || *n == b'\n').unwrap_or(false) {
                return Some(i);
            }
        }
    }
    None
}

enum LocalOut {
    Done(String),
    Spoken(String),
    NeedsAi,
}

fn do_local(cx: &mut Ctx, l: &Local) -> Result<LocalOut> {
    let before = wm::active().map(|w| w.id);
    match l {
        Local::OpenApp(a) => {
            cx.emit(Ev::Progress(l.describe()));
            open_app_reuse(cx, a)?;
            a11y::invalidate();
            wait_new_window(cx, before);
            Ok(LocalOut::Done(l.describe()))
        }
        Local::OpenUrl { url, browser } => {
            cx.emit(Ev::Progress(l.describe()));
            open_url_reuse(cx, url, browser.as_deref())?;
            a11y::invalidate();
            wait_new_window(cx, before);
            Ok(LocalOut::Done(l.describe()))
        }
        Local::OpenPath(p) => {
            cx.emit(Ev::Progress(l.describe()));
            crate::apps::open_path(p)?;
            a11y::invalidate();
            wait_new_window(cx, before);
            Ok(LocalOut::Done(l.describe()))
        }
        Local::Keys { keys, .. } => {
            cx.emit(Ev::Progress(l.describe()));
            cx.input.keys(keys)?;
            a11y::invalidate();
            Ok(LocalOut::Done(l.describe()))
        }
        Local::Type { text, enter } => {
            cx.emit(Ev::Progress(l.describe()));
            focus_a_field(cx);
            let is_term = is_terminal_window(wm::active().as_ref());
            cx.input.type_text_in(text, is_term)?;
            if *enter {
                cx.input.keys("enter")?;
            }
            a11y::invalidate();
            Ok(LocalOut::Done(l.describe()))
        }
        Local::Scroll(n) => {
            cx.emit(Ev::Progress(l.describe()));
            cx.input.scroll(*n, 0)?;
            a11y::invalidate();
            Ok(LocalOut::Done(l.describe()))
        }
        Local::Focus(t) => {
            cx.emit(Ev::Progress(l.describe()));
            let w = wm::find(t).ok_or_else(|| anyhow!("no window like '{t}'"))?;
            wm::focus(w.id);
            a11y::invalidate();
            Ok(LocalOut::Done(l.describe()))
        }
        Local::Click { target, button, n } => {
            let mut o = observe_fast(cx);
            // 1) Try 0 ms local a11y match first
            let mut resolved: Option<(i32, i32, String, Option<Elem>)> = local_match_elem(&o.elems, target)
                .map(|el| (el.center().0, el.center().1, el.name.clone(), Some(el.clone())));
            // 2) Fast Decision API click (~350 ms, ZERO main LLM calls!): picks from a11y or visual grid
            if resolved.is_none() && decision::enabled(&cx.s) {
                if let Some((x, y, name)) = resolve_target(cx, target, &mut o) {
                    let el = o.elems.iter().find(|e| e.center() == (x, y)).cloned();
                    resolved = Some((x, y, name, el));
                }
            }
            if let Some((x, y, name, elem)) = resolved {
                let win_title = o.win.as_ref().map(|w| w.title.clone()).unwrap_or_default();
                let act = Action { kind: "click".into(), target: Some(name.clone()), button: Some(button.clone()), n: Some(*n), ..Default::default() };
                // Only pause for genuinely risky actions (delete / money / send / post) — local 0 ms check
                if cx.s.confirm_risky {
                    if let Some(why) = crate::safety::needs_ok(&act, Some(&name), &win_title, false, &cx.s) {
                        set_cursor(cx, x, y);
                        let app = o.win.as_ref().map(|w| w.app.clone()).unwrap_or_default();
                        *cx.sh.ok_view.lock().unwrap() = Some(OkView { window: win_title, app, shot: target_crop(x, y) });
                        if !ask_ok(cx, &why) {
                            return Ok(LocalOut::Done("Cancelled".into()));
                        }
                    }
                }
                cx.emit(Ev::Progress(format!("Clicking {}", plan::clip(&name, 30))));
                glide_to(cx, x, y);
                let plain = *n == 1 && button == "left";
                let done = !cx.s.real_mouse && plain && elem.as_ref().map(|e| a11y::activate(e)).unwrap_or(false);
                if !done {
                    cx.input.click(x, y, button, *n)?;
                }
                a11y::invalidate();
                return Ok(LocalOut::Done(format!("Clicked {}", plan::clip(&name, 30))));
            }
            Ok(LocalOut::NeedsAi)
        }
        Local::Window { op, target } => {
            let w = match target {
                Some(t) => wm::find(t).ok_or_else(|| anyhow!("no window like '{t}'"))?,
                None => wm::active().filter(|w| w.pid != wm::own_pid()).ok_or_else(|| anyhow!("no active window"))?,
            };
            cx.emit(Ev::Progress(l.describe()));
            let ok = match op {
                WinOp::Minimize => wm::minimize(w.id),
                WinOp::Maximize => wm::maximize(w.id),
                WinOp::SnapLeft => wm::snap(w.id, true),
                WinOp::SnapRight => wm::snap(w.id, false),
                WinOp::Close => wm::close(w.id),
            };
            a11y::invalidate();
            if !ok {
                return Err(anyhow!("couldn't update window '{}'", w.title));
            }
            Ok(LocalOut::Done(l.describe()))
        }
        Local::Answer(ans) => Ok(LocalOut::Spoken(ans.clone())),
        Local::ReadClipboard => {
            let txt = crate::ui::clipboard_text().unwrap_or_default();
            if txt.trim().is_empty() {
                Ok(LocalOut::Spoken("Your clipboard is empty.".into()))
            } else {
                Ok(LocalOut::Spoken(format!("On your clipboard: {}", plan::clip(txt.trim(), 180))))
            }
        }
        Local::TakeScreenshot => {
            let dir = dirs::picture_dir().or_else(dirs::desktop_dir).unwrap_or_else(crate::config::data_dir);
            let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let path = dir.join(format!("glide-screenshot-{ts}.png"));
            let frame = screen::capture()?;
            screen::save_png(&frame, &path)?;
            Ok(LocalOut::Spoken(format!("Screenshot saved to {}.", path.file_name().unwrap_or_default().to_string_lossy())))
        }
        Local::LockScreen => {
            #[cfg(windows)]
            {
                let _ = std::process::Command::new("rundll32.exe").args(["user32.dll,LockWorkStation"]).spawn();
            }
            #[cfg(not(windows))]
            {
                let _ = std::process::Command::new("loginctl").arg("lock-session").spawn();
            }
            Ok(LocalOut::Done("Locked screen".into()))
        }
        Local::Remind { in_secs, text } => {
            let r = crate::proactive::add_reminder(*in_secs, text.clone());
            Ok(LocalOut::Spoken(format!("Got it. I'll remind you about {} in {}.", r.text, local::format_duration(*in_secs))))
        }
        Local::ListReminders => {
            let list = crate::proactive::list_reminders();
            if list.is_empty() {
                Ok(LocalOut::Spoken("You have no active timers or reminders.".into()))
            } else {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let desc: Vec<String> = list.iter().take(4).map(|r| format!("{} in {}", r.text, local::format_duration(r.fire_at.saturating_sub(now)))).collect();
                Ok(LocalOut::Spoken(format!("Active reminders: {}.", desc.join("; "))))
            }
        }
        Local::CancelReminders => {
            let n = crate::proactive::cancel_all_reminders();
            Ok(LocalOut::Spoken(if n == 0 { "No active timers to cancel.".into() } else { format!("Cleared {n} reminder(s).") }))
        }
        Local::Remember(fact) => {
            let saved = crate::memory::remember(fact);
            Ok(LocalOut::Spoken(format!("Got it, I'll remember: {saved}.")))
        }
        Local::Forget(q) => {
            let n = crate::memory::forget(q);
            Ok(LocalOut::Spoken(if n == 0 { format!("I didn't have anything saved matching {q}.") } else { format!("Forgot {n} item(s).") }))
        }
        Local::ListMemory => {
            let m = crate::memory::snapshot();
            if m.facts.is_empty() && m.user_name.is_empty() {
                Ok(LocalOut::Spoken("I haven't saved any personal facts yet. Tell me 'remember that...' anytime.".into()))
            } else {
                let mut parts = vec![];
                if !m.user_name.is_empty() {
                    parts.push(format!("your name is {}", m.user_name));
                }
                for f in m.facts.iter().rev().take(4) {
                    parts.push(f.text.clone());
                }
                Ok(LocalOut::Spoken(format!("I remember: {}.", parts.join("; "))))
            }
        }
        Local::SaveRoutine(name) => match crate::skills::save_last_as(name) {
            Ok(n) => Ok(LocalOut::Spoken(format!("Saved routine {n}. Just say '{n}' anytime to run it instantly."))),
            Err(e) => Ok(LocalOut::Spoken(e)),
        },
        Local::Briefing => Ok(LocalOut::Spoken(crate::proactive::briefing())),
        Local::Output(patch) => {
            if patch.copy {
                let txt = cx.sh.reply.lock().unwrap().text.clone();
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(txt);
                }
                return Ok(LocalOut::Done("Copied output".into()));
            }
            cx.sh.reply.lock().unwrap().apply_patch(patch);
            (cx.notify)();
            Ok(LocalOut::Done(l.describe()))
        }
        Local::SetAudio(on) => {
            cx.emit(Ev::AudioToggle(*on));
            Ok(LocalOut::Done(l.describe()))
        }
        Local::SetLive(on) => {
            cx.emit(Ev::LiveToggle(*on));
            Ok(LocalOut::Done(l.describe()))
        }
        Local::Stop => Ok(LocalOut::Done("Stopped".into())),
    }
}

fn is_terminal_window(w: Option<&Win>) -> bool {
    let Some(w) = w else { return false };
    let t = format!("{} {}", w.app.to_lowercase(), w.title.to_lowercase());
    ["terminal", "konsole", "xterm", "alacritty", "kitty", "tilix", "wezterm", "gnome-terminal", "powershell", "cmd.exe", "bash", "zsh"]
        .iter()
        .any(|k| t.contains(k))
}

/// Before typing locally: if no text field has focus but the window has
/// exactly one, click it (a cheap accessibility check, no model call).
fn focus_a_field(cx: &mut Ctx) {
    let Some(w) = wm::active().filter(|w| w.pid != wm::own_pid()) else { return };
    let el = a11y::snapshot(w.pid, &w.title, Duration::from_millis(250), 120);
    if el.is_empty() {
        return;
    }
    let editable = |r: &str| matches!(r, "input" | "text" | "terminal" | "document" | "combo" | "edit");
    if el.iter().any(|e| e.focused && editable(&e.role)) {
        return;
    }
    let fields: Vec<&Elem> = el.iter().filter(|e| editable(&e.role)).collect();
    if fields.len() == 1 {
        let (x, y) = fields[0].center();
        set_cursor(cx, x, y);
        let _ = cx.input.click(x, y, "left", 1);
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// After opening something, wait (locally, for free) until a new window takes focus.
fn wait_new_window(cx: &Ctx, before: Option<u64>) {
    let title0 = wm::active().map(|w| w.title).unwrap_or_default();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(2600) && !cx.stopped() {
        std::thread::sleep(Duration::from_millis(25));
        if let Some(w) = wm::active() {
            if w.pid == wm::own_pid() {
                continue;
            }
            if Some(w.id) != before || (t0.elapsed() > Duration::from_millis(90) && w.title != title0) {
                // let it finish painting: return as soon as the screen is still
                let stop = || cx.stopped();
                let _ = screen::settle(80, 1500, &stop);
                return;
            }
        }
    }
}

const BROWSERS: [&str; 9] = ["firefox", "chrome", "chromium", "brave", "edge", "opera", "vivaldi", "librewolf", "zen"];

fn is_browser(w: &Win) -> bool {
    let a = w.app.to_lowercase();
    BROWSERS.iter().any(|b| a.contains(b))
}

/// An app that is already running is brought to the front, not started again:
/// a second launch means a second window or tab and a confused next step.
fn app_matches(w: &Win, q: &str) -> bool {
    // "Google Chrome" vs WM class "google-chrome", "com.github.maoschanz.drawing" vs "drawing"
    let norm = |x: &str| x.to_lowercase().replace(['-', '_', '.'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let (a, q) = (norm(&w.app), norm(q));
    !a.is_empty() && !q.is_empty() && (a == q || a.contains(&q) || (a.len() >= 3 && q.contains(&a)))
}

fn running_app(app: &str) -> Option<Win> {
    let q = app.trim().to_lowercase();
    if q.len() < 3 {
        return None;
    }
    wm::others().into_iter().find(|w| app_matches(w, &q))
}

fn open_app_reuse(cx: &mut Ctx, app: &str) -> Result<String> {
    // opened while the user was still talking: wait for its window instead of starting it twice
    if take_pre_opened(&cx.sh, &app.trim().to_lowercase()).is_some() {
        for _ in 0..60 {
            if let Some(w) = running_app(app) {
                wm::focus(w.id);
                std::thread::sleep(Duration::from_millis(80));
                return Ok(format!("{} (opened while you were talking)", w.title));
            }
            std::thread::sleep(Duration::from_millis(70));
        }
    }
    if let Some(w) = running_app(app) {
        wm::focus(w.id);
        std::thread::sleep(Duration::from_millis(120));
        cx.emit(Ev::Step(format!("{} is already open", app)));
        return Ok(format!("{} (already open, brought to front)", w.title));
    }
    crate::apps::open_app(app)
}

/// The first page of a task opens normally; every later one goes into that
/// same browser tab (ctrl+L, URL, Enter) instead of piling up new tabs.
fn open_url_reuse(cx: &mut Ctx, url: &str, browser: Option<&str>) -> Result<String> {
    if browser.map(|b| b.trim().is_empty()).unwrap_or(true) {
        // opened while the user was still talking: that tab is this task's tab
        if let Some(p) = take_pre_opened(&cx.sh, &crate::apps::normalize_url(url)) {
            let mut win = p.win;
            for _ in 0..40 {
                if win.is_some() {
                    break;
                }
                win = wm::active().filter(is_browser).map(|w| w.id);
                std::thread::sleep(Duration::from_millis(50));
            }
            if let Some(id) = win {
                wm::focus(id);
                cx.web_win = Some(id);
                std::thread::sleep(Duration::from_millis(80));
            }
            return Ok(format!("{url} (opened while you were talking)"));
        }
        if let Some(id) = cx.web_win {
            if let Some(w) = wm::others().into_iter().find(|w| w.id == id && is_browser(w)) {
                wm::focus(w.id);
                std::thread::sleep(Duration::from_millis(120));
                cx.input.keys("ctrl+l")?;
                std::thread::sleep(Duration::from_millis(60));
                cx.input.type_text(&crate::apps::normalize_url(url))?;
                cx.input.keys("enter")?;
                return Ok(format!("{url} (same tab)"));
            }
        }
    }
    let r = crate::apps::open_url(url, browser)?;
    // remember the browser window the page landed in
    for _ in 0..30 {
        if let Some(w) = wm::active().filter(is_browser) {
            cx.web_win = Some(w.id);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(r)
}

fn is_canvas_app(w: Option<&Win>) -> bool {
    let Some(w) = w else { return false };
    let t = format!("{} {}", w.app.to_lowercase(), w.title.to_lowercase());
    ["gimp", "krita", "inkscape", "kolourpaint", "drawing", "pinta", "mspaint", "paint", "mypaint", "blender", "figma", "tuxpaint", "excalidraw"]
        .iter()
        .any(|k| t.contains(k))
}

/// Fast a11y-only observation (no screen pixel capture!).
fn observe_fast(cx: &Ctx) -> Obs {
    observe_fast_settings(&cx.s)
}

/// Parallel a11y + pixel capture when we already know a screenshot is needed (e.g. drawing/canvas apps).
fn observe_with_frame_parallel(cx: &Ctx) -> Obs {
    let s = cx.s.clone();
    let a11y_h = std::thread::spawn(move || observe_fast_settings(&s));
    screen::HIDE_OVERLAY.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(8));
    let frame = screen::capture().ok();
    screen::HIDE_OVERLAY.store(false, Ordering::SeqCst);
    let tiles = frame.as_ref().map(screen::tiles);
    let mut obs = a11y_h.join().unwrap_or_else(|_| observe_fast(cx));
    obs.frame = frame;
    obs.tiles = tiles;
    obs
}

fn observe_fast_settings(s: &Settings) -> Obs {
    let screen = screen::screen_size();
    let scale = (s.screenshot_max_width as f64 / screen.0 as f64).min(1.0);
    let win = wm::active().filter(|w| w.pid != wm::own_pid());
    let elems = if s.use_accessibility {
        match &win {
            Some(w) => a11y::snapshot(w.pid, &w.title, Duration::from_millis(200), 160),
            None => vec![],
        }
    } else {
        vec![]
    };
    Obs { win, elems, frame: None, tiles: None, scale, screen, crop: None }
}

/// Lazily attach pixel frame + tile hashes to an existing `Obs` ONLY when a screenshot is needed.
fn attach_frame(cx: &Ctx, o: &mut Obs) {
    if o.frame.is_some() {
        return;
    }
    screen::HIDE_OVERLAY.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(10));
    let f = screen::capture().ok();
    screen::HIDE_OVERLAY.store(false, Ordering::SeqCst);
    o.tiles = f.as_ref().map(screen::tiles);
    o.frame = f;
}

fn wall_clock_hms() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let h = (secs / 3600) % 24;
    let m = (secs / 60) % 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02} UTC")
}

fn obs_text(o: &Obs) -> String {
    let mut t = format!(
        "Screen {}x{} shown in a {}x{} coordinate space. Clock: {}.\n",
        o.screen.0,
        o.screen.1,
        (o.screen.0 as f64 * o.scale).round(),
        (o.screen.1 as f64 * o.scale).round(),
        wall_clock_hms()
    );
    if let Some((ox, oy, cs)) = o.crop {
        t.push_str(&format!("Note: Screenshot is a zoomed crop starting at full-screen ({ox},{oy}) with scale {cs:.3}; coordinates inside it are relative to the crop.\n"));
    }
    match &o.win {
        Some(w) => t.push_str(&format!("Active window: \"{}\" ({})\n", plan::clip(&w.title, 90), w.app)),
        None => t.push_str("Active window: none (desktop)\n"),
    }
    let others: Vec<String> = wm::others()
        .into_iter()
        .filter(|w| Some(w.id) != o.win.as_ref().map(|a| a.id))
        .take(12)
        .map(|w| format!("\"{}\"", plan::clip(&w.title, 50)))
        .collect();
    if !others.is_empty() {
        t.push_str(&format!("Other windows: {}\n", others.join(", ")));
    }
    let own = screen::own_rects();
    if !own.is_empty() {
        let r: Vec<String> = own
            .iter()
            .map(|(x, y, w, h)| format!("{:.0},{:.0} {:.0}x{:.0}", *x as f64 * o.scale, *y as f64 * o.scale, *w as f64 * o.scale, *h as f64 * o.scale))
            .collect();
        t.push_str(&format!("Grey box at {} is Glide's own panel. Never click there.\n", r.join("; ")));
    }
    if o.elems.is_empty() {
        t.push_str("No accessibility elements available for this window.\n");
    } else {
        t.push_str("Elements in the active window (id role \"name\" @x,y):\n");
        t.push_str(&a11y::render(&o.elems, o.scale));
    }
    t
}

fn img_of(cx: &Ctx, o: &Obs, max_w: u32) -> Option<ImageData> {
    let f = o.frame.as_ref()?;
    if cx.s.som_tags {
        screen::encode_som(f, &o.elems, max_w, cx.s.jpeg_quality).ok().map(|(i, _)| i)
    } else {
        screen::encode(f, max_w, cx.s.jpeg_quality).ok().map(|(i, _)| i)
    }
}

fn to_screen(o: &Obs, x: f64, y: f64) -> (i32, i32) {
    let (px, py) = if let Some((ox, oy, cs)) = o.crop {
        (ox as i32 + (x / cs).round() as i32, oy as i32 + (y / cs).round() as i32)
    } else {
        ((x / o.scale).round() as i32, (y / o.scale).round() as i32)
    };
    // a point the model made up off the edge must never send the mouse off screen
    let (sw, sh) = if o.screen.0 > 0 { o.screen } else { screen::screen_size() };
    (px.clamp(0, sw as i32 - 1), py.clamp(0, sh as i32 - 1))
}

/// Keep drawing inside the app being drawn in: a stroke that leaves the
/// window drags across other apps, the panel or the desktop.
fn inside_window(o: &Obs, p: (i32, i32)) -> (i32, i32) {
    match o.win.as_ref().map(|w| w.rect) {
        Some((x, y, w, h)) if w > 40 && h > 40 => (p.0.clamp(x + 4, x + w - 5), p.1.clamp(y + 4, y + h - 5)),
        _ => p,
    }
}

enum Stream {
    Say(String),
    Act(Action),
    End(Result<(String, crate::usage::Usage)>),
}

fn agent_loop(cx: &mut Ctx, goal: &str, already: &str, mut pre_obs: Option<Obs>) -> Result<String> {
    let mut log: Vec<String> = vec![];
    let mut executed_actions: Vec<Action> = vec![];
    let mut force_image = false;
    let mut last_sent: Option<Tiles> = None;
    let mut notes = already.to_string();
    let mut last_say = String::new();
    let mut steps = 0u32;
    let mut main_calls = 0u32;
    let mut last_why = String::new();
    let mut same_why = 0u32;
    let mut fails_in_a_row = 0u32;
    let mut empty_rounds = 0u32;
    let mut markup_rounds = 0u32;
    let mut drawing_rounds = 0u32;
    let mut guard = LoopGuard::default();
    let is_stroke = |a: &Action| matches!(a.kind.as_str(), "stroke" | "drag");
    let recent: Vec<String> = cx
        .sh
        .recent
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.at.elapsed() < Duration::from_secs(900))
        .map(|t| format!("- \"{}\" [in {}] → {}", plan::clip(&t.goal, 80), plan::clip(&t.window, 30), plan::clip(&t.outcome, 80)))
        .collect();

    loop {
        if cx.stopped() {
            return Ok("Stopped".into());
        }
        if steps >= cx.s.max_steps {
            return Err(anyhow!("Stopped after {} steps without finishing. Try a more specific request.", steps));
        }
        if cx.s.daily_budget_usd > 0.0 && crate::usage::today_cost() >= cx.s.daily_budget_usd {
            return Err(anyhow!("Today's budget of ${:.2} is used up.", cx.s.daily_budget_usd));
        }
        // plan-once: a task that needs more than 8 plans is going nowhere
        if main_calls >= 8 {
            return Err(anyhow!("I tried 8 plans and couldn't finish this. Tell me more precisely what you want."));
        }
        if guard.trips >= 2 {
            return Err(anyhow!("I was going in circles, so I stopped. Tell me how you'd like me to do it."));
        }
        take_steering(cx, &mut notes);
        let strokes_at_start = executed_actions.iter().filter(|a| is_stroke(a)).count();
        if !wait_until_clear(cx) {
            return Ok("Stopped".into());
        }

        // ---- observe (a11y FIRST; parallel pixels on canvas apps or when force_image is set!)
        cx.emit(Ev::Status("Looking".into()));
        let active_now = wm::active().filter(|w| w.pid != wm::own_pid());
        // web pages and canvases are only half described by the element list: look at them
        let visual_app = is_canvas_app(active_now.as_ref()) || active_now.as_ref().map(is_browser).unwrap_or(false);
        let mut probe = if pre_obs.is_none() && (force_image || !cx.s.screenshot_only_when_needed || visual_app) {
            observe_with_frame_parallel(cx)
        } else {
            pre_obs.take().unwrap_or_else(|| observe_fast(cx))
        };
        let thin = probe.elems.iter().filter(|e| !e.name.trim().is_empty()).count() < 3;
        let want_image = force_image || thin || visual_app || !cx.s.screenshot_only_when_needed;
        let mut image = None;
        let mut img_note = String::new();
        if want_image {
            attach_frame(cx, &mut probe);
            let diff_res = match (&last_sent, &probe.tiles) {
                (Some(a), Some(b)) => Some(screen::diff(a, b)),
                _ => None,
            };
            match diff_res {
                Some(None) if !force_image => {
                    img_note = "(The screen has not changed since the last screenshot you saw.)\n".into();
                }
                Some(Some(((rx, ry, rw, rh), frac))) if cx.s.diff_crop && !force_image && !visual_app && frac < 0.35 && probe.elems.is_empty() => {
                    // Small changed region (e.g. popup/menu) -> send a padded diff-crop (saves 60-80% vision tokens)
                    if let Some(f) = &probe.frame {
                        let px = rx.saturating_sub(48);
                        let py = ry.saturating_sub(48);
                        let pw = (rw + 96).min(f.w - px);
                        let ph = (rh + 96).min(f.h - py);
                        if let Ok((img, cs)) = screen::encode_region(f, px, py, pw, ph, cx.s.screenshot_max_width.min(960), cx.s.jpeg_quality) {
                            probe.crop = Some((px, py, cs));
                            image = Some(img);
                        }
                    }
                    if let Some(f) = &probe.frame {
                        last_sent = Some(screen::tiles(f));
                    }
                }
                _ => {
                    // the active window at native resolution, every element numbered on it
                    match window_som(&probe) {
                        Some((img, _, (wx, wy, cs))) if probe.win.is_some() => {
                            probe.crop = Some((wx, wy, cs));
                            image = Some(img);
                        }
                        _ => image = img_of(cx, &probe, cx.s.screenshot_max_width),
                    }
                    if let Some(f) = &probe.frame {
                        last_sent = Some(screen::tiles(f));
                    }
                }
            }
        }
        force_image = false;

        // ---- ask the planner model
        let mut user = format!("Task: {goal}\n");
        {
            let rep = cx.sh.reply.lock().unwrap();
            if rep.visible && !rep.text.trim().is_empty() {
                user.push_str(&format!(
                    "Current on-screen Glide output card (size={:.0}px, bold={}): \"{}\"\n",
                    rep.font_size,
                    rep.bold,
                    plan::clip(&rep.text, 220)
                ));
            }
        }
        if !recent.is_empty() {
            user.push_str(&format!("Recent session context:\n{}\n", recent.join("\n")));
        }
        if !notes.is_empty() {
            user.push_str(&format!("Notes: {notes}\n"));
        }
        if !log.is_empty() {
            let start = log.len().saturating_sub(14);
            user.push_str(&format!("Steps done so far:\n{}\n", log[start..].join("\n")));
        }
        user.push_str(&obs_text(&probe));
        user.push_str(&img_note);
        if image.is_none() && img_note.is_empty() {
            user.push_str("(No screenshot this time; use {\"do\":\"read\"} for page text or {\"do\":\"look\"} for pixels.)\n");
        }
        let mut m = Msg::user(user);
        m.image = image;
        let msgs = vec![Msg::system(system_prompt(&cx.s)), m];

        cx.emit(Ev::Status("Planning".into()));
        cx.sh.overlay.lock().unwrap().thinking = true;
        main_calls += 1;
        let t_plan = Instant::now();
        let (stx, srx) = channel::<Stream>();
        let s2 = cx.s.clone();
        let sh2 = cx.sh.clone();
        let notify = cx.notify.clone();
        let handle = std::thread::spawn(move || {
            let mut sp = StreamParser::default();
            let stx2 = stx.clone();
            let r = providers::chat(&s2, &s2.main, &msgs, s2.max_tokens, true, &sh2.stop, &mut |d| {
                for e in sp.feed(d) {
                    let _ = match e {
                        Event::Say(t) => stx2.send(Stream::Say(t)),
                        Event::Act(a) => stx2.send(Stream::Act(a)),
                    };
                    notify();
                }
            });
            let _ = stx.send(Stream::End(r.map(|r| (r.text, r.usage))));
        });

        let mut executed = 0usize;
        let mut streamed: Vec<Action> = vec![];
        let mut broke: Option<String> = None;
        let mut final_text = String::new();
        let mut typed_before = false;
        let mut current = probe;
        let mut stale = false;

        // run actions as they arrive (15 ms poll for ultra-snappy streaming bursts)
        loop {
            let msg = match srx.recv_timeout(Duration::from_millis(15)) {
                Ok(m) => m,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if cx.stopped() {
                        break;
                    }
                    continue;
                }
                Err(_) => break,
            };
            match msg {
                Stream::Say(t) => {
                    last_say = t.clone();
                    cx.emit(Ev::Say(t));
                }
                Stream::Act(a) => {
                    streamed.push(a.clone());
                    if broke.is_some() || cx.stopped() {
                        continue;
                    }
                    cx.sh.overlay.lock().unwrap().thinking = false;
                    let sg = action_sig(&a, &current);
                    if let Some(why) = guard.check(sg.as_deref(), main_calls, &a) {
                        broke = Some(why);
                        continue;
                    }
                    match exec_timed(cx, &a, &mut current, &mut stale, &mut typed_before, goal, &mut log) {
                        Ok(Flow::Next) => {
                            guard.record(sg.as_deref(), main_calls);
                            executed_actions.push(a);
                            executed += 1;
                            steps += 1;
                        }
                        Ok(Flow::Replan(why)) => {
                            executed += 1;
                            steps += 1;
                            broke = Some(why);
                        }
                        Err(e) => {
                            let m = crate::keys::redact(&e.to_string());
                            log.push(format!("{}. {} → failed: {}", log.len() + 1, a.describe(), m));
                            broke = Some(format!("The step \"{}\" failed: {m}", a.describe()));
                        }
                    }
                }
                Stream::End(r) => {
                    Stats::add(&cx.stats.plan_ms, t_plan.elapsed().as_millis() as u64);
                    Stats::add(&cx.stats.plan_calls, 1);
                    match r {
                        Ok((t, u)) => {
                            crate::usage::record(false, u);
                            final_text = t;
                        }
                        Err(e) => {
                            if cx.stopped() {
                                return Ok("Stopped".into());
                            }
                            return Err(e);
                        }
                    }
                    break;
                }
            }
        }
        let _ = handle.join();
        cx.sh.overlay.lock().unwrap().thinking = false;
        if cx.stopped() {
            return Ok("Stopped".into());
        }

        let parsed = plan::parse_plan(&final_text);
        if parsed.is_none() && plan::has_markup(&final_text) && executed == 0 {
            markup_rounds += 1;
            crate::log::warn("model replied with tool-call markup instead of JSON");
            if markup_rounds >= 2 {
                return Err(anyhow!("The model keeps replying in a format Glide can't read. Try another model in Settings."));
            }
            notes = format!("{already}Your last reply wasn't the JSON object. Reply with the JSON object only, no tool calls or markup.");
            continue;
        }
        let readable = parsed.is_some();
        let plan = parsed.unwrap_or_default();
        if streamed.is_empty() && !plan.actions.is_empty() && broke.is_none() {
            if let Some(say) = &plan.say {
                if *say != last_say {
                    last_say = say.clone();
                    cx.emit(Ev::Say(say.clone()));
                }
            }
            // Pre-resolve multiple unresolved "target" labels in ONE single batched Decision API call!
            let batch_targets = batch_resolve_targets(cx, &plan.actions, &current);
            for (idx, a) in plan.actions.iter().enumerate() {
                if cx.stopped() {
                    return Ok("Stopped".into());
                }
                let mut a_run = a.clone();
                if a_run.id.is_none() && a_run.x.is_none() {
                    if let Some(t) = &a_run.target {
                        if let Some(eid) = batch_targets.get(t) {
                            a_run.id = Some(*eid);
                        }
                    }
                }
                let _ = idx;
                let sg = action_sig(&a_run, &current);
                if let Some(why) = guard.check(sg.as_deref(), main_calls, &a_run) {
                    broke = Some(why);
                    break;
                }
                match exec_timed(cx, &a_run, &mut current, &mut stale, &mut typed_before, goal, &mut log) {
                    Ok(Flow::Next) => {
                        guard.record(sg.as_deref(), main_calls);
                        executed_actions.push(a.clone());
                        executed += 1;
                        steps += 1;
                    }
                    Ok(Flow::Replan(why)) => {
                        steps += 1;
                        broke = Some(why);
                        break;
                    }
                    Err(e) => {
                        broke = Some(format!("The step \"{}\" failed: {}", a.describe(), crate::keys::redact(&e.to_string())));
                        break;
                    }
                }
            }
        } else if final_text.trim().is_empty() || (!readable && executed == 0) {
            if plan::extract_json(&final_text).is_none() && !final_text.trim().is_empty() {
                let t = plan::clip(&plan::clean_text(final_text.trim()), 300);
                if t.is_empty() {
                    return Err(anyhow!("The model sent a reply Glide couldn't read."));
                }
                cx.emit(Ev::Say(t.clone()));
                return Ok(t);
            }
            return Err(anyhow!("The model sent an empty reply."));
        }

        if streamed.is_empty() && plan.actions.is_empty() {
            if let Some(say) = plan.say.as_ref().filter(|s| **s != last_say) {
                last_say = say.clone();
                cx.emit(Ev::Say(say.clone()));
            }
        }
        if let Some(q) = &plan.ask {
            cx.emit(Ev::Ask(q.clone()));
            return Ok(q.clone());
        }
        if let Some(why) = broke {
            crate::log::info(&format!("  replan: {}", plan::clip(&why, 160)));
            if let Some(msg) = why.strip_prefix("STOP:") {
                return Ok(msg.to_string());
            }
            let real_fail = !why.starts_with("You asked for a fresh look")
                && !why.starts_with("The user just added")
                && !why.starts_with("Read active window");
            if real_fail {
                fails_in_a_row += 1;
                if fails_in_a_row >= 3 {
                    return Err(anyhow!("I couldn't get this done ({}). Tell me how you'd like to go on.", plan::clip(why.trim_end_matches('.'), 90)));
                }
            }
            if why == last_why && real_fail {
                same_why += 1;
                if same_why >= 2 {
                    return Err(anyhow!("I'm stuck: {why} I tried 3 times, so I stopped to save calls."));
                }
            } else {
                same_why = 0;
                last_why = why.clone();
            }
            notes = format!("{already}{why}");
            // Only force a screenshot when a visual miss occurred or a11y is thin
            force_image = why.contains("look") || why.contains("Couldn't find") || current.elems.len() < 5;
            continue;
        }
        fails_in_a_row = 0;
        if plan.done {
            // Premature-stop guard: if the request has a second part ("open X and draw/write Y")
            // and we ONLY ran open/focus/wait so far, keep going to finish the second half!
            let multi_part = goal.to_lowercase().contains(" and ") || goal.to_lowercase().contains(" then ");
            let only_opened = !executed_actions.is_empty()
                && executed_actions.iter().all(|a| matches!(a.kind.as_str(), "open" | "focus" | "wait"));
            if multi_part && only_opened && main_calls < 3 {
                notes = format!("{already}The app is now open. Now complete the rest of the user's request: {goal}");
                force_image = true;
                continue;
            }
            if !executed_actions.is_empty() {
                crate::skills::record_success(goal, &executed_actions, cx.s.auto_learn_routines);
            }
            return Ok(if last_say.is_empty() { "Done".into() } else { last_say });
        }
        if executed == 0 {
            empty_rounds += 1;
            if empty_rounds >= 2 {
                return Ok(if last_say.is_empty() { "Done".into() } else { last_say });
            }
            force_image = true;
            notes = format!("{already}Your last reply had no actions. Plan concrete steps or set done.");
            continue;
        }
        // A drawing is never provably "finished", so the model keeps adding
        // strokes until the step cap. Two full drawing passes is the picture.
        if executed_actions.iter().filter(|a| is_stroke(a)).count() >= strokes_at_start + 3 {
            drawing_rounds += 1;
            if drawing_rounds >= 2 {
                if !executed_actions.is_empty() {
                    crate::skills::record_success(goal, &executed_actions, cx.s.auto_learn_routines);
                }
                return Ok("Done drawing.".into());
            }
            notes = format!("{already}You have drawn the picture once. Add only missing details in ONE more burst and set done:true.");
            force_image = true;
            continue;
        }
        // Plan ran out without `done`: ask cheap checker (text-only when a11y is rich!)
        if decision::enabled(&cx.s) {
            let mut o = observe_fast(cx);
            let need_img = o.elems.len() < 5 && decision::sees_images(&cx.s);
            let img = if need_img {
                attach_frame(cx, &mut o);
                img_of(cx, &o, 768)
            } else {
                None
            };
            let input = format!("User's request: {goal}\nSteps taken:\n{}\n\n{}", log.join("\n"), obs_text(&o));
            if let Ok(a) = decision::decide(&cx.s, &input, img.as_ref(), &[Q::yes("done", "The user's request has been fully completed, judging by the steps taken and the current screen.")]) {
                if a[0].yes > 0.8 {
                    if !executed_actions.is_empty() {
                        crate::skills::record_success(goal, &executed_actions, cx.s.auto_learn_routines);
                    }
                    return Ok(if last_say.is_empty() { "Done".into() } else { last_say });
                }
            }
            pre_obs = Some(o);
        }
        notes = already.to_string();
    }
}

/// What makes two steps "the same step": the action, its target and the window it ran in.
/// Bursty actions (strokes, repeated keys, waits) are meant to repeat and have none.
fn action_sig(a: &Action, o: &Obs) -> Option<String> {
    if matches!(a.kind.as_str(), "stroke" | "drag" | "wait" | "wait_visual" | "look" | "read" | "output" | "note") || a.repeat.unwrap_or(1) > 1 {
        return None;
    }
    let win = o.win.as_ref().map(|w| plan::clip(&w.title, 40)).unwrap_or_default();
    let xy = match (a.x, a.y) {
        (Some(x), Some(y)) => format!("{},{}", (x / 25.0).round(), (y / 25.0).round()),
        _ => String::new(),
    };
    Some(format!(
        "{}|{:?}|{}|{}|{}|{}|{}|{}|{}",
        a.kind,
        a.id,
        a.target.as_deref().unwrap_or("").to_lowercase(),
        a.text.as_deref().unwrap_or(""),
        a.keys.as_deref().unwrap_or(""),
        a.url.as_deref().or(a.app.as_deref()).unwrap_or(""),
        xy,
        win,
        ""
    ))
}

/// Stops the plan-run-plan loop from doing the same thing over and over
/// (it typed one URL three times into the same box).
#[derive(Default)]
struct LoopGuard {
    /// signature -> (rounds it ran in, last round)
    seen: std::collections::HashMap<String, (u32, u32)>,
    trips: u32,
}

impl LoopGuard {
    /// A step that already ran in two earlier rounds may not run again.
    fn check(&mut self, sig: Option<&str>, round: u32, a: &Action) -> Option<String> {
        let sig = sig?;
        match self.seen.get(sig) {
            Some(&(n, last)) if n >= 2 && last != round => {
                self.trips += 1;
                crate::log::info(&format!("  loop guard: \"{}\" already ran {n} times", plan::clip(&a.describe(), 80)));
                Some(format!(
                    "You already did \"{}\" in two earlier tries and the task still isn't done, so it doesn't work. Don't do it again: try a different way, or set done:true and say what is in the way.",
                    a.describe()
                ))
            }
            _ => None,
        }
    }
    fn record(&mut self, sig: Option<&str>, round: u32) {
        let Some(sig) = sig else { return };
        let e = self.seen.entry(sig.to_string()).or_insert((0, u32::MAX));
        if e.1 != round {
            e.0 += 1;
            e.1 = round;
        }
    }
}

#[cfg(test)]
mod loop_tests {
    use super::*;
    fn obs() -> Obs {
        Obs { win: None, elems: vec![], frame: None, tiles: None, scale: 1.0, screen: (1440, 810), crop: None }
    }
    #[test]
    fn third_identical_step_is_blocked() {
        let a: Action = serde_json::from_str(r#"{"do":"type","text":"https://kleki.com","enter":true}"#).unwrap();
        let o = obs();
        let sg = action_sig(&a, &o);
        let mut g = LoopGuard::default();
        for round in 1..=2 {
            assert!(g.check(sg.as_deref(), round, &a).is_none());
            g.record(sg.as_deref(), round);
        }
        // the same step again in the same round is fine (a burst), a third round is not
        assert!(g.check(sg.as_deref(), 2, &a).is_none());
        assert!(g.check(sg.as_deref(), 3, &a).is_some());
        assert_eq!(g.trips, 1);
    }
    #[test]
    fn strokes_and_repeats_never_trip() {
        let s: Action = serde_json::from_str(r#"{"do":"stroke","points":[[1,2],[3,4]]}"#).unwrap();
        let k: Action = serde_json::from_str(r#"{"do":"key","keys":"left","repeat":6}"#).unwrap();
        assert!(action_sig(&s, &obs()).is_none());
        assert!(action_sig(&k, &obs()).is_none());
    }
}

/// If the screen is locked or a password prompt is up, say so once and wait.
fn wait_until_clear(cx: &Ctx) -> bool {
    let first = match crate::lock::check() {
        None => return true,
        Some(b) => b,
    };
    crate::log::info(&format!("waiting: {first:?}"));
    cx.emit(Ev::Say(first.spoken()));
    let locked = matches!(first, crate::lock::Block::Locked);
    cx.emit(Ev::Status(if locked { "Waiting for you to unlock" } else { "Waiting for your password" }.into()));
    crate::cursor::hide();
    let mut clear_since: Option<Instant> = None;
    loop {
        if cx.stopped() {
            return false;
        }
        match crate::lock::check() {
            Some(_) => clear_since = None,
            None => {
                let t = *clear_since.get_or_insert_with(Instant::now);
                if t.elapsed() > Duration::from_millis(1200) {
                    cx.emit(Ev::Progress(if locked { "Unlocked, carrying on" } else { "Prompt closed, carrying on" }.into()));
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn take_steering(cx: &Ctx, notes: &mut String) {
    let st: Vec<String> = std::mem::take(&mut *cx.sh.steering.lock().unwrap());
    if !st.is_empty() {
        notes.push_str(&format!(" The user added while you worked: \"{}\". Adjust the plan.", st.join(" ")));
        cx.emit(Ev::Step(format!("Noted: {}", plan::clip(&st.join(" "), 60))));
    }
}

enum Flow {
    Next,
    Replan(String),
}

fn set_cursor(cx: &Ctx, x: i32, y: i32) {
    cx.sh.overlay.lock().unwrap().cursor = Some((x, y, Instant::now()));
    crate::cursor::point(x, y);
    (cx.notify)();
}

fn glide_to(cx: &Ctx, x: i32, y: i32) {
    set_cursor(cx, x, y);
    if cx.s.real_mouse {
        return;
    }
    let (g, _, _) = cx.s.action_speed.timings();
    std::thread::sleep(Duration::from_millis((g as u64).clamp(60, 200)));
}

fn spoken(a: &Action, label: Option<&str>) -> Option<String> {
    let host = |u: &str| u.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.").split('/').next().unwrap_or("").to_string();
    match a.kind.as_str() {
        "open" => {
            if let Some(app) = &a.app {
                Some(format!("Opening {app}"))
            } else if let Some(u) = &a.url {
                Some(format!("Opening {}", host(u)))
            } else {
                a.path.as_ref().map(|p| format!("Opening {p}"))
            }
        }
        "click" => label.filter(|l| !l.trim().is_empty() && l.len() < 40).map(|l| format!("Clicking {l}")),
        "type" => {
            let t = a.text.as_deref().unwrap_or("");
            if t.len() <= 30 {
                Some(format!("Typing {t}"))
            } else {
                Some("Typing".into())
            }
        }
        "focus" => a.window.as_ref().map(|w| format!("Switching to {}", plan::clip(w, 30))),
        "shell" => Some("Running a command".into()),
        "read" => Some("Reading the screen".into()),
        _ => None,
    }
}

fn yield_to_user(cx: &Ctx) -> bool {
    if !cx.sh.paused.load(Ordering::Relaxed) {
        return false;
    }
    cx.emit(Ev::Status("Paused: you're using the computer".into()));
    loop {
        if cx.stopped() {
            return true;
        }
        let quiet = crate::input::now_ms().saturating_sub(cx.sh.last_user_input_ms.load(Ordering::Relaxed));
        if quiet > 800 {
            cx.sh.paused.store(false, Ordering::Relaxed);
            cx.emit(Ev::Status("Resuming".into()));
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn ask_ok(cx: &Ctx, what: &str) -> bool {
    earcon::play(Earcon::NeedOk, cx.s.earcons);
    *cx.sh.ok_answer.lock().unwrap() = None;
    *cx.sh.pending_ok.lock().unwrap() = Some(what.to_string());
    cx.emit(Ev::Ask(format!("Okay to {what}?")));
    let r = loop {
        if cx.stopped() {
            break false;
        }
        if let Some(a) = cx.sh.ok_answer.lock().unwrap().take() {
            break a;
        }
        std::thread::sleep(Duration::from_millis(60));
    };
    *cx.sh.pending_ok.lock().unwrap() = None;
    *cx.sh.ok_view.lock().unwrap() = None;
    (cx.notify)();
    r
}

fn target_crop(x: i32, y: i32) -> Option<(u32, u32, Vec<u8>, (u32, u32))> {
    let f = crate::screen::capture().ok()?;
    let (cw, ch) = (320u32.min(f.w), 120u32.min(f.h));
    let x0 = (x - cw as i32 / 2).clamp(0, (f.w - cw) as i32) as u32;
    let y0 = (y - ch as i32 / 2).clamp(0, (f.h - ch) as i32) as u32;
    let mut out = Vec::with_capacity((cw * ch * 4) as usize);
    for yy in y0..y0 + ch {
        let s = ((yy * f.w + x0) * 4) as usize;
        out.extend_from_slice(&f.rgba[s..s + (cw * 4) as usize]);
    }
    Some((cw, ch, out, ((x.max(0) as u32).saturating_sub(x0).min(cw - 1), (y.max(0) as u32).saturating_sub(y0).min(ch - 1))))
}

/// Role-aware local fuzzy matcher for an element label (0 ms, $0).
fn local_match_elem<'a>(elems: &'a [Elem], label: &str) -> Option<&'a Elem> {
    let l = label.to_lowercase();
    let want_role = if l.contains("button") {
        Some("button")
    } else if l.contains("search") || l.contains("field") || l.contains("input") || l.contains("box") {
        Some("input")
    } else if l.contains("tab") {
        Some("tab")
    } else if l.contains("link") {
        Some("link")
    } else if l.contains("menu") {
        Some("menuitem")
    } else {
        None
    };
    let core: String = l
        .split_whitespace()
        .filter(|w| !["button", "link", "the", "field", "box", "tab", "icon", "menu", "item", "input", "bar"].contains(w))
        .collect::<Vec<_>>()
        .join(" ");
    if core.is_empty() {
        return None;
    }
    let core_words: Vec<&str> = core.split_whitespace().collect();
    let mut scored: Vec<(f64, &Elem)> = vec![];
    for e in elems {
        let en = e.name.to_lowercase();
        let en_trim = en.trim();
        if en_trim.is_empty() {
            continue;
        }
        let mut sc = if en_trim == core {
            2.0
        } else if en_trim.contains(&core) {
            1.45 - (en_trim.len() as f64 / 300.0).min(0.3)
        } else {
            let hits = core_words.iter().filter(|&&w| en_trim.contains(w)).count();
            if hits == core_words.len() {
                1.25
            } else {
                strsim::jaro_winkler(&core, en_trim)
            }
        };
        if let Some(wr) = want_role {
            if e.role == wr || (wr == "button" && e.role == "toggle") || (wr == "input" && e.role == "combo") {
                sc += 0.22;
            }
        }
        if sc >= 0.90 {
            scored.push((sc, e));
        }
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let (top_sc, top_el) = scored.first().copied()?;
    // Confident if unique or clearly ahead of runner-up
    let second_sc = scored.get(1).map(|x| x.0).unwrap_or(0.0);
    if top_sc >= 1.4 || (top_sc - second_sc) >= 0.25 || scored.len() == 1 {
        Some(top_el)
    } else {
        None
    }
}

/// Batch-resolve multiple unresolved `target` labels in ONE single Decision API call
/// (1 HTTP round trip instead of N sequential calls).
fn batch_resolve_targets(cx: &Ctx, actions: &[Action], o: &Obs) -> std::collections::HashMap<String, u32> {
    let mut map = std::collections::HashMap::new();
    if !decision::enabled(&cx.s) || o.elems.is_empty() {
        return map;
    }
    let mut unresolved: Vec<String> = vec![];
    for a in actions {
        if a.kind == "open" || a.kind == "focus" {
            break; // later actions target a different window
        }
        if a.kind == "click" && a.id.is_none() && a.x.is_none() {
            if let Some(t) = &a.target {
                if local_match_elem(&o.elems, t).is_none() && !unresolved.contains(t) {
                    unresolved.push(t.clone());
                }
            }
        }
    }
    if unresolved.len() < 2 {
        return map;
    }
    let mut choices: Vec<(String, String)> = o.elems.iter().take(180).map(|e| (e.id.to_string(), format!("{} \"{}\"", e.role, plan::clip(&e.name, 50)))).collect();
    choices.push(("none".into(), "no listed element matches".into()));
    let qs: Vec<Q> = unresolved
        .iter()
        .enumerate()
        .map(|(i, label)| Q::pick(&format!("t{i}"), format!("Which element is \"{label}\"?"), choices.clone()))
        .collect();
    let ctx_text = format!("Window: {}\nElements:\n{}", o.win.as_ref().map(|w| w.title.as_str()).unwrap_or(""), a11y::render(&o.elems, 1.0));
    if let Ok(ans) = decision::decide(&cx.s, &ctx_text, None, &qs) {
        for (i, a) in ans.iter().enumerate() {
            if a.pick != "none" && a.confidence > 0.5 {
                if let (Some(label), Ok(id)) = (unresolved.get(i), a.pick.parse::<u32>()) {
                    map.insert(label.clone(), id);
                }
            }
        }
    }
    map
}

/// Find an element for a label: role-aware local match (with brief loading retry),
/// then Decision API over elements, then 2-round labeled 4x4 grid grounding.
fn resolve_target(cx: &Ctx, label: &str, o: &mut Obs) -> Option<(i32, i32, String)> {
    let t = Instant::now();
    let r = resolve_target_inner(cx, label, o);
    Stats::add(&cx.stats.ground_ms, t.elapsed().as_millis() as u64);
    Stats::add(&cx.stats.ground_calls, 1);
    if r.is_none() {
        crate::log::info(&format!("  not found: \"{}\" ({} ms)", plan::clip(label, 60), t.elapsed().as_millis()));
    }
    r
}

fn resolve_target_inner(cx: &Ctx, label: &str, o: &mut Obs) -> Option<(i32, i32, String)> {
    // A step planned ahead names something that may not be there yet (the page
    // is still loading): look again each time the screen changes, up to ~1.6 s,
    // and stop early once the screen is still and the element just isn't there.
    let t0 = Instant::now();
    loop {
        let fresh = observe_fast(cx);
        o.elems = fresh.elems;
        o.win = fresh.win;
        if let Some(e) = local_match_elem(&o.elems, label) {
            let (x, y) = e.center();
            return Some((x, y, e.name.clone()));
        }
        // an app that lists no elements (canvas / web app like Photopea) won't
        // grow one by waiting: go straight to looking at the pixels
        let named = o.elems.iter().filter(|e| !e.name.trim().is_empty()).count();
        if cx.stopped() || t0.elapsed() > Duration::from_millis(1600) || named < 3 {
            break;
        }
        let stop = || cx.stopped();
        let (_, changed) = screen::settle(120, 450, &stop);
        if !changed && o.elems.len() >= 6 {
            break;
        }
        a11y::invalidate();
    }
    if !decision::enabled(&cx.s) {
        return None;
    }
    if !o.elems.is_empty() {
        let mut choices: Vec<(String, String)> = o.elems.iter().take(200).map(|e| (e.id.to_string(), format!("{} \"{}\"", e.role, plan::clip(&e.name, 50)))).collect();
        choices.push(("none".into(), "no listed element matches".into()));
        let ctx_text = format!("Window: {}\nElements:\n{}", o.win.as_ref().map(|w| w.title.as_str()).unwrap_or(""), a11y::render(&o.elems, 1.0));
        if let Ok(a) = decision::decide(&cx.s, &ctx_text, None, &[Q::pick("el", format!("Which element is \"{label}\"?"), choices)]) {
            if a[0].pick != "none" && a[0].confidence > 0.5 {
                if let Some(e) = o.elems.iter().find(|e| e.id.to_string() == a[0].pick) {
                    let (x, y) = e.center();
                    return Some((x, y, e.name.clone()));
                }
            }
        }
    }
    // one look at the screen with every element numbered on it
    if decision::sees_images(&cx.s) && !o.elems.is_empty() {
        if let Some(p) = som_ground(cx, label, o) {
            return Some(p);
        }
    }
    if cx.s.decision_grounding && decision::sees_images(&cx.s) {
        return grid_ground(cx, label).map(|(x, y)| (x, y, label.to_string()));
    }
    None
}

/// Find `label` on a native-resolution screenshot of the active window with
/// each accessible element drawn as a numbered box: one cheap decision call.
fn som_ground(cx: &Ctx, label: &str, o: &Obs) -> Option<(i32, i32, String)> {
    let (img, shown, _) = window_som(o)?;
    let mut choices: Vec<(String, String)> = shown.iter().map(|e| (e.id.to_string(), format!("box {} ({})", e.id, plan::clip(&e.name, 30)))).collect();
    choices.push(("none".into(), "not in any numbered box".into()));
    let a = decision::decide(&cx.s, &format!("Find on screen: {label}"), Some(&img), &[Q::pick("box", format!("Which numbered box is \"{label}\"?"), choices)]).ok()?;
    if a[0].pick == "none" || a[0].confidence < 0.5 {
        return None;
    }
    let e = o.elems.iter().find(|e| e.id.to_string() == a[0].pick)?;
    let (x, y) = e.center();
    Some((x, y, e.name.clone()))
}

/// The active window (or whole screen) at native resolution with numbered
/// element boxes, plus the elements that are inside it.
fn window_som(o: &Obs) -> Option<(ImageData, Vec<Elem>, (u32, u32, f64))> {
    let f = screen::capture().ok()?;
    let (wx, wy, ww, wh) = match o.win.as_ref().map(|w| w.rect) {
        Some((x, y, w, h)) if w > 80 && h > 80 => (x.max(0) as u32, y.max(0) as u32, w as u32, h as u32),
        _ => (0, 0, f.w, f.h),
    };
    let ww = ww.min(f.w.saturating_sub(wx)).max(1);
    let wh = wh.min(f.h.saturating_sub(wy)).max(1);
    let mut rgba = Vec::with_capacity((ww * wh * 4) as usize);
    for row in wy..wy + wh {
        let st = ((row * f.w + wx) * 4) as usize;
        rgba.extend_from_slice(&f.rgba[st..st + (ww * 4) as usize]);
    }
    let crop = screen::Frame { w: ww, h: wh, rgba };
    let shown: Vec<Elem> = o
        .elems
        .iter()
        .filter(|e| e.x >= wx as i32 && e.y >= wy as i32 && e.x < (wx + ww) as i32 && e.y < (wy + wh) as i32)
        .map(|e| {
            let mut e = e.clone();
            e.x -= wx as i32;
            e.y -= wy as i32;
            e
        })
        .collect();
    let (img, scale) = screen::encode_som(&crop, &shown, 1600, 72).ok()?;
    Some((img, shown, (wx, wy, scale)))
}

/// Narrow down a point with two labeled 4x4 grid questions (A1..D4) — 33% fewer
/// calls and 4x higher spatial precision than an unlabeled 3x3 grid.
fn grid_ground(cx: &Ctx, label: &str) -> Option<(i32, i32)> {
    let f = screen::capture().ok()?;
    let (mut rx, mut ry, mut rw, mut rh) = (0u32, 0u32, f.w, f.h);
    let cells = [
        "A1", "A2", "A3", "A4", "B1", "B2", "B3", "B4", "C1", "C2", "C3", "C4", "D1", "D2", "D3", "D4",
    ];
    for _round in 0..2 {
        let (img, _) = screen::encode_region_grid(&f, rx, ry, rw, rh, 768, 70).ok()?;
        let mut choices: Vec<(String, String)> = cells.iter().map(|c| (c.to_string(), format!("grid cell {c}"))).collect();
        choices.push(("none".into(), "not visible in this image".into()));
        let a = decision::decide(&cx.s, &format!("Find: {label}"), Some(&img), &[Q::pick("cell", format!("Which labeled grid cell (A1..D4) contains the center of \"{label}\"?"), choices)]).ok()?;
        let pick = a[0].pick.as_str();
        if pick == "none" || a[0].confidence < 0.45 {
            return None;
        }
        let idx = cells.iter().position(|c| *c == pick)? as u32;
        let col = idx % 4;
        let row = idx / 4;
        let (cw, ch) = (rw / 4, rh / 4);
        let mx = cw / 5;
        let my = ch / 5;
        let nx = (rx + col * cw).saturating_sub(mx);
        let ny = (ry + row * ch).saturating_sub(my);
        rw = (cw + 2 * mx).min(f.w - nx);
        rh = (ch + 2 * my).min(f.h - ny);
        rx = nx;
        ry = ny;
    }
    Some(((rx + rw / 2) as i32, (ry + rh / 2) as i32))
}

/// Zero-cost local verification of an action's `expect` clause before paying for Decision API.
fn local_expect_met(expect: &str, ob: &Obs, prev_win: Option<u64>) -> bool {
    let exp = expect.to_lowercase();
    let stop: &[&str] = &["the", "is", "are", "was", "now", "on", "in", "of", "to", "a", "an", "open", "opened", "visible", "shown", "appears", "window", "page", "screen", "loaded", "focused"];
    let keywords: Vec<&str> = exp
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3 && !stop.contains(w))
        .collect();
    if keywords.is_empty() {
        return ob.win.as_ref().map(|w| w.id) != prev_win;
    }
    let mut hay = String::new();
    if let Some(w) = &ob.win {
        hay.push_str(&w.title.to_lowercase());
        hay.push(' ');
        hay.push_str(&w.app.to_lowercase());
        hay.push(' ');
    }
    for e in &ob.elems {
        hay.push_str(&e.name.to_lowercase());
        hay.push(' ');
        if !e.value.is_empty() {
            hay.push_str(&e.value.to_lowercase());
            hay.push(' ');
        }
    }
    let hits = keywords.iter().filter(|&&k| hay.contains(k)).count();
    hits == keywords.len() || (keywords.len() >= 3 && hits * 4 >= keywords.len() * 3)
}

fn exec_timed(cx: &mut Ctx, a: &Action, o: &mut Obs, stale: &mut bool, typed_before: &mut bool, goal: &str, log: &mut Vec<String>) -> Result<Flow> {
    let t = Instant::now();
    // models say "double_click" / "right_click"; Glide says click with n / button
    let mut a2;
    let a = match a.kind.as_str() {
        "double_click" | "doubleclick" | "dblclick" | "right_click" | "rightclick" | "triple_click" => {
            a2 = a.clone();
            match a.kind.as_str() {
                "right_click" | "rightclick" => a2.button = Some("right".into()),
                "triple_click" => a2.n = Some(3),
                _ => a2.n = Some(2),
            }
            a2.kind = "click".into();
            &a2
        }
        _ => a,
    };
    let r = exec(cx, a, o, stale, typed_before, goal, log);
    Stats::add(&cx.stats.act_ms, t.elapsed().as_millis() as u64);
    Stats::add(&cx.stats.steps, 1);
    r
}

#[allow(clippy::too_many_arguments)]
fn exec(cx: &mut Ctx, a: &Action, o: &mut Obs, stale: &mut bool, typed_before: &mut bool, goal: &str, log: &mut Vec<String>) -> Result<Flow> {
    if yield_to_user(cx) {
        *stale = true;
    }
    if !cx.sh.steering.lock().unwrap().is_empty() {
        return Ok(Flow::Replan("The user just added an instruction.".into()));
    }
    if crate::lock::check().is_some() {
        return Ok(Flow::Replan("The screen got locked; wait for the user.".into()));
    }
    let desc = a.describe();
    crate::log::info(&format!("  step: {}", plan::clip(&desc, 140)));
    cx.emit(Ev::Step(plan::clip(&desc, 80)));
    let (_, _, settle) = cx.s.action_speed.timings();
    let prev_win = o.win.as_ref().map(|w| w.id);
    let window_title = o.win.as_ref().map(|w| w.title.clone()).unwrap_or_default();

    // resolve where a click lands
    let mut point: Option<(i32, i32)> = None;
    let mut label: Option<String> = None;
    if let Some(id) = a.id {
        if *stale {
            if let Some(name) = o.elems.iter().find(|e| e.id == id).map(|e| e.name.clone()) {
                if let Some((x, y, n)) = resolve_target(cx, &name, o) {
                    point = Some((x, y));
                    label = Some(n);
                }
            }
        }
        if point.is_none() {
            if let Some(e) = o.elems.iter().find(|e| e.id == id) {
                point = Some(e.center());
                label = Some(e.name.clone());
            }
        }
    }
    if point.is_none() {
        if let (Some(x), Some(y)) = (a.x, a.y) {
            point = Some(to_screen(o, x, y));
        }
    }
    if point.is_none() && matches!(a.kind.as_str(), "click" | "move" | "note" | "point" | "circle") {
        if let Some(t) = a.target.as_ref().or(if a.kind == "click" { a.text.as_ref() } else { None }) {
            match resolve_target(cx, t, o) {
                Some((x, y, n)) => {
                    point = Some((x, y));
                    label = Some(n);
                }
                None if matches!(a.kind.as_str(), "click" | "move") => {
                    return Ok(Flow::Replan(format!("Couldn't find \"{t}\" on screen.")));
                }
                None => {}
            }
        }
    }

    // Fast 0 ms local safety check ONLY for genuinely risky actions (delete, money, send/post, dangerous shell).
    // Everything else auto-approves immediately with ZERO Decision API overhead!
    if cx.s.confirm_risky {
        if let Some(why) = crate::safety::needs_ok(a, label.as_deref(), &window_title, *typed_before, &cx.s) {
            if let Some((x, y)) = point {
                set_cursor(cx, x, y);
            }
            let app = o.win.as_ref().map(|w| w.app.clone()).unwrap_or_default();
            *cx.sh.ok_view.lock().unwrap() = Some(OkView { window: window_title.clone(), app, shot: point.and_then(|(x, y)| target_crop(x, y)) });
            if !ask_ok(cx, &why) {
                log.push(format!("{}. {desc} → the user said no", log.len() + 1));
                return Ok(Flow::Replan(format!("The user declined: {why}. Don't do it; continue only if the task makes sense without it, otherwise stop and set done.")));
            }
        }
    }

    let elem: Option<Elem> = point.and_then(|p| o.elems.iter().find(|e| e.center() == p).cloned());
    if a.kind == "type" && elem.as_ref().map(|e| e.role.contains("password")).unwrap_or(false) {
        return Ok(Flow::Replan("STOP:That's a password field, so that part is yours. Tell me when it's done.".into()));
    }
    if let Some(ph) = spoken(a, label.as_deref()) {
        cx.emit(Ev::Progress(ph));
    }
    let mut result = "ok".to_string();
    let mut needs_settle = true;
    match a.kind.as_str() {
        "click" | "move" => {
            let (x, y) = point.ok_or_else(|| anyhow!("no element or point given"))?;
            glide_to(cx, x, y);
            if a.kind == "move" {
                cx.input.move_to(x, y)?;
            } else {
                let reps = a.repeat.unwrap_or(1).clamp(1, 60);
                let gap = a.interval_ms.unwrap_or(if cx.s.action_speed == crate::config::ActionSpeed::Fastest { 25 } else { 55 }).min(2000);
                let plain = a.n.unwrap_or(1) == 1 && a.button.as_deref().unwrap_or("left") == "left" && reps == 1;
                let done = !cx.s.real_mouse && plain && elem.as_ref().map(|e| a11y::activate(e)).unwrap_or(false);
                if !done {
                    for i in 0..reps {
                        if cx.stopped() {
                            break;
                        }
                        if i > 0 && gap > 0 {
                            std::thread::sleep(Duration::from_millis(gap));
                        }
                        cx.input.click(x, y, a.button.as_deref().unwrap_or("left"), a.n.unwrap_or(1))?;
                    }
                }
            }
            *stale = true;
            a11y::invalidate();
            if let Some(l) = &label {
                result = format!("ok ({})", plan::clip(l, 40));
            }
        }
        "type" => {
            if let Some((x, y)) = point {
                glide_to(cx, x, y);
                let focused = !cx.s.real_mouse && elem.as_ref().map(|e| a11y::focus(e)).unwrap_or(false);
                if !focused {
                    cx.input.click(x, y, "left", 1)?;
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            let is_term = is_terminal_window(o.win.as_ref());
            cx.input.type_text_in(a.text.as_deref().unwrap_or(""), is_term)?;
            if a.enter == Some(true) {
                cx.input.keys("enter")?;
                *stale = true;
            }
            *typed_before = true;
            a11y::invalidate();
        }
        "key" => {
            let reps = a.repeat.unwrap_or(1).clamp(1, 60);
            let gap = a.interval_ms.unwrap_or(if cx.s.action_speed == crate::config::ActionSpeed::Fastest { 20 } else { 45 }).min(2000);
            let combo = a.keys.as_deref().unwrap_or("");
            for i in 0..reps {
                if cx.stopped() {
                    break;
                }
                if i > 0 && gap > 0 {
                    std::thread::sleep(Duration::from_millis(gap));
                }
                cx.input.keys(combo)?;
            }
            *stale = true;
            a11y::invalidate();
        }
        "scroll" => {
            if let Some((x, y)) = point {
                cx.input.move_to(x, y)?;
            }
            let reps = a.repeat.unwrap_or(1).clamp(1, 40);
            let gap = a.interval_ms.unwrap_or(30).min(1000);
            for i in 0..reps {
                if cx.stopped() {
                    break;
                }
                if i > 0 && gap > 0 {
                    std::thread::sleep(Duration::from_millis(gap));
                }
                cx.input.scroll(a.dy.unwrap_or(3), a.dx.unwrap_or(0))?;
            }
            *stale = true;
            a11y::invalidate();
        }
        "drag" => {
            let (x, y) = point.ok_or_else(|| anyhow!("drag needs x,y"))?;
            let (x, y) = inside_window(o, (x, y));
            let (x2, y2) = inside_window(o, to_screen(o, a.x2.unwrap_or(0.0), a.y2.unwrap_or(0.0)));
            cx.input.drag(x, y, x2, y2)?;
            *stale = true;
            a11y::invalidate();
        }
        "stroke" => {
            let raw = a.points.as_ref().ok_or_else(|| anyhow!("stroke needs points [[x,y],...]"))?;
            let pts: Vec<(i32, i32)> = raw.iter().filter(|p| p.len() >= 2).map(|p| inside_window(o, to_screen(o, p[0], p[1]))).collect();
            if let Some(&(x0, y0)) = pts.first() {
                set_cursor(cx, x0, y0);
            }
            cx.input.stroke(&pts)?;
            if let Some(&(xn, yn)) = pts.last() {
                set_cursor(cx, xn, yn);
            }
            needs_settle = false;
        }
        "open" => {
            let before = wm::active().map(|w| w.id);
            result = if let Some(u) = &a.url {
                open_url_reuse(cx, u, a.browser.as_deref())?
            } else if let Some(p) = &a.path {
                crate::apps::open_path(p)?
            } else if let Some(app) = &a.app {
                open_app_reuse(cx, app)?
            } else {
                return Err(anyhow!("open needs app, url or path"));
            };
            wait_new_window(cx, before);
            *stale = true;
            a11y::invalidate();
            needs_settle = false;
        }
        "focus" => {
            let q = a.window.as_deref().or(a.target.as_deref()).unwrap_or("");
            let w = wm::find(q).ok_or_else(|| anyhow!("no window like '{q}'"))?;
            wm::focus(w.id);
            std::thread::sleep(Duration::from_millis(140));
            *stale = true;
            a11y::invalidate();
            needs_settle = false;
        }
        "window" => {
            let op = a.op.as_deref().unwrap_or("").to_lowercase();
            let w = match a.window.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(q) => wm::find(q).ok_or_else(|| anyhow!("no window like '{q}'"))?,
                None => wm::active().filter(|w| w.pid != wm::own_pid()).ok_or_else(|| anyhow!("no active window"))?,
            };
            let ok = match op.as_str() {
                "minimize" => wm::minimize(w.id),
                "maximize" => wm::maximize(w.id),
                "snap_left" | "left" => wm::snap(w.id, true),
                "snap_right" | "right" => wm::snap(w.id, false),
                "close" => wm::close(w.id),
                other => return Err(anyhow!("unknown window op '{other}'")),
            };
            if !ok {
                return Err(anyhow!("window {op} failed"));
            }
            *stale = true;
            a11y::invalidate();
            needs_settle = false;
        }
        "read" => {
            let txt = match wm::active().filter(|w| w.pid != wm::own_pid()) {
                Some(w) => a11y::read_visible_text(w.pid, &w.title, 3000),
                None => String::new(),
            };
            let body = if txt.trim().is_empty() {
                "(no readable accessibility text in this window; use {\"do\":\"look\"} for a screenshot)".to_string()
            } else {
                txt
            };
            log.push(format!("{}. read → {}", log.len() + 1, plan::clip(&body, 1800)));
            return Ok(Flow::Replan(format!("Read active window text:\n{body}")));
        }
        "clipboard" => {
            let op = a.op.as_deref().unwrap_or("read").to_lowercase();
            if op == "write" || op == "set" {
                let txt = a.text.as_deref().unwrap_or("");
                let mut cb = arboard::Clipboard::new().map_err(|e| anyhow!("clipboard: {e}"))?;
                cb.set_text(txt.to_string()).map_err(|e| anyhow!("clipboard: {e}"))?;
                result = format!("copied {} chars", txt.len());
            } else {
                let txt = crate::ui::clipboard_text().unwrap_or_default();
                let preview = plan::clip(txt.trim(), 1500);
                log.push(format!("{}. clipboard read → {}", log.len() + 1, preview));
                return Ok(Flow::Replan(format!("Read active window clipboard:\n{preview}")));
            }
            needs_settle = false;
        }
        "remember" => {
            let f = a.fact.as_deref().or(a.text.as_deref()).unwrap_or("");
            let saved = crate::memory::remember(f);
            result = format!("saved: {saved}");
            needs_settle = false;
        }
        "forget" => {
            let q = a.fact.as_deref().or(a.text.as_deref()).unwrap_or("");
            let n = crate::memory::forget(q);
            result = format!("removed {n}");
            needs_settle = false;
        }
        "remind" | "timer" => {
            let secs = a.in_secs.unwrap_or(60);
            let txt = a.text.clone().unwrap_or_else(|| "Timer".into());
            crate::proactive::add_reminder(secs, txt.clone());
            result = format!("set for {}s ({txt})", secs);
            needs_settle = false;
        }
        "watch" => {
            let win = a.window.clone().unwrap_or_default();
            let exp = a.expect.clone().unwrap_or_default();
            let say = a.say.clone().or(a.text.clone()).unwrap_or_else(|| "Your watched task finished.".into());
            crate::proactive::add_watcher(win, exp, say);
            result = "watcher started".into();
            needs_settle = false;
        }
        "wait_visual" => {
            let expect = a.expect.as_deref().or(a.text.as_deref()).unwrap_or("visual change");
            let timeout = Duration::from_millis(a.ms.unwrap_or(12_000).clamp(1000, 30_000));
            let poll = Duration::from_millis(a.interval_ms.unwrap_or(400).clamp(200, 2000));
            let t0 = Instant::now();
            let mut prev_tiles: Option<Tiles> = None;
            let mut matched = false;
            while t0.elapsed() < timeout && !cx.stopped() {
                if let Ok(f) = screen::capture() {
                    let cur_tiles = screen::tiles(&f);
                    let changed = prev_tiles.as_ref().map(|p| screen::diff(p, &cur_tiles).is_some()).unwrap_or(true);
                    prev_tiles = Some(cur_tiles);
                    if changed && decision::enabled(&cx.s) && decision::sees_images(&cx.s) {
                        if let Ok((img, _)) = screen::encode(&f, 768, 55) {
                            let q = Q::yes("seen", format!("The screen right now clearly shows: {expect}"));
                            if let Ok(ans) = decision::decide(&cx.s, &format!("Watching screen for: {expect}"), Some(&img), &[q]) {
                                if ans[0].yes >= 0.68 {
                                    matched = true;
                                    if let Some(k) = a.then_key.as_deref().filter(|s| !s.trim().is_empty()) {
                                        let _ = cx.input.keys(k);
                                    }
                                    break;
                                }
                            }
                        }
                    } else if changed && !decision::enabled(&cx.s) && t0.elapsed() > poll {
                        matched = true;
                        if let Some(k) = a.then_key.as_deref().filter(|s| !s.trim().is_empty()) {
                            let _ = cx.input.keys(k);
                        }
                        break;
                    }
                }
                std::thread::sleep(poll);
            }
            result = if matched {
                format!("detected \"{}\" in {:.1}s", plan::clip(expect, 40), t0.elapsed().as_secs_f32())
            } else {
                format!("timed out waiting for \"{}\"", plan::clip(expect, 40))
            };
            *stale = true;
            needs_settle = false;
        }
        "output" => {
            let op = a.op.as_deref().unwrap_or("show").to_lowercase();
            let mut rep = cx.sh.reply.lock().unwrap();
            match op.as_str() {
                "hide" | "close" | "clear" => {
                    rep.visible = false;
                    rep.pinned = false;
                    if op == "clear" {
                        rep.text.clear();
                    }
                }
                "reset" => {
                    rep.font_size = 15.0;
                    rep.color = None;
                    rep.bg = None;
                    rep.bold = false;
                    rep.italic = false;
                    rep.underline = false;
                    rep.mono = false;
                }
                "bigger" => rep.font_size = (rep.font_size + 4.0).clamp(11.0, 42.0),
                "smaller" => rep.font_size = (rep.font_size - 3.0).clamp(11.0, 42.0),
                "append" => {
                    if let Some(t) = &a.text {
                        if !rep.text.is_empty() {
                            rep.text.push('\n');
                        }
                        rep.text.push_str(t);
                    }
                    rep.visible = true;
                }
                _ => {
                    if let Some(t) = &a.text {
                        rep.text = t.clone();
                    }
                    rep.visible = true;
                }
            }
            if let Some(title) = &a.title {
                rep.title = title.clone();
            }
            if let Some(sz) = a.size {
                rep.font_size = sz.clamp(11.0, 42.0);
            }
            if let Some(c) = a.color.as_deref().and_then(local::parse_color) {
                rep.color = Some(c);
            }
            if let Some(b) = a.bg.as_deref().and_then(local::parse_color) {
                rep.bg = Some(b);
            }
            if let Some(b) = a.bold {
                rep.bold = b;
            }
            if let Some(it) = a.italic {
                rep.italic = it;
            }
            if let Some(u) = a.underline {
                rep.underline = u;
            }
            if let Some(m) = a.mono {
                rep.mono = m;
            }
            if let Some(pin) = a.pin {
                rep.pinned = pin;
            }
            rep.rev += 1;
            drop(rep);
            (cx.notify)();
            result = "updated output card".into();
            needs_settle = false;
        }
        "wait" => {
            std::thread::sleep(Duration::from_millis(a.ms.unwrap_or(600).min(10_000)));
            needs_settle = false;
        }
        "look" => {
            log.push(format!("{}. look", log.len() + 1));
            return Ok(Flow::Replan("You asked for a fresh look.".into()));
        }
        "note" | "say" | "point" | "circle" => {
            let (x, y) = point.unwrap_or((-1, -1));
            let r = a.r.map(|r| (r / o.scale) as i32).unwrap_or(if a.kind == "circle" { 34 } else { 26 });
            let txt = a.text.clone().unwrap_or_default();
            cx.sh.overlay.lock().unwrap().notes.push(crate::agent::Note {
                text: txt.clone(),
                x,
                y,
                r,
                until: Some(Instant::now() + Duration::from_secs(12)),
            });
            if x >= 0 && y >= 0 {
                crate::guide::show(&txt, x, y, r, 10);
                set_cursor(cx, x, y);
            }
            (cx.notify)();
            needs_settle = false;
        }
        "shell" => {
            if !cx.s.allow_shell {
                return Err(anyhow!("shell commands are turned off in Settings"));
            }
            let out = run_shell(a.cmd.as_deref().unwrap_or(""))?;
            result = format!("output: {}", plan::clip(out.trim(), 1500));
            needs_settle = false;
        }
        other => return Err(anyhow!("unknown action '{other}'")),
    }
    log.push(format!("{}. {desc} → {result}", log.len() + 1));
    if needs_settle && settle > 0 {
        // wait for the screen to stop changing rather than a fixed time:
        // a click that changes nothing costs ~60 ms, a page load waits for the page
        if matches!(a.kind.as_str(), "click" | "type" | "scroll") {
            let stop = || cx.stopped();
            let _ = screen::settle(settle.min(60), 900, &stop);
        } else {
            std::thread::sleep(Duration::from_millis(settle));
        }
    }

    // Fast local-only checkpoint refresh (~2 ms, zero 1–2.5 s remote HTTP stalls between steps!)
    if matches!(a.kind.as_str(), "open" | "focus") && a.expect.as_ref().map(|e| !e.trim().is_empty()).unwrap_or(false) {
        let ob = observe_fast(cx);
        *o = ob;
        *stale = false;
    }
    let _ = prev_win;
    Ok(Flow::Next)
}

fn run_shell(cmd: &str) -> Result<String> {
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").raw_arg(cmd);
        c.creation_flags(0x08000000);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    };
    c.stdin(std::process::Stdio::null());
    let child = c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn()?;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(o)) => Ok(format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(anyhow!("command still running after 30 s; left it running")),
    }
}

/// Fast screen + active window + top accessibility summary for Gemini Live tool calls.
/// What Live gets from `see_screen`: the windows and the active window's
/// elements, each with an id and its centre on Gemini's 0-1000 grid. Also
/// returns (id, grid x, grid y) so a later click by id lands exactly.
pub fn live_view(s: &Settings) -> (String, Vec<(u32, f64, f64)>) {
    let ob = observe_fast_settings(s);
    let (sw, shh) = (ob.screen.0.max(1) as f64, ob.screen.1.max(1) as f64);
    let title = ob.win.as_ref().map(|w| w.title.clone()).unwrap_or_else(|| "(desktop)".into());
    let others: Vec<String> = wm::others().iter().filter(|w| w.title != title).take(12).map(|w| plan::clip(&w.title, 50)).collect();
    let mut out = format!("Active window: {}\nOther windows: {}\n", plan::clip(&title, 90), if others.is_empty() { "none".into() } else { others.join(" | ") });
    let mut ids = vec![];
    let mut lines = vec![];
    for e in ob.elems.iter().filter(|e| !e.name.trim().is_empty() || !e.value.trim().is_empty()).take(90) {
        let (cx, cy) = e.center();
        let (gx, gy) = ((cx as f64 * 1000.0 / sw).round(), (cy as f64 * 1000.0 / shh).round());
        ids.push((e.id, gx, gy));
        let val = if e.value.trim().is_empty() { String::new() } else { format!(" = \"{}\"", plan::clip(e.value.trim(), 60)) };
        lines.push(format!("#{} {} \"{}\"{}{} @{},{}", e.id, e.role, plan::clip(e.name.trim(), 60), val, if e.focused { " (focused)" } else { "" }, gx, gy));
    }
    if lines.is_empty() {
        out.push_str("This window lists no elements (canvas or web app): use the video and click by label or x/y on the 0-1000 grid.");
    } else {
        out.push_str("Elements (click by id):\n");
        out.push_str(&lines.join("\n"));
    }
    (out, ids)
}

pub fn screen_summary_for_live(s: &Settings) -> String {
    let ob = observe_fast_settings(s);
    obs_text(&ob)
}

/// Execute a burst of 1..25 actions directly from a Gemini Live tool call (`act_burst`),
/// reusing Glide's Input, Overlay, and Two-Stage Safety stack at full speed.
/// Map an action's 0-1000 grid coordinates to screen pixels.
fn from_grid(a: &Action, w: f64, h: f64) -> Action {
    let mut a = a.clone();
    let gx = |v: f64| (v.clamp(0.0, 1000.0) * w / 1000.0).round();
    let gy = |v: f64| (v.clamp(0.0, 1000.0) * h / 1000.0).round();
    a.x = a.x.map(gx);
    a.y = a.y.map(gy);
    a.x2 = a.x2.map(gx);
    a.y2 = a.y2.map(gy);
    if let Some(pts) = a.points.as_mut() {
        for p in pts.iter_mut() {
            *p = [gx(p[0]), gy(p[1])];
        }
    }
    a
}

#[cfg(test)]
mod grid_tests {
    use super::*;
    #[test]
    fn grid_maps_to_pixels() {
        let a: Action = serde_json::from_str(r#"{"do":"click","x":500,"y":1000}"#).unwrap();
        let b = from_grid(&a, 1440.0, 810.0);
        assert_eq!((b.x, b.y), (Some(720.0), Some(810.0)));
    }
}

pub fn run_burst_actions(
    s: &Settings,
    sh: &Arc<Shared>,
    tx: &Sender<Ev>,
    notify: &Notify,
    actions: &[Action],
) -> Result<String> {
    let input = Input::new(s.action_speed)?;
    let mut cx = Ctx {
        s: s.clone(),
        sh: sh.clone(),
        tx: tx.clone(),
        notify: notify.clone(),
        input,
        last_said: Mutex::new(String::new()),
        web_win: None,
        stats: Stats::default(),
    };
    let t_obs = Instant::now();
    let mut obs = observe_fast(&cx);
    let obs_ms = t_obs.elapsed().as_millis();
    if obs_ms > 400 {
        crate::log::info(&format!("  live: looking at the window took {obs_ms} ms"));
    }
    // Live points in Gemini's own 0-1000 grid over the whole screen: turn it
    // into real pixels here, so a click never lands off screen or on the panel
    obs.scale = 1.0;
    obs.crop = None;
    let (sw, shh) = obs.screen;
    let actions: Vec<Action> = actions.iter().map(|a| from_grid(a, sw as f64, shh as f64)).collect();
    let mut stale = false;
    let mut typed_before = false;
    let mut log = vec![];
    for a in actions.iter().take(25) {
        if cx.stopped() {
            log.push("stopped by user".into());
            break;
        }
        match exec_timed(&mut cx, a, &mut obs, &mut stale, &mut typed_before, "live burst", &mut log)? {
            Flow::Next => {}
            Flow::Replan(why) => {
                log.push(why);
                break;
            }
        }
    }
    let win = wm::active().filter(|w| w.pid != wm::own_pid()).map(|w| w.title).unwrap_or_default();
    Ok(format!("{} | active window now: {}", if log.is_empty() { "done".to_string() } else { log.join("; ") }, plan::clip(&win, 80)))
}
