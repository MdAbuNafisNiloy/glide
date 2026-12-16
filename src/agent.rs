//! The agent loop.
//!
//! How it keeps calls few and cheap:
//! 1. Local commands (open apps/sites, shortcuts, typing) run with no model.
//! 2. The decision model routes plain questions away from the screen loop.
//! 3. The main model plans many steps per call, streamed: the first step runs
//!    while the rest is still arriving.
//! 4. The screen is described as a short list of accessibility elements; a
//!    small JPEG is sent only when that list is thin or something went wrong,
//!    and never twice when nothing changed.
//! 5. After each step with an expected result, the decision model checks it
//!    (fractions of a cent, ~100–300 ms). The main model is only called again
//!    to plan or re-plan.

use crate::a11y::{self, Elem};
use crate::config::Settings;
use crate::decision::{self, Q};
use crate::input::Input;
use crate::local::{self, Local};
use crate::plan::{self, Action, Event, StreamParser};
use crate::providers::{self, ImageData, Msg};
use crate::screen::{self, Frame, Tiles};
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
    pub recent: Mutex<Vec<(Instant, String, String)>>,
    pub target_window: Mutex<Option<Win>>,
    /// the task came from the microphone (it may be speech that wasn't meant for Glide)
    pub from_voice: AtomicBool,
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
}

