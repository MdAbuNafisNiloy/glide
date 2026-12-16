//! Tiny synthesized sound cues (earcons) generated purely in Rust PCM.
//! Zero audio asset files, <10 ms latency, and never trips the TTS speaking
//! flag so the microphone stays responsive.

use std::collections::VecDeque;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Earcon {
    /// Soft rising two-tone blip: Glide heard you / listening active.
    Wake,
    /// Subtle crisp confirmation: task completed.
    Done,
    /// Warm double ping: safety review card needs your OK.
    NeedOk,
    /// Gentle bell chime: timer / reminder / proactive watcher alert.
    Alert,
}

const RATE: u32 = 24_000;

/// Synthesize mono i16 PCM samples for one earcon.
pub fn synthesize(kind: Earcon) -> Vec<i16> {
    match kind {
        Earcon::Wake => concat(&[tone(587.3, 42, 0.14), tone(880.0, 55, 0.16)]),
        Earcon::Done => concat(&[tone(659.3, 38, 0.12), tone(987.8, 65, 0.14)]),
        Earcon::NeedOk => concat(&[tone(523.3, 55, 0.15), silence(25), tone(659.3, 70, 0.16)]),
        Earcon::Alert => concat(&[tone(784.0, 70, 0.17), silence(30), tone(1046.5, 110, 0.18)]),
    }
}

fn silence(ms: u32) -> Vec<i16> {
    vec![0i16; (RATE * ms / 1000) as usize]
}

fn tone(freq: f32, ms: u32, amp: f32) -> Vec<i16> {
    let n = (RATE * ms / 1000) as usize;
    let fade = (n / 5).max(1);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f32 / RATE as f32;
        let env = if i < fade {
            i as f32 / fade as f32
        } else if i + fade > n {
            (n - i) as f32 / fade as f32
        } else {
            1.0
        };
        // soft sine with a tiny 2nd harmonic for warmth
        let s = (std::f32::consts::TAU * freq * t).sin() * 0.85
            + (std::f32::consts::TAU * freq * 2.0 * t).sin() * 0.15;
        out.push((s * env * amp * 32767.0).clamp(-32767.0, 32767.0) as i16);
    }
    out
}

fn concat(parts: &[Vec<i16>]) -> Vec<i16> {
    let total: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(total);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

static TX: OnceLock<Option<Sender<Earcon>>> = OnceLock::new();

/// Play an earcon asynchronously if `enabled` is true. Never blocks and never fails.
pub fn play(kind: Earcon, enabled: bool) {
    if !enabled || std::env::var_os("GLIDE_TEST_TTS").is_some() {
        return;
    }
    let tx = TX.get_or_init(start_player);
    if let Some(tx) = tx {
        let _ = tx.send(kind);
    }
}

fn start_player() -> Option<Sender<Earcon>> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let (tx, rx) = channel::<Earcon>();
    let (ok_tx, ok_rx) = channel::<bool>();
    std::thread::Builder::new()
        .name("earcon".into())
        .spawn(move || {
            let queue = Arc::new(Mutex::new(VecDeque::<i16>::new()));
            let Some(dev) = cpal::default_host().default_output_device() else {
                let _ = ok_tx.send(false);
                return;
            };
            let Ok(cfg) = dev.default_output_config() else {
                let _ = ok_tx.send(false);
                return;
            };
            let ch = cfg.channels() as usize;
            let out_rate = cfg.sample_rate() as f64;
            let fmt = cfg.sample_format();
            let scfg: cpal::StreamConfig = cfg.into();
            let step = RATE as f64 / out_rate;
            let mut pos = 0f64;
            let q2 = queue.clone();
            let mut next = move |q: &mut VecDeque<i16>| -> Option<f32> {
                if q.len() < 2 {
                    return None;
                }
                let a = q[0] as f32 / 32768.0;
                let b = q[1] as f32 / 32768.0;
                let s = a + (b - a) * pos as f32;
                pos += step;
                while pos >= 1.0 {
                    pos -= 1.0;
                    q.pop_front();
                    if q.len() < 2 {
                        break;
                    }
                }
                Some(s)
            };
            macro_rules! build {
                ($t:ty, $conv:expr) => {
                    dev.build_output_stream(
                        scfg.clone(),
                        move |data: &mut [$t], _| {
                            let conv = $conv;
                            let mut qq = q2.lock().unwrap();
                            for frame in data.chunks_mut(ch) {
                                let v = conv(next(&mut qq).unwrap_or(0.0));
                                for x in frame.iter_mut() {
                                    *x = v;
                                }
                            }
                        },
                        |_| {},
                        None,
                    )
                };
            }
            let stream = match fmt {
                cpal::SampleFormat::F32 => build!(f32, |x: f32| x),
                cpal::SampleFormat::I16 => build!(i16, |x: f32| (x * 32767.0) as i16),
                cpal::SampleFormat::U16 => build!(u16, |x: f32| (x * 32767.0 + 32768.0) as u16),
                cpal::SampleFormat::I32 => build!(i32, |x: f32| (x * 2147483647.0) as i32),
                _ => {
                    let _ = ok_tx.send(false);
                    return;
                }
            };
            let Ok(stream) = stream else {
                let _ = ok_tx.send(false);
                return;
            };
            if stream.play().is_err() {
                let _ = ok_tx.send(false);
                return;
            }
            let _ = ok_tx.send(true);
            for kind in rx {
                let samples = synthesize(kind);
                let mut q = queue.lock().unwrap();
                if q.len() < RATE as usize {
                    q.extend(samples);
                }
            }
            drop(stream);
        })
        .ok()?;
    if ok_rx.recv().unwrap_or(false) {
        Some(tx)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_non_empty_earcons() {
        for e in [Earcon::Wake, Earcon::Done, Earcon::NeedOk, Earcon::Alert] {
            let s = synthesize(e);
            assert!(s.len() > 1000 && s.len() < 10_000, "{e:?} len={}", s.len());
            assert!(s.iter().any(|&v| v.abs() > 500));
        }
    }
}
