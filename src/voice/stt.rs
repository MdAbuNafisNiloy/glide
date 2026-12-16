//! Live speech-to-text with Vosk (loaded at runtime, so Glide starts and works
//! without it). Audio comes from the default microphone through cpal, is mixed
//! to mono and resampled to 16 kHz, and is fed to the recognizer on its own
//! thread. Partial words arrive about every 100 ms.

use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::ffi::{c_char, c_float, c_int, c_short, c_void, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Heard {
    Partial(String),
    /// text and average word confidence (0..1; 1.0 when unknown)
    Final(String, f32),
    Error(String),
}

type ModelNew = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type RecNew = unsafe extern "C" fn(*mut c_void, c_float) -> *mut c_void;
type Accept = unsafe extern "C" fn(*mut c_void, *const c_short, c_int) -> c_int;
type GetStr = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type Free = unsafe extern "C" fn(*mut c_void);
type SetLog = unsafe extern "C" fn(c_int);
type SetWords = unsafe extern "C" fn(*mut c_void, c_int);
type Reset = unsafe extern "C" fn(*mut c_void);

struct Vosk {
    _lib: libloading::Library,
    model_new: ModelNew,
    model_free: Free,
    rec_new: RecNew,
    rec_free: Free,
    accept: Accept,
    partial: GetStr,
    result: GetStr,
    set_words: Option<SetWords>,
    reset: Option<Reset>,
}

impl Vosk {
    fn load(path: &Path) -> Result<Vosk> {
        unsafe {
            #[cfg(windows)]
            let lib: libloading::Library = libloading::os::windows::Library::load_with_flags(path, 0x0000_0008 /* LOAD_WITH_ALTERED_SEARCH_PATH */)?.into();
            #[cfg(not(windows))]
            let lib = libloading::Library::new(path)?;
            let set_log: libloading::Symbol<SetLog> = lib.get(b"vosk_set_log_level\0")?;
            set_log(-1);
            let v = Vosk {
                model_new: *lib.get::<ModelNew>(b"vosk_model_new\0")?,
                model_free: *lib.get::<Free>(b"vosk_model_free\0")?,
                rec_new: *lib.get::<RecNew>(b"vosk_recognizer_new\0")?,
                rec_free: *lib.get::<Free>(b"vosk_recognizer_free\0")?,
                accept: *lib.get::<Accept>(b"vosk_recognizer_accept_waveform_s\0")?,
                partial: *lib.get::<GetStr>(b"vosk_recognizer_partial_result\0")?,
                result: *lib.get::<GetStr>(b"vosk_recognizer_result\0")?,
                set_words: lib.get::<SetWords>(b"vosk_recognizer_set_words\0").ok().map(|f| *f),
                reset: lib.get::<Reset>(b"vosk_recognizer_reset\0").ok().map(|f| *f),
                _lib: lib,
            };
            Ok(v)
        }
    }
}

fn json_field(p: *const c_char, key: &str) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string();
    serde_json::from_str::<serde_json::Value>(&s).ok().and_then(|v| v.get(key).and_then(|x| x.as_str()).map(|x| x.trim().to_string())).unwrap_or_default()
}