impl Ctx {
    fn emit(&self, e: Ev) {
        // never show or speak raw tool-call markup, JSON or shell code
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
}

const SYSTEM: &str = r#"You are Glide, a fast computer-use agent on {OS}. Reply with ONE JSON object only, no markdown or tool calls:
{"say":"<under 12 words, or null>","plan":[<actions>],"done":<true if finished after these actions>,"ask":"<only if you must ask the user>"}
Actions (coordinates use the element/image space):
{"do":"click","id":12}  {"do":"click","target":"Compose button"}  {"do":"click","x":300,"y":200}  (+"n":2 double, "button":"right")
{"do":"type","text":"hi","enter":true}  {"do":"key","keys":"ctrl+l"}  {"do":"scroll","dy":5}  {"do":"drag","x":1,"y":2,"x2":3,"y2":4}
{"do":"open","app":"firefox"}  {"do":"open","url":"https://..."}  {"do":"open","path":"~/Downloads"}  {"do":"focus","window":"title words"}
{"do":"wait","ms":500}  {"do":"look"}  {"do":"shell","cmd":"..."}  {"do":"note","text":"...","x":1,"y":2}
Add "expect":"<what should be visible>" to the key steps; a fast checker verifies them so you aren't called again.
Add "risky":"<why>" only for paying, buying, deleting or sending a message.
Rules: plan the WHOLE task in one reply when you can (up to 12 steps), using "target" for things that appear after earlier steps. Prefer open/URLs/keyboard shortcuts over menus. Use ids for listed elements. Never type passwords or touch lock screens. For questions, answer in "say" with an empty plan and done true."#;

pub fn system_prompt(s: &Settings) -> String {
    let os = if cfg!(windows) { "Windows" } else { "Linux" };
    let mut p = SYSTEM.replace("{OS}", os);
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
    std::thread::spawn(move || {
        let speed = s.action_speed;
        let result = match Input::new(speed) {
            Ok(input) => {
                let mut cx = Ctx { s, sh: sh.clone(), tx: tx.clone(), notify: notify.clone(), input, last_said: Default::default() };
                run(&mut cx, &goal)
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
                (m.clone(), Ev::Done(m))
            }
            Err(e) => {
                let m = crate::keys::redact(&e.to_string());
                crate::log::error(&m);
                (m.clone(), Ev::Error(m))
            }
        };
        {
            let mut r = sh.recent.lock().unwrap();
            r.push((Instant::now(), goal.clone(), outcome));
            if r.len() > 4 {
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
            std::thread::sleep(Duration::from_millis(120));
        }
    }

    // 0) small talk gets an instant answer
    if let Some(r) = local::small_talk(goal) {
        cx.emit(Ev::Say(r.clone()));
        return Ok(r);
    }

    // 1) local fast path, including the first clause of "X and then Y"
    let (first, rest) = local::split_first(goal);
    let mut already = String::new();
    if let Some(l) = local::parse(&first) {
        if l == Local::Stop {
            return Ok("Stopped".into());
        }
        cx.emit(Ev::Progress(l.describe()));
        do_local(cx, &l)?;
        match rest {
            None => {
                return Ok(l.describe());
            }
            Some(r) => {
                if let Some(l2) = local::parse(&r) {
                    cx.emit(Ev::Progress(l2.describe()));
                    do_local(cx, &l2)?;
                    return Ok(format!("{}, then {}", l.describe(), l2.describe().to_lowercase()));
                }
                already = format!("Already done for the user: {}. ", l.describe());
                return agent_loop(cx, goal, &already);
            }
        }
    } else if let (Some(l), true) = (local::parse(goal), true) {
        cx.emit(Ev::Progress(l.describe()));
        do_local(cx, &l)?;
        return Ok(l.describe());
    }

    // 2) route: plain question, or work on the computer?
    let voice = cx.sh.from_voice.load(Ordering::SeqCst);
    if decision::enabled(&cx.s) && cx.s.use_router && (voice || looks_like_question(goal)) {
        let mut choices = vec![
            ("computer".into(), "needs clicking, typing, opening apps/sites, or seeing what is on the screen".into()),
            ("knowledge".into(), "small talk, or a general question (facts, how-to, math, writing) with no need to see or touch the computer".into()),
        ];
        if voice {
            choices.push(("ignore".into(), "not said to an assistant: background TV or video, talking to someone else, or speech-recognition garbage that makes no sense".into()));
        }
        let what = if voice { "This was heard by the microphone of a voice assistant that operates this computer. What is it?" } else { "Does the user's request need operating apps on the computer or looking at the screen, or is it a general question answerable from knowledge alone?" };
        let qs = [Q::pick("route", what, choices)];
        if let Ok(a) = decision::decide(&cx.s, goal, None, &qs) {
            if a[0].pick == "ignore" && a[0].confidence > 0.6 {
                crate::log::info(&format!("not for Glide: {goal}"));
                return Ok(IGNORED.into());
            }
            if a[0].pick == "knowledge" && a[0].confidence > 0.7 {
                return answer_only(cx, goal);
            }
        }
    }
    agent_loop(cx, goal, &already)
}

fn looks_like_question(g: &str) -> bool {
    let l = g.trim().to_lowercase();
    l.ends_with('?')
        || ["what", "why", "how", "who", "when", "where", "which", "is ", "are ", "can ", "does ", "do ", "tell me", "explain", "calculate", "define"].iter().any(|w| l.starts_with(w))
}

fn answer_only(cx: &mut Ctx, goal: &str) -> Result<String> {
    cx.emit(Ev::Status("Thinking".into()));
    let sys = format!("You are Glide, a quick, friendly voice assistant that can also operate this computer. Answer in at most 2 short sentences, plain words, no markdown.{}", if cx.s.custom_instructions.trim().is_empty() { String::new() } else { format!("\nUser's instructions: {}", cx.s.custom_instructions.trim()) });
    let mut said = String::new();
    let r = providers::chat(&cx.s, &cx.s.main, &[Msg::system(sys), Msg::user(goal)], 300, false, &cx.sh.stop, &mut |d| said.push_str(d))?;
    crate::usage::record(false, r.usage);
    let t = r.text.trim().to_string();
    cx.emit(Ev::Say(t.clone()));
    Ok(t)
}

fn do_local(cx: &mut Ctx, l: &Local) -> Result<()> {
    let before = wm::active().map(|w| w.id);
    match l {
        Local::OpenApp(a) => {
            crate::apps::open_app(a)?;
            wait_new_window(cx, before);
        }
        Local::OpenUrl { url, browser } => {
            crate::apps::open_url(url, browser.as_deref())?;
            wait_new_window(cx, before);
        }
        Local::OpenPath(p) => {
            crate::apps::open_path(p)?;
            wait_new_window(cx, before);
        }
        Local::Keys { keys, .. } => cx.input.keys(keys)?,
        Local::Type { text, enter } => {
            focus_a_field(cx);
            cx.input.type_text(text)?;
            if *enter {
                cx.input.keys("enter")?;
            }
        }
        Local::Scroll(n) => cx.input.scroll(*n, 0)?,
        Local::Focus(t) => {
            let w = wm::find(t).ok_or_else(|| anyhow!("no window like '{t}'"))?;
            wm::focus(w.id);
        }
        Local::Stop => {}
    }
    Ok(())
}

/// Before typing locally: if no text field has focus but the window has
/// exactly one, click it (a cheap accessibility check, no model call).
fn focus_a_field(cx: &mut Ctx) {
    let Some(w) = wm::active().filter(|w| w.pid != wm::own_pid()) else { return };
    let el = a11y::snapshot(w.pid, &w.title, Duration::from_millis(300), 120);
    if el.is_empty() {
        return; // unknown: trust the user's focus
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
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// After opening something, wait (locally, for free) until a new window takes focus.
fn wait_new_window(cx: &Ctx, before: Option<u64>) {
    let title0 = wm::active().map(|w| w.title).unwrap_or_default();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(4000) && !cx.stopped() {
        std::thread::sleep(Duration::from_millis(60));
        if let Some(w) = wm::active() {
            if w.pid == wm::own_pid() {
                continue;
            }
            // a new window, or the same browser showing a new tab
            if Some(w.id) != before || (t0.elapsed() > Duration::from_millis(150) && w.title != title0) {
                std::thread::sleep(Duration::from_millis(220)); // let it paint
                return;
            }
        }
    }
}

fn observe(cx: &Ctx, with_frame: bool) -> Obs {
    let screen = screen::screen_size();
    let scale = (cx.s.screenshot_max_width as f64 / screen.0 as f64).min(1.0);
    let win = wm::active().filter(|w| w.pid != wm::own_pid());
    let elems = if cx.s.use_accessibility {
        match &win {
            Some(w) => a11y::snapshot(w.pid, &w.title, Duration::from_millis(600), 100),
            None => vec![],
        }
    } else {
        vec![]
    };
    let frame = if with_frame {
        screen::HIDE_OVERLAY.store(true, Ordering::SeqCst);
        (cx.notify)();
        std::thread::sleep(Duration::from_millis(40));
        let f = screen::capture().ok();
        screen::HIDE_OVERLAY.store(false, Ordering::SeqCst);
        (cx.notify)();
        f
    } else {
        None
    };
    let tiles = frame.as_ref().map(screen::tiles);
    Obs { win, elems, frame, tiles, scale, screen }
}

fn obs_text(o: &Obs) -> String {
    let mut t = format!(
        "Screen {}x{} shown in a {}x{} coordinate space.\n",
        o.screen.0,
        o.screen.1,
        (o.screen.0 as f64 * o.scale).round(),
        (o.screen.1 as f64 * o.scale).round()
    );
    match &o.win {
        Some(w) => t.push_str(&format!("Active window: \"{}\" ({})\n", plan::clip(&w.title, 90), w.app)),
        None => t.push_str("Active window: none (desktop)\n"),
    }
    let others: Vec<String> = wm::others().into_iter().filter(|w| Some(w.id) != o.win.as_ref().map(|a| a.id)).take(12).map(|w| format!("\"{}\"", plan::clip(&w.title, 50))).collect();
    if !others.is_empty() {
        t.push_str(&format!("Other windows: {}\n", others.join(", ")));
    }
    let own = screen::own_rects();
    if !own.is_empty() {
        let r: Vec<String> = own.iter().map(|(x, y, w, h)| format!("{:.0},{:.0} {:.0}x{:.0}", *x as f64 * o.scale, *y as f64 * o.scale, *w as f64 * o.scale, *h as f64 * o.scale)).collect();
        t.push_str(&format!("The plain grey box at {} is this assistant's own panel, blanked out. Ignore it and never click there.\n", r.join("; ")));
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
    screen::encode(f, max_w, cx.s.jpeg_quality).ok().map(|(i, _)| i)
}

fn to_screen(o: &Obs, x: f64, y: f64) -> (i32, i32) {
    ((x / o.scale).round() as i32, (y / o.scale).round() as i32)
}

enum Stream {
    Say(String),
    Act(Action),
    End(Result<(String, crate::usage::Usage)>),
}

fn agent_loop(cx: &mut Ctx, goal: &str, already: &str) -> Result<String> {
    let mut log: Vec<String> = vec![];
    let mut force_image = false;
    let mut last_sent: Option<Tiles> = None;
    let mut notes = already.to_string();
    let mut last_say = String::new();
    let mut steps = 0u32;
    let mut main_calls = 0u32;
    let mut last_why = String::new();
    let mut same_why = 0u32;
    let mut fails_in_a_row = 0u32; // rounds that ended in a failed or declined step
    let mut empty_rounds = 0u32; // replies with nothing to do and not done
    let mut markup_rounds = 0u32; // replies we couldn't read
    let recent: Vec<String> = cx
        .sh
        .recent
        .lock()
        .unwrap()
        .iter()
        .filter(|(t, _, _)| t.elapsed() < Duration::from_secs(300))
        .map(|(_, g, o)| format!("- \"{}\" → {}", plan::clip(g, 80), plan::clip(o, 80)))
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
        if main_calls >= cx.s.max_steps.max(4) {
            return Err(anyhow!("Stopped after {main_calls} tries without finishing, to save calls. Try a more specific request."));
        }
        take_steering(cx, &mut notes);
        if !wait_until_clear(cx) {
            return Ok("Stopped".into());
        }

        // ---- observe
        cx.emit(Ev::Status("Looking".into()));
        let probe = observe(cx, true);
        let thin = probe.elems.iter().filter(|e| !e.name.trim().is_empty()).count() < 3;
        let want_image = force_image || thin || !cx.s.screenshot_only_when_needed;
        let mut image = None;
        let mut img_note = String::new();
        if want_image {
            let unchanged = match (&last_sent, &probe.tiles) {
                (Some(a), Some(b)) => screen::diff(a, b).is_none(),
                _ => false,
            };
            if unchanged && !force_image {
                img_note = "(The screen has not changed since the last screenshot you saw.)\n".into();
            } else {
                image = img_of(cx, &probe, cx.s.screenshot_max_width);
                if let Some(t) = &probe.tiles {
                    last_sent = Some(screen::tiles(probe.frame.as_ref().unwrap()));
                    let _ = t;
                }
            }
        }
        force_image = false;

        // ---- ask the main model
        let mut user = format!("Task: {goal}\n");
        if !recent.is_empty() {
            user.push_str(&format!("Earlier requests this session:\n{}\n", recent.join("\n")));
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
            user.push_str("(No screenshot this time; use {\"do\":\"look\"} if you need one.)\n");
        }
        let mut m = Msg::user(user);
        m.image = image;
        let msgs = vec![Msg::system(system_prompt(&cx.s)), m];

        cx.emit(Ev::Status("Planning".into()));
        cx.sh.overlay.lock().unwrap().thinking = true;
        main_calls += 1;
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
        let mut broke: Option<String> = None; // reason to re-plan early
        let mut final_text = String::new();
        let mut typed_before = false;
        let mut current = probe;
        let mut stale = false; // element ids no longer match the screen

        // run actions as they arrive
        loop {
            let msg = match srx.recv_timeout(Duration::from_millis(100)) {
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
                        continue; // drain the stream, run nothing more
                    }
                    cx.sh.overlay.lock().unwrap().thinking = false;
                    match exec(cx, &a, &mut current, &mut stale, &mut typed_before, goal, &mut log) {
                        Ok(Flow::Next) => {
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
            // native tool-call markup we couldn't read: ask once more for JSON, then give up quietly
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
        // actions the streaming parser missed (e.g. non-streaming providers)
        if streamed.is_empty() && !plan.actions.is_empty() && broke.is_none() {
            if let Some(say) = &plan.say {
                if *say != last_say {
                    last_say = say.clone();
                    cx.emit(Ev::Say(say.clone()));
                }
            }
            for a in &plan.actions {
                if cx.stopped() {
                    return Ok("Stopped".into());
                }
                match exec(cx, a, &mut current, &mut stale, &mut typed_before, goal, &mut log) {
                    Ok(Flow::Next) => {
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
                // the model answered in prose; treat it as the reply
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
            if let Some(msg) = why.strip_prefix("STOP:") {
                return Ok(msg.to_string());
            }
            // a couple of failed rounds in a row: stop and wait for the user
            let real_fail = !why.starts_with("You asked for a fresh look") && !why.starts_with("The user just added");
            if real_fail {
                fails_in_a_row += 1;
                if fails_in_a_row >= 3 {
                    return Err(anyhow!("I couldn't get this done ({}). Tell me how you'd like to go on.", plan::clip(why.trim_end_matches('.'), 90)));
                }
            }
            // the same problem three times in a row: stop instead of burning calls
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
            if why.contains("look") {
                force_image = true;
            } else {
                force_image = true;
            }
            continue;
        }
        fails_in_a_row = 0;
        if plan.done {
            return Ok(if last_say.is_empty() { "Done".into() } else { last_say });
        }
        if executed == 0 {
            // nothing to do and not done: once is a slip, twice means it's finished or stuck
            empty_rounds += 1;
            if empty_rounds >= 2 {
                return Ok(if last_say.is_empty() { "Done".into() } else { last_say });
            }
            force_image = true;
            notes = format!("{already}Your last reply had no actions. Plan concrete steps or set done.");
            continue;
        }
        // plan ran out but the model didn't say done: ask the cheap checker first
        if decision::enabled(&cx.s) {
            let o = observe(cx, decision::sees_images(&cx.s));
            let img = if decision::sees_images(&cx.s) { img_of(cx, &o, 768) } else { None };
            let input = format!("User's request: {goal}\nSteps taken:\n{}\n\n{}", log.join("\n"), obs_text(&o));
            if let Ok(a) = decision::decide(&cx.s, &input, img.as_ref(), &[Q::yes("done", "The user's request has been fully completed, judging by the steps taken and the current screen.")]) {
                if a[0].yes > 0.8 {
                    return Ok(if last_say.is_empty() { "Done".into() } else { last_say });
                }
            }
        }
        notes = already.to_string();
    }
}

/// If the screen is locked or a password prompt is up, say so once and wait
/// (doing nothing at all) until it's gone. Returns false if the user stopped.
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
                // give the desktop a moment to come back after unlocking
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

/// Show Glide's pointer moving to (x, y) and give it time to arrive.
fn glide_to(cx: &Ctx, x: i32, y: i32) {
    set_cursor(cx, x, y);
    if cx.s.real_mouse {
        return; // the real pointer's own move is the animation
    }
    let (g, _, _) = cx.s.action_speed.timings();
    std::thread::sleep(Duration::from_millis((g as u64).clamp(60, 200)));
}

/// A short phrase to say out loud for an action, or None for small steps.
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
        _ => None,
    }
}

/// Wait while the user is using the mouse or keyboard. Returns true if we paused.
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

/// Ask the user before a risky step. Returns true when allowed.
fn ask_ok(cx: &Ctx, what: &str) -> bool {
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

/// A 320x120 picture of the screen around a point (own windows masked), for the review card.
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

/// Find an element for a label: local name match, then the decision model
/// over the element list, then the decision model narrowing a 3x3 grid.
fn resolve_target(cx: &Ctx, label: &str, o: &mut Obs) -> Option<(i32, i32, String)> {
    let fresh = observe(cx, false);
    o.elems = fresh.elems;
    o.win = fresh.win;
    let l = label.to_lowercase();
    let core: String = l
        .split_whitespace()
        .filter(|w| !["button", "link", "the", "field", "box", "tab", "icon", "menu", "item", "input"].contains(w))
        .collect::<Vec<_>>()
        .join(" ");
    let mut hits: Vec<&Elem> = o.elems.iter().filter(|e| !core.is_empty() && e.name.to_lowercase() == core).collect();
    if hits.is_empty() {
        hits = o.elems.iter().filter(|e| !core.is_empty() && e.name.to_lowercase().contains(&core)).collect();
    }
    if hits.len() == 1 {
        let (x, y) = hits[0].center();
        return Some((x, y, hits[0].name.clone()));
    }
    if !decision::enabled(&cx.s) {
        return hits.first().map(|e| {
            let (x, y) = e.center();
            (x, y, e.name.clone())
        });
    }
    if !o.elems.is_empty() {
        let mut choices: Vec<(String, String)> = o.elems.iter().take(250).map(|e| (e.id.to_string(), format!("{} \"{}\"", e.role, plan::clip(&e.name, 50)))).collect();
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
    if cx.s.decision_grounding && decision::sees_images(&cx.s) {
        return grid_ground(cx, label).map(|(x, y)| (x, y, label.to_string()));
    }
    None
}

/// Narrow down a point with three 3x3 "which region" questions (no main model).
fn grid_ground(cx: &Ctx, label: &str) -> Option<(i32, i32)> {
    let f = screen::capture().ok()?;
    let (mut rx, mut ry, mut rw, mut rh) = (0u32, 0u32, f.w, f.h);
    let names = ["top-left", "top-center", "top-right", "middle-left", "center", "middle-right", "bottom-left", "bottom-center", "bottom-right"];
    for _round in 0..3 {
        let (img, _) = screen::encode_region(&f, rx, ry, rw, rh, 768, 70).ok()?;
        let mut choices: Vec<(String, String)> = names.iter().map(|n| (n.to_string(), format!("the {n} ninth of the image"))).collect();
        choices.push(("none".into(), "it is not visible in this image".into()));
        let a = decision::decide(&cx.s, &format!("Find: {label}"), Some(&img), &[Q::pick("where", format!("Which ninth of the image contains the center of {label}?"), choices)]).ok()?;
        let pick = a[0].pick.as_str();
        if pick == "none" || a[0].confidence < 0.45 {
            return None;
        }
        let i = names.iter().position(|n| *n == pick)? as u32;
        let (cw, ch) = (rw / 3, rh / 3);
        // keep a little margin so an element on a border isn't cut in half
        let mx = cw / 6;
        let my = ch / 6;
        let nx = (rx + (i % 3) * cw).saturating_sub(mx);
        let ny = (ry + (i / 3) * ch).saturating_sub(my);
        rw = (cw + 2 * mx).min(f.w - nx);
        rh = (ch + 2 * my).min(f.h - ny);
        rx = nx;
        ry = ny;
    }
    Some(((rx + rw / 2) as i32, (ry + rh / 2) as i32))
}

#[allow(clippy::too_many_arguments)]
fn exec(cx: &mut Ctx, a: &Action, o: &mut Obs, stale: &mut bool, typed_before: &mut bool, goal: &str, log: &mut Vec<String>) -> Result<Flow> {
    if yield_to_user(cx) {
        // you used the computer for a moment: look again, then carry on with the same plan
        *stale = true;
    }
    if !cx.sh.steering.lock().unwrap().is_empty() {
        // something new was said while working: plan again with it right away
        return Ok(Flow::Replan("The user just added an instruction.".into()));
    }
    if crate::lock::check().is_some() {
        // never act on a lock screen; the loop waits for the unlock and plans again
        return Ok(Flow::Replan("The screen got locked; wait for the user.".into()));
    }
    let desc = a.describe();
    cx.emit(Ev::Step(plan::clip(&desc, 80)));
    let (_, _, settle) = cx.s.action_speed.timings();
    let window_title = o.win.as_ref().map(|w| w.title.clone()).unwrap_or_default();

    // resolve where a click lands
    let mut point: Option<(i32, i32)> = None;
    let mut label: Option<String> = None;
    if let Some(id) = a.id {
        if *stale {
            // the screen moved on since the list was made; look again by name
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
    if point.is_none() && matches!(a.kind.as_str(), "click" | "move") {
        if let Some(t) = a.target.as_ref().or(a.text.as_ref()) {
            match resolve_target(cx, t, o) {
                Some((x, y, n)) => {
                    point = Some((x, y));
                    label = Some(n);
                }
                None => return Ok(Flow::Replan(format!("Couldn't find \"{t}\" on screen."))),
            }
        }
    }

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
    match a.kind.as_str() {
        "click" | "move" => {
            let (x, y) = point.ok_or_else(|| anyhow!("no element or point given"))?;
            glide_to(cx, x, y);
            if a.kind == "move" {
                cx.input.move_to(x, y)?;
            } else {
                let plain = a.n.unwrap_or(1) == 1 && a.button.as_deref().unwrap_or("left") == "left";
                let done = !cx.s.real_mouse && plain && elem.as_ref().map(|e| a11y::activate(e)).unwrap_or(false);
                if !done {
                    cx.input.click(x, y, a.button.as_deref().unwrap_or("left"), a.n.unwrap_or(1))?;
                }
            }
            *stale = true;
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
                std::thread::sleep(Duration::from_millis(80));
            }
            cx.input.type_text(a.text.as_deref().unwrap_or(""))?;
            if a.enter == Some(true) {
                cx.input.keys("enter")?;
                *stale = true;
            }
            *typed_before = true;
        }
        "key" => {
            cx.input.keys(a.keys.as_deref().unwrap_or(""))?;
            *stale = true;
        }
        "scroll" => {
            if let Some((x, y)) = point {
                cx.input.move_to(x, y)?;
            }
            cx.input.scroll(a.dy.unwrap_or(3), a.dx.unwrap_or(0))?;
            *stale = true;
        }
        "drag" => {
            let (x, y) = point.ok_or_else(|| anyhow!("drag needs x,y"))?;
            let (x2, y2) = to_screen(o, a.x2.unwrap_or(0.0), a.y2.unwrap_or(0.0));
            cx.input.drag(x, y, x2, y2)?;
            *stale = true;
        }
        "open" => {
            let before = wm::active().map(|w| w.id);
            result = if let Some(u) = &a.url {
                crate::apps::open_url(u, a.browser.as_deref())?
            } else if let Some(p) = &a.path {
                crate::apps::open_path(p)?
            } else if let Some(app) = &a.app {
                crate::apps::open_app(app)?
            } else {
                return Err(anyhow!("open needs app, url or path"));
            };
            wait_new_window(cx, before);
            *stale = true;
        }
        "focus" => {
            let q = a.window.as_deref().or(a.target.as_deref()).unwrap_or("");
            let w = wm::find(q).ok_or_else(|| anyhow!("no window like '{q}'"))?;
            wm::focus(w.id);
            std::thread::sleep(Duration::from_millis(200));
            *stale = true;
        }
        "wait" => std::thread::sleep(Duration::from_millis(a.ms.unwrap_or(600).min(10_000))),
        "look" => {
            log.push(format!("{}. look", log.len() + 1));
            return Ok(Flow::Replan("You asked for a fresh look.".into()));
        }
        "note" | "say" | "point" | "circle" => {
            let (x, y) = point.unwrap_or((-1, -1));
            let r = a.r.map(|r| (r / o.scale) as i32).unwrap_or(if a.kind == "circle" { 40 } else { 0 });
            cx.sh.overlay.lock().unwrap().notes.push(crate::agent::Note {
                text: a.text.clone().unwrap_or_default(),
                x,
                y,
                r,
                until: Some(Instant::now() + Duration::from_secs(12)),
            });
            if x >= 0 {
                set_cursor(cx, x, y);
            }
            (cx.notify)();
        }
        "shell" => {
            if !cx.s.allow_shell {
                return Err(anyhow!("shell commands are turned off in Settings"));
            }
            let out = run_shell(a.cmd.as_deref().unwrap_or(""))?;
            result = format!("output: {}", plan::clip(out.trim(), 1500));
        }
        other => return Err(anyhow!("unknown action '{other}'")),
    }
    log.push(format!("{}. {desc} → {result}", log.len() + 1));
    std::thread::sleep(Duration::from_millis(settle));

    // cheap check of the expected result
    if let Some(expect) = a.expect.as_ref().filter(|e| !e.trim().is_empty()) {
        if decision::enabled(&cx.s) {
            let ob = observe(cx, decision::sees_images(&cx.s));
            let img = if decision::sees_images(&cx.s) { img_of(cx, &ob, 768) } else { None };
            let input = format!("User's request: {goal}\nLast step: {desc}\n\n{}", obs_text(&ob));
            match decision::decide(&cx.s, &input, img.as_ref(), &[Q::yes("ok", format!("This is now true on screen: {expect}"))]) {
                Ok(ans) => {
                    let mut p = ans[0].yes;
                    *o = ob;
                    *stale = false;
                    if p < 0.35 && !cx.stopped() {
                        // often it's just still loading: one more quick look before calling the planner
                        std::thread::sleep(Duration::from_millis(600));
                        let ob2 = observe(cx, decision::sees_images(&cx.s));
                        let img2 = if decision::sees_images(&cx.s) { img_of(cx, &ob2, 768) } else { None };
                        let input2 = format!("User's request: {goal}\nLast step: {desc}\n\n{}", obs_text(&ob2));
                        if let Ok(a2) = decision::decide(&cx.s, &input2, img2.as_ref(), &[Q::yes("ok", format!("This is now true on screen: {expect}"))]) {
                            p = a2[0].yes;
                        }
                        *o = ob2;
                    }
                    if p < 0.35 {
                        log.push(format!("   check failed: expected \"{expect}\" (p={p:.2})"));
                        return Ok(Flow::Replan(format!("After \"{desc}\" the expected result (\"{expect}\") is not on screen.")));
                    }
                }
                Err(e) => crate::log::warn(&format!("check skipped: {e}")),
            }
        }
    }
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
