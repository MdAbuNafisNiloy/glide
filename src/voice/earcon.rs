//! Tiny synthesized sound cues (earcons) generated purely in Rust PCM.
//! Zero audio asset files, <10 ms latency, and routed through the single shared
//! TTS audio mixer so it NEVER opens a competing second ALSA/cpal stream.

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

pub const RATE: u32 = 24_000;

/// Synthesize mono i16 PCM samples at 24 kHz for one earcon.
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

/// Play an earcon asynchronously through the single shared audio output.
/// Never opens a second audio device and never flips TTS `speaking`.
pub fn play(kind: Earcon, enabled: bool) {
    if !enabled || std::env::var_os("GLIDE_TEST_TTS").is_some() {
        return;
    }
    crate::voice::tts::play_chime(synthesize(kind), RATE);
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
