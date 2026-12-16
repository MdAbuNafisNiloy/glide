#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![recursion_limit = "512"]
//! Glide: an open-source, voice-driven computer-use assistant.

mod a11y;
mod agent;
mod apps;
mod autostart;
mod config;
mod cursor;
mod decision;
mod guide;
mod input;
mod keys;
mod live;
mod local;
mod lock;
mod log;
mod memory;
mod plan;
mod proactive;
mod providers;
mod safety;
mod screen;
mod skills;
mod ui;
mod usage;
mod voice;
mod wm;

use anyhow::Result;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const HELP: &str = "Glide - voice computer use

Usage:
  glide                     open the Glide panel (default)
  glide run \"<task>\"        do a task from the terminal and print what happens
  glide bench [\"<task>\"…]   run the standard tasks (or yours) and print time, calls and cost
  glide shot <file.png>     save a screenshot
  glide windows             list open windows
  glide elements            list buttons and fields in the active window
  glide apps                list apps Glide can open
  glide routines            list saved zero-cost routines
  glide memory              list saved personal memory facts
  glide say \"<text>\"        speak with the configured voice
  glide listen              print what the microphone hears (Ctrl+C to stop)
  glide download-voice      download the local speech files
  glide selftest            check screen, input, accessibility, voice and keys
  glide version

Settings: {CONFIG}
Data and log: {DATA}
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    {
        if !args.is_empty() {
            unsafe {
                use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
        unsafe {
            use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }
    log::init(args.iter().any(|a| a == "-v" || a == "--verbose"));
    let args: Vec<String> = args.into_iter().filter(|a| a != "-v" && a != "--verbose").collect();
    let r = match args.first().map(|s| s.as_str()) {
        None => gui(),
        Some("run") => run_cli(&args[1..].join(" ")),
        Some("bench") => bench(&args[1..]),
        Some("shot") => {
            let f = screen::capture();
            f.and_then(|f| screen::save_png(&f, std::path::Path::new(args.get(1).map(|s| s.as_str()).unwrap_or("glide-shot.png"))))
        }
        Some("icon") => {
            // writes the app icon as a PNG (used for packaging)
            let n: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(256);
            let img = image::RgbaImage::from_raw(n, n, logo_rgba(n)).ok_or_else(|| anyhow::anyhow!("bad icon"));
            img.and_then(|i| Ok(i.save(args.get(1).map(|s| s.as_str()).unwrap_or("glide.png"))?))
        }
        Some("windows") => {
            for w in wm::list() {
                println!("{:>10}  pid {:>6}  {:<18} {}", w.id, w.pid, w.app, w.title);
            }
            println!("active: {:?}", wm::active().map(|w| w.title));
            Ok(())
        }
        Some("elements") => {
            let w = wm::active();
            match w {
                Some(w) => {
                    println!("{} ({})", w.title, w.app);
                    let t0 = std::time::Instant::now();
                    let e = a11y::snapshot(w.pid, &w.title, std::time::Duration::from_millis(1500), 300);
                    println!("{}", a11y::render(&e, 1.0));
                    println!("{} elements in {} ms", e.len(), t0.elapsed().as_millis());
                }
                None => println!("no active window"),
            }
            Ok(())
        }
        Some("apps") => {
            for a in apps::index() {
                println!("{:<40} {}", a.name, a.exec);
            }
            Ok(())
        }
        Some("routines") => {
            let list = skills::list();
            if list.is_empty() {
                println!("No saved routines yet. Say 'save that as <name>' after a task.");
            } else {
                for r in list {
                    println!("{:<24} triggers={:?}  steps={}  hits={}", r.name, r.triggers, r.actions.len(), r.hits);
                }
            }
            Ok(())
        }
        Some("memory") => {
            let m = memory::snapshot();
            if !m.user_name.is_empty() {
                println!("name: {}", m.user_name);
            }
            if m.facts.is_empty() {
                println!("No saved memory facts yet.");
            } else {
                for f in m.facts {
                    println!("- {}", f.text);
                }
            }
            Ok(())
        }
        Some("say") => {
            let s = config::Settings::load();
            let t = voice::tts::Tts::from_settings(&s);
            t.say(&args[1..].join(" "));
            std::thread::sleep(std::time::Duration::from_millis(300));
            while t.speaking.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Ok(())
        }
        Some("listen") => listen(),
        Some("download-voice") => {
            let s = config::Settings::load();
            let p = Arc::new(std::sync::Mutex::new(voice::models::Progress::default()));
            let p2 = p.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                let g = p2.lock().unwrap().clone();
                if g.done {
                    break;
                }
                eprintln!("{} {} / {} KB", g.label, g.got / 1024, g.total / 1024);
            });
            voice::models::download(&s, s.tts_engine == config::TtsEngine::Piper, p).map(|_| println!("voice files ready in {}", voice::models::voice_dir().display()))
        }
        Some("selftest") => selftest(),
        Some("version") | Some("--version") => {
            println!("glide {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(_) => {
            print!("{}", HELP.replace("{CONFIG}", &config::Settings::path().display().to_string()).replace("{DATA}", &config::data_dir().display().to_string()));
            Ok(())
        }
    };
    if let Err(e) = r {
        let m = keys::redact(&format!("{e:#}"));
        log::error(&m);
        eprintln!("error: {m}");
        std::process::exit(1);
    }
}

fn gui() -> Result<()> {
    let (sw, sh) = screen::screen_size();
    let settings = config::Settings::load();
    // glass needs a compositor (Cinnamon, GNOME, KDE and Windows all have one)
    let glass = settings.glass && (cfg!(windows) || wm::compositor_running());
    ui::GLASS.store(glass, std::sync::atomic::Ordering::Relaxed);
    let m = ui::margin();
    // starts as a small cloud at the top of the screen; it grows only while it has something to show
    let _ = m;
    let (w, h) = ui::start_size();
    let mut vb = eframe::egui::ViewportBuilder::default()
        .with_title("Glide")
        .with_app_id("glide")
        .with_inner_size([w, h])
        .with_min_inner_size([40.0, 40.0])
        .with_decorations(false)
        .with_transparent(glass)
        .with_always_on_top()
        .with_taskbar(false)
        .with_icon(icon());
    if sw > 0 && sh > 0 {
        // top centre, like a notch
        let _ = sh;
        vb = vb.with_position([((sw as f32 - w) / 2.0).max(0.0), 4.0]);
    }
    let opts = eframe::NativeOptions { viewport: vb, renderer: eframe::Renderer::Glow, ..Default::default() };
    eframe::run_native("Glide", opts, Box::new(|cc| Ok(Box::new(ui::GlideApp::new(cc))))).map_err(|e| anyhow::anyhow!("couldn't open the window: {e}"))
}

fn icon() -> eframe::egui::IconData {
    let rgba = logo_rgba(128);
    eframe::egui::IconData { rgba, width: 128, height: 128 }
}

/// The Glide logo (a paper plane on a violet-to-cyan tile), as RGBA pixels `n` x `n`.
pub fn logo_rgba(n: u32) -> Vec<u8> {
    static LOGO: &[u8] = include_bytes!("../assets/icon-512.png");
    match image::load_from_memory(LOGO) {
        Ok(img) => image::imageops::resize(&img.to_rgba8(), n, n, image::imageops::FilterType::Triangle).into_raw(),
        Err(_) => vec![0; (n * n * 4) as usize],
    }
}

fn run_cli(task: &str) -> Result<()> {
    if task.trim().is_empty() {
        anyhow::bail!("give a task, e.g. glide run \"open firefox\"");
    }
    let o = run_task(task)?;
    eprintln!(
        "this task: {:.1}s, main {} calls ${:.5}, decision {} calls ${:.5}",
        o.secs, o.main_calls, o.main_cost, o.dec_calls, o.dec_cost
    );
    Ok(())
}

struct RunOut {
    ok: bool,
    msg: String,
    secs: f32,
    main_calls: u64,
    main_cost: f64,
    dec_calls: u64,
    dec_cost: f64,
}

/// The standard bench: everyday tasks that don't send, buy or delete anything.
const BENCH: [&str; 5] = [
    "open the text editor and type hello from glide",
    "open youtube and play lofi hip hop",
    "open gmail and start a new email to test@example.com with the subject bench test",
    "open settings and go to the display page",
    "open a drawing app and draw a simple house",
];

/// Run tasks one after another and print how fast and how well each went.
fn bench(args: &[String]) -> Result<()> {
    let tasks: Vec<String> = if args.is_empty() { BENCH.iter().map(|t| t.to_string()).collect() } else { args.to_vec() };
    let mut rows = vec![];
    for (i, t) in tasks.iter().enumerate() {
        eprintln!("\n== {}/{}: {t}", i + 1, tasks.len());
        let o = run_task(t)?;
        rows.push((t.clone(), o));
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    let mut out = String::from("\n  ok  time    plans  checks  cost      task\n");
    let (mut tt, mut tc, mut okn) = (0.0f32, 0.0f64, 0);
    for (t, o) in &rows {
        out.push_str(&format!(
            "  {}  {:>5.1}s  {:>5}  {:>6}  ${:<7.4}  {}  ({})\n",
            if o.ok { "✓" } else { "✗" },
            o.secs,
            o.main_calls,
            o.dec_calls,
            o.main_cost + o.dec_cost,
            t,
            plan::clip(&o.msg, 50)
        ));
        tt += o.secs;
        tc += o.main_cost + o.dec_cost;
        okn += o.ok as usize;
    }
    out.push_str(&format!("  {okn}/{} done, {:.1}s total, ${:.4} total\n", rows.len(), tt, tc));
    println!("{out}");
    let path = config::data_dir().join("bench.txt");
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let prev = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::write(&path, format!("{prev}\n# {stamp} glide {}{out}", env!("CARGO_PKG_VERSION")));
    eprintln!("saved to {}", path.display());
    Ok(())
}

fn run_task(task: &str) -> Result<RunOut> {
    let s = config::Settings::load();
    keys::set_global(keys::KeyStore::load());
    let sh = Arc::new(agent::Shared::default());
    *sh.target_window.lock().unwrap() = wm::active();
    let (tx, rx) = std::sync::mpsc::channel();
    agent::spawn(s, sh.clone(), tx, Arc::new(|| {}), task.to_string());
    let t0 = std::time::Instant::now();
    let mut result = (false, String::from("no result"));
    loop {
        if let Some(q) = sh.pending_ok.lock().unwrap().clone() {
            if sh.ok_answer.lock().unwrap().is_none() {
                eprint!("Okay to {q}? [y/N] ");
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                *sh.ok_answer.lock().unwrap() = Some(line.trim().eq_ignore_ascii_case("y") || line.trim().eq_ignore_ascii_case("yes"));
                // wait for the agent to take the answer before asking anything again
                for _ in 0..100 {
                    if sh.pending_ok.lock().unwrap().is_none() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(ev) => match ev {
                agent::Ev::Status(s) => eprintln!("[{:>5.1}s] … {s}", t0.elapsed().as_secs_f32()),
                agent::Ev::Step(s) => eprintln!("[{:>5.1}s] → {s}", t0.elapsed().as_secs_f32()),
                agent::Ev::Progress(s) => eprintln!("[{:>5.1}s] » {s}", t0.elapsed().as_secs_f32()),
                agent::Ev::Say(s) => println!("[{:>5.1}s] Glide: {s}", t0.elapsed().as_secs_f32()),
                agent::Ev::Ask(s) => println!("[{:>5.1}s] Glide asks: {s}", t0.elapsed().as_secs_f32()),
                agent::Ev::AudioToggle(on) => eprintln!("[{:>5.1}s] audio replies: {}", t0.elapsed().as_secs_f32(), if on { "on" } else { "off" }),
                agent::Ev::LiveToggle(on) => eprintln!("[{:>5.1}s] live mode: {}", t0.elapsed().as_secs_f32(), if on { "on" } else { "off" }),
                agent::Ev::Done(s) => {
                    println!("[{:>5.1}s] done: {s}", t0.elapsed().as_secs_f32());
                    result = (s != "Stopped", s);
                    break;
                }
                agent::Ev::Error(e) => {
                    println!("[{:>5.1}s] error: {e}", t0.elapsed().as_secs_f32());
                    result = (false, e);
                    break;
                }
            },
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    let (tm, td, km, kd) = usage::snapshot();
    let _ = (tm, td);
    Ok(RunOut {
        ok: result.0,
        msg: result.1,
        secs: t0.elapsed().as_secs_f32(),
        main_calls: km.calls as u64,
        main_cost: km.cost,
        dec_calls: kd.calls as u64,
        dec_cost: kd.cost,
    })
}

fn listen() -> Result<()> {
    let s = config::Settings::load();
    let l = voice::stt::start_with_settings(&s, Arc::new(|| {}))?;
    eprintln!("listening… (Ctrl+C to stop)");
    for h in l.rx.iter() {
        match h {
            voice::stt::Heard::Partial(p) if !p.is_empty() => eprint!("\r… {p}          "),
            voice::stt::Heard::Final(f, _) => println!("\r{f}                    "),
            voice::stt::Heard::Error(e) => eprintln!("error: {e}"),
            _ => {}
        }
    }
    Ok(())
}

fn selftest() -> Result<()> {
    let s = config::Settings::load();
    let ks = keys::KeyStore::load();
    let ok = |b: bool| if b { "ok  " } else { "FAIL" };
    let t0 = std::time::Instant::now();
    let shot = screen::capture();
    match &shot {
        Ok(f) => println!("{} screen capture {}x{} in {} ms", ok(true), f.w, f.h, t0.elapsed().as_millis()),
        Err(e) => println!("{} screen capture: {e}", ok(false)),
    }
    if let Ok(f) = &shot {
        let t = std::time::Instant::now();
        if let Ok((img, _)) = screen::encode(f, s.screenshot_max_width, s.jpeg_quality) {
            println!("{} jpeg {}x{} = {} KB in {} ms", ok(true), img.width, img.height, img.jpeg_b64.len() * 3 / 4 / 1024, t.elapsed().as_millis());
        }
    }
    let wins = wm::list();
    println!("{} {} windows, active: {:?}", ok(!wins.is_empty()), wins.len(), wm::active().map(|w| w.title));
    println!("{} input: {}", ok(input::Input::new(s.action_speed).is_ok()), input::Input::new(s.action_speed).map(|i| format!("pointer at {:?}", i.location())).unwrap_or_else(|e| e.to_string()));
    if let Some(w) = wm::active() {
        let t = std::time::Instant::now();
        let e = a11y::snapshot(w.pid, &w.title, std::time::Duration::from_millis(1500), 300);
        println!("{} accessibility: {} elements in active window in {} ms", ok(!e.is_empty()), e.len(), t.elapsed().as_millis());
    }
    println!("{} apps found: {}", ok(!apps::index().is_empty()), apps::index().len());
    println!("{} speech recognizer ({}): {}", ok(voice::stt::ready_for(&s).is_ok()), s.stt_engine.label(), voice::stt::ready_for(&s).err().map(|e| e.to_string()).unwrap_or("ready".into()));
    println!("{} piper voice: {}", ok(voice::models::piper_exe().exists() && voice::models::voice_model(&s.piper_voice).exists()), voice::models::voice_dir().display());
    let nkeys: usize = ks.providers.values().map(|v| v.len()).sum();
    println!("{} keys: {} across {} providers", ok(nkeys > 0), nkeys, ks.providers.values().filter(|v| !v.is_empty()).count());
    let q = s.quick_model();
    println!("     main {}/{}, quick {}/{}, decision {} {}/{}", s.main.provider, s.main.model, q.provider, q.model, s.decision_kind.label(), s.decision.provider, s.decision.model);
    println!("     routines: {}, memory facts: {}", skills::list().len(), memory::snapshot().facts.len());
    println!("     wayland: {}, compositor: {}", screen::is_wayland(), wm::compositor_running());
    Ok(())
}