/// Text and mean word confidence from a Vosk final result.
fn final_result(p: *const c_char) -> (String, f32) {
    if p.is_null() {
        return (String::new(), 0.0);
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string();
    parse_final(&s)
}

pub fn parse_final(s: &str) -> (String, f32) {
    let v: serde_json::Value = serde_json::from_str(s).unwrap_or_default();
    let text = v["text"].as_str().unwrap_or("").trim().to_string();
    let confs: Vec<f64> = v["result"].as_array().map(|a| a.iter().filter_map(|w| w["conf"].as_f64()).collect()).unwrap_or_default();
    let conf = if confs.is_empty() { 1.0 } else { (confs.iter().sum::<f64>() / confs.len() as f64) as f32 };
    (text, conf)
}

pub struct Listener {
    pub rx: Receiver<Heard>,
    /// set to throw away whatever the recognizer has heard so far
    pub reset: Arc<AtomicBool>,
    /// true = drop audio (mic muted)
    pub muted: Arc<AtomicBool>,
    /// mic level 0..1000 for the UI meter
    pub level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn ready(model_dir: &Path) -> Result<()> {
    if !super::models::vosk_lib_path().exists() {
        return Err(anyhow!("speech recognizer library not downloaded"));
    }
    if !model_dir.exists() {
        return Err(anyhow!("speech model not found at {}", model_dir.display()));
    }
    Ok(())
}

/// Test microphone: lines appended to the file at GLIDE_TEST_HEAR ("text" or
/// "text|0.8") arrive as finished phrases, exactly as Vosk would deliver them,
/// and are lost while the mic is muted, just like real audio.
pub fn start_scripted(path: std::path::PathBuf, notify: Arc<dyn Fn() + Send + Sync>) -> Listener {
    let (tx, rx) = channel();
    let muted = Arc::new(AtomicBool::new(false));
    let level = Arc::new(AtomicU32::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let reset = Arc::new(AtomicBool::new(false));
    {
        let (muted, stop, reset, level) = (muted.clone(), stop.clone(), reset.clone(), level.clone());
        std::thread::spawn(move || {
            let mut seen = std::fs::read_to_string(&path).map(|s| s.len()).unwrap_or(0);
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                reset.store(false, Ordering::SeqCst);
                let all = std::fs::read_to_string(&path).unwrap_or_default();
                if all.len() <= seen {
                    continue;
                }
                let new = all[seen..].to_string();
                seen = all.len();
                for line in new.lines().filter(|l| !l.trim().is_empty()) {
                    if muted.load(Ordering::SeqCst) {
                        crate::log::info(&format!("test mic (muted, not heard): {line}"));
                        continue;
                    }
                    let (t, c) = match line.rsplit_once('|') {
                        Some((t, c)) => (t.to_string(), c.trim().parse().unwrap_or(1.0)),
                        None => (line.to_string(), 1.0),
                    };
                    // words arrive one by one, like a real recognizer
                    let words: Vec<&str> = t.split_whitespace().collect();
                    if words.len() > 2 {
                        for n in 1..=words.len() {
                            let _ = tx.send(Heard::Partial(words[..n].join(" ")));
                            level.store(200 + (n as u32 * 37) % 200, Ordering::Relaxed);
                            notify();
                            std::thread::sleep(std::time::Duration::from_millis(220));
                        }
                        level.store(0, Ordering::Relaxed);
                    }
                    crate::log::info(&format!("test mic heard: {t}"));
                    let _ = tx.send(Heard::Final(t, c));
                    notify();
                }
            }
        });
    }
    Listener { rx, reset, muted, level, stop }
}

/// Start listening. `notify` is called whenever something is heard (to wake the UI).
pub fn start(model_dir: &Path, notify: Arc<dyn Fn() + Send + Sync>) -> Result<Listener> {
    ready(model_dir)?;
    let (tx, rx) = channel();
    let muted = Arc::new(AtomicBool::new(false));
    let level = Arc::new(AtomicU32::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let reset = Arc::new(AtomicBool::new(false));
    let (atx, arx) = channel::<Vec<i16>>();
    let dir = model_dir.to_path_buf();
    let (ok_tx, ok_rx) = channel::<Result<()>>();
    {
        let stop = stop.clone();
        let reset = reset.clone();
        let notify = notify.clone();
        std::thread::Builder::new().name("stt".into()).spawn(move || recognize(dir, arx, tx, stop, reset, notify, ok_tx))?;
    }
    ok_rx.recv().map_err(|_| anyhow!("speech recognizer thread died"))??;
    {
        let muted = muted.clone();
        let level = level.clone();
        let stop = stop.clone();
        let (etx, erx) = channel::<Result<()>>();
        std::thread::Builder::new().name("mic".into()).spawn(move || {
            // cpal streams are not Send on every platform, so the stream lives on this thread.
            match open_mic(atx, muted, level) {
                Ok(stream) => {
                    let _ = etx.send(Ok(()));
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    drop(stream);
                }
                Err(e) => {
                    let _ = etx.send(Err(e));
                }
            }
        })?;
        erx.recv().map_err(|_| anyhow!("microphone thread died"))??;
    }
    Ok(Listener { rx, reset, muted, level, stop })
}

#[allow(clippy::too_many_arguments)]
fn recognize(dir: std::path::PathBuf, arx: Receiver<Vec<i16>>, tx: Sender<Heard>, stop: Arc<AtomicBool>, reset: Arc<AtomicBool>, notify: Arc<dyn Fn() + Send + Sync>, ok: Sender<Result<()>>) {
    let v = match Vosk::load(&super::models::vosk_lib_path()) {
        Ok(v) => v,
        Err(e) => {
            let _ = ok.send(Err(anyhow!("couldn't load the speech library: {e}")));
            return;
        }
    };
    let cpath = CString::new(dir.to_string_lossy().as_bytes()).unwrap_or_default();
    let model = unsafe { (v.model_new)(cpath.as_ptr()) };
    if model.is_null() {
        let _ = ok.send(Err(anyhow!("couldn't load the speech model in {}", dir.display())));
        return;
    }
    let rec = unsafe { (v.rec_new)(model, 16000.0) };
    if rec.is_null() {
        unsafe { (v.model_free)(model) };
        let _ = ok.send(Err(anyhow!("couldn't start the speech recognizer")));
        return;
    }
    if let Some(sw) = v.set_words {
        unsafe { sw(rec, 1) }; // word confidences, to drop mumbles
    }
    let _ = ok.send(Ok(()));
    let mut last_partial = String::new();
    while !stop.load(Ordering::Relaxed) {
        if reset.swap(false, Ordering::SeqCst) {
            // drop half-heard audio (e.g. Glide's own voice) and anything queued
            while arx.try_recv().is_ok() {}
            if let Some(r) = v.reset {
                unsafe { r(rec) };
            }
            last_partial.clear();
            continue;
        }
        let chunk = match arx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(c) => c,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let r = unsafe { (v.accept)(rec, chunk.as_ptr(), chunk.len() as c_int) };
        if r < 0 {
            let _ = tx.send(Heard::Error("speech recognizer error".into()));
            continue;
        }
        if r == 1 {
            let (text, conf) = final_result(unsafe { (v.result)(rec) });
            last_partial.clear();
            if !text.is_empty() && text != "the" && text != "huh" {
                let _ = tx.send(Heard::Final(text, conf));
                notify();
            }
        } else {
            let p = json_field(unsafe { (v.partial)(rec) }, "partial");
            if p != last_partial {
                last_partial = p.clone();
                let _ = tx.send(Heard::Partial(p));
                notify();
            }
        }
    }
    unsafe {
        (v.rec_free)(rec);
        (v.model_free)(model);
    }
}

fn open_mic(atx: Sender<Vec<i16>>, muted: Arc<AtomicBool>, level: Arc<AtomicU32>) -> Result<cpal::Stream> {
    let host = cpal::default_host();
    let dev = host.default_input_device().ok_or_else(|| anyhow!("no microphone found"))?;
    let cfg = dev.default_input_config()?;
    let ch = cfg.channels() as usize;
    let rate = cfg.sample_rate() as f64;
    let fmt = cfg.sample_format();
    let scfg: cpal::StreamConfig = cfg.into();
    let mut rs = Resampler::new(rate, 16000.0);
    let err = |e| crate::log::warn(&format!("mic: {e}"));
    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let atx = atx.clone();
            let muted = muted.clone();
            let level = level.clone();
            dev.build_input_stream(
                scfg.clone(),
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    let conv = $conv;
                    let mut mono = Vec::with_capacity(data.len() / ch + 1);
                    let mut peak = 0f32;
                    for frame in data.chunks(ch) {
                        let s = frame.iter().map(|x| conv(*x)).sum::<f32>() / ch as f32;
                        peak = peak.max(s.abs());
                        mono.push(s);
                    }
                    level.store((peak * 1000.0) as u32, Ordering::Relaxed);
                    if muted.load(Ordering::Relaxed) {
                        return;
                    }
                    let out = rs.push(&mono);
                    if !out.is_empty() {
                        let _ = atx.send(out);
                    }
                },
                err,
                None,
            )?
        }};
    }
    let stream = match fmt {
        cpal::SampleFormat::F32 => build!(f32, |x: f32| x),
        cpal::SampleFormat::I16 => build!(i16, |x: i16| x as f32 / 32768.0),
        cpal::SampleFormat::U16 => build!(u16, |x: u16| (x as f32 - 32768.0) / 32768.0),
        cpal::SampleFormat::I32 => build!(i32, |x: i32| x as f32 / 2147483648.0),
        f => return Err(anyhow!("microphone sample format {f:?} not supported")),
    };
    stream.play()?;
    Ok(stream)
}

