#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Nuvra: a light, fast, voice-driven computer-use assistant.

mod a11y;
mod agent;
mod apps;
mod config;
mod cursor;
mod decision;
mod input;
mod keys;
mod local;
mod lock;
mod log;
mod plan;
mod providers;
mod safety;
mod screen;
mod ui;
mod usage;
mod voice;
mod wm;

use anyhow::Result;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const HELP: &str = "Nuvra - voice computer use

Usage:
  nuvra                     open the Nuvra panel (default)
  nuvra run \"<task>\"        do a task from the terminal and print what happens
  nuvra shot <file.png>     save a screenshot
  nuvra windows             list open windows
  nuvra elements            list buttons and fields in the active window
  nuvra apps                list apps Nuvra can open
  nuvra say \"<text>\"        speak with the configured voice
  nuvra listen              print what the microphone hears (Ctrl+C to stop)
  nuvra download-voice      download the local speech files
  nuvra selftest            check screen, input, accessibility, voice and keys
  nuvra version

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
        Some("shot") => {
            let f = screen::capture();
            f.and_then(|f| screen::save_png(&f, std::path::Path::new(args.get(1).map(|s| s.as_str()).unwrap_or("nuvra-shot.png"))))
        }
        Some("icon") => {
            // writes the app icon as a PNG (used for packaging)
            let n: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(256);
            let img = image::RgbaImage::from_raw(n, n, cloud_icon(n)).ok_or_else(|| anyhow::anyhow!("bad icon"));
            img.and_then(|i| Ok(i.save(args.get(1).map(|s| s.as_str()).unwrap_or("nuvra.png"))?))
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
        Some("say") => {
            let s = config::Settings::load();
            let t = voice::tts::Tts::new(s.tts_engine, s.piper_voice.clone(), s.tts_rate);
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
            println!("nuvra {}", env!("CARGO_PKG_VERSION"));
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
        .with_title("Nuvra")
        .with_app_id("nuvra")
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
    eframe::run_native("Nuvra", opts, Box::new(|cc| Ok(Box::new(ui::NuvraApp::new(cc))))).map_err(|e| anyhow::anyhow!("couldn't open the window: {e}"))
}

fn icon() -> eframe::egui::IconData {
    eframe::egui::IconData { rgba: cloud_icon(64), width: 64, height: 64 }
}

/// The app icon: a soft blue-white cloud with three small voice bars.
pub fn cloud_icon(n: u32) -> Vec<u8> {
    let k = n as f32 / 64.0;
    let puffs = [(22.0, 36.0, 12.0), (32.0, 26.0, 15.0), (44.0, 34.0, 13.0), (32.0, 40.0, 12.0), (14.0, 42.0, 7.0), (51.0, 42.0, 7.0)];
    let bars = [(26.0, 6.0), (32.0, 11.0), (38.0, 6.0)];
    let mut rgba = vec![0u8; (n * n * 4) as usize];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = ((x as f32 + 0.5) / k, (y as f32 + 0.5) / k);
            // coverage with a one-pixel soft edge
            let mut cov: f32 = 0.0;
            for (cx, cy, r) in puffs {
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                cov = cov.max(((r - d) * k + 0.5).clamp(0.0, 1.0));
            }
            if fy > 42.0 && fy < 49.0 && fx > 14.0 && fx < 51.0 {
                cov = cov.max(((49.0 - fy) * k + 0.5).clamp(0.0, 1.0));
            }
            if cov <= 0.0 {
                continue;
            }
            let t = ((fy - 12.0) / 38.0).clamp(0.0, 1.0);
            let mix = |a: f32, b: f32| a + (b - a) * t;
            let (mut r, mut g, mut b) = (mix(236.0, 96.0), mix(242.0, 140.0), mix(255.0, 246.0));
            for (bx, h) in bars {
                if (fx - bx).abs() < 1.6 && (fy - 36.0).abs() < h / 2.0 {
                    r = 255.0;
                    g = 255.0;
                    b = 255.0;
                }
            }
            let i = ((y * n + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[r as u8, g as u8, b as u8, (cov * 255.0) as u8]);
        }
    }
    rgba
}

fn run_cli(task: &str) -> Result<()> {
    if task.trim().is_empty() {
        anyhow::bail!("give a task, e.g. nuvra run \"open firefox\"");
    }
    let s = config::Settings::load();
    keys::set_global(keys::KeyStore::load());
    let sh = Arc::new(agent::Shared::default());
    *sh.target_window.lock().unwrap() = wm::active();
    let (tx, rx) = std::sync::mpsc::channel();
    agent::spawn(s, sh.clone(), tx, Arc::new(|| {}), task.to_string());
    let t0 = std::time::Instant::now();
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
                agent::Ev::Say(s) => println!("[{:>5.1}s] Nuvra: {s}", t0.elapsed().as_secs_f32()),
                agent::Ev::Ask(s) => println!("[{:>5.1}s] Nuvra asks: {s}", t0.elapsed().as_secs_f32()),
                agent::Ev::Done(s) => {
                    println!("[{:>5.1}s] done: {s}", t0.elapsed().as_secs_f32());
                    break;
                }
                agent::Ev::Error(e) => {
                    println!("[{:>5.1}s] error: {e}", t0.elapsed().as_secs_f32());
                    break;
                }
            },
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    let (tm, td, km, kd) = usage::snapshot();
    let _ = (tm, td);
    eprintln!(
        "usage this task: main {} calls {} in / {} out tok ${:.5}; decision {} calls {} in tok ${:.5}",
        km.calls, km.input, km.output, km.cost, kd.calls, kd.input, kd.cost
    );
    Ok(())
}

fn listen() -> Result<()> {
    let s = config::Settings::load();
    let l = voice::stt::start(&s.stt_dir(), Arc::new(|| {}))?;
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
    println!("{} speech recognizer: {}", ok(voice::stt::ready(&s.stt_dir()).is_ok()), voice::stt::ready(&s.stt_dir()).err().map(|e| e.to_string()).unwrap_or("ready".into()));
    println!("{} piper voice: {}", ok(voice::models::piper_exe().exists() && voice::models::voice_model(&s.piper_voice).exists()), voice::models::voice_dir().display());
    let nkeys: usize = ks.providers.values().map(|v| v.len()).sum();
    println!("{} keys: {} across {} providers", ok(nkeys > 0), nkeys, ks.providers.values().filter(|v| !v.is_empty()).count());
    println!("     main model {}/{}, decision {} {}/{}", s.main.provider, s.main.model, s.decision_kind.label(), s.decision.provider, s.decision.model);
    println!("     wayland: {}, compositor: {}", screen::is_wayland(), wm::compositor_running());
    Ok(())
}
