//! Tiny logger: writes to nuvra.log in the data dir (keys redacted) and keeps
//! the last lines in memory for the UI.

use std::io::Write;
use std::sync::Mutex;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);
static VERBOSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn init(verbose: bool) {
    VERBOSE.store(verbose, std::sync::atomic::Ordering::Relaxed);
    let dir = crate::config::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("nuvra.log");
    // keep the log small: start fresh when it passes 2 MB
    if std::fs::metadata(&p).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&p, dir.join("nuvra.log.old"));
    }
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        *FILE.lock().unwrap() = Some(f);
    }
}

fn write(level: &str, msg: &str) {
    let msg = crate::keys::redact(msg);
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let line = format!("{secs} {level} {msg}");
    if VERBOSE.load(std::sync::atomic::Ordering::Relaxed) {
        eprintln!("{line}");
    }
    if let Some(f) = FILE.lock().unwrap().as_mut() {
        let _ = writeln!(f, "{line}");
    }
    let mut l = LINES.lock().unwrap();
    l.push(line);
    if l.len() > 400 {
        let n = l.len() - 400;
        l.drain(0..n);
    }
}

pub fn info(msg: &str) {
    write("INFO", msg)
}
pub fn warn(msg: &str) {
    write("WARN", msg)
}
pub fn error(msg: &str) {
    write("ERROR", msg)
}
pub fn recent(n: usize) -> Vec<String> {
    let l = LINES.lock().unwrap();
    l.iter().rev().take(n).rev().cloned().collect()
}