/// Linear resampler to 16-bit PCM.
pub struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(from: f64, to: f64) -> Self {
        Resampler { step: from / to, pos: 0.0, prev: 0.0 }
    }
    pub fn push(&mut self, input: &[f32]) -> Vec<i16> {
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 2);
        // pos is measured from `prev` (index -1) .. input
        while self.pos < input.len() as f64 {
            let i = self.pos.floor() as isize;
            let frac = (self.pos - i as f64) as f32;
            let a = if i == 0 { self.prev } else { input[(i - 1) as usize] };
            let b = input[i as usize];
            let s = a + (b - a) * frac;
            out.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
            self.pos += self.step;
        }
        self.pos -= input.len() as f64;
        if let Some(l) = input.last() {
            self.prev = *l;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_confidence() {
        let (t, c) = parse_final(r#"{"result":[{"conf":0.4,"word":"lisa"},{"conf":0.6,"word":"one"}],"text":"lisa one"}"#);
        assert_eq!(t, "lisa one");
        assert!((c - 0.5).abs() < 1e-6);
        assert_eq!(parse_final(r#"{"text":"open firefox"}"#).1, 1.0);
    }

    #[test]
    fn resamples_48k_to_16k() {
        let mut r = Resampler::new(48000.0, 16000.0);
        let input = vec![0.5f32; 4800];
        let out = r.push(&input);
        assert!((out.len() as i32 - 1600).abs() <= 1, "{}", out.len());
        assert!(out[10] > 16000);
    }
}
