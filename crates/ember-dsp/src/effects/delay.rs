//! "Ember Echo": tempo-synced stereo / ping-pong delay with filtered feedback.

use crate::filter::{Biquad, BiquadKind};

const MAX_SECONDS: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DelaySync {
    Quarter,
    DottedEighth,
    Eighth,
    EighthTriplet,
    Sixteenth,
    /// Use `time_ms`.
    Free,
}

impl DelaySync {
    pub const ALL: [DelaySync; 6] = [
        DelaySync::Quarter,
        DelaySync::DottedEighth,
        DelaySync::Eighth,
        DelaySync::EighthTriplet,
        DelaySync::Sixteenth,
        DelaySync::Free,
    ];
    pub fn name(self) -> &'static str {
        match self {
            DelaySync::Quarter => "1/4",
            DelaySync::DottedEighth => "1/8.",
            DelaySync::Eighth => "1/8",
            DelaySync::EighthTriplet => "1/8T",
            DelaySync::Sixteenth => "1/16",
            DelaySync::Free => "ms",
        }
    }
    /// Length in quarter notes.
    fn beats(self) -> Option<f32> {
        match self {
            DelaySync::Quarter => Some(1.0),
            DelaySync::DottedEighth => Some(0.75),
            DelaySync::Eighth => Some(0.5),
            DelaySync::EighthTriplet => Some(1.0 / 3.0),
            DelaySync::Sixteenth => Some(0.25),
            DelaySync::Free => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DelayParams {
    pub sync: DelaySync,
    pub time_ms: f32,
    pub feedback: f32,
    pub ping_pong: bool,
    /// Hz, lowpass in the feedback path
    pub high_cut: f32,
    /// Hz, highpass in the feedback path
    pub low_cut: f32,
    pub mix: f32,
}

impl Default for DelayParams {
    fn default() -> Self {
        Self {
            sync: DelaySync::DottedEighth,
            time_ms: 300.0,
            feedback: 0.35,
            ping_pong: true,
            high_cut: 6000.0,
            low_cut: 200.0,
            mix: 0.2,
        }
    }
}

pub struct Delay {
    sr: f32,
    buf: [Vec<f32>; 2],
    idx: usize,
    cur_delay: f32,
    lp: [Biquad; 2],
    hp: [Biquad; 2],
    last_cuts: (f32, f32),
}

impl Delay {
    pub fn new(sr: f32) -> Self {
        let n = (MAX_SECONDS * sr) as usize + 2;
        Self {
            sr,
            buf: [vec![0.0; n], vec![0.0; n]],
            idx: 0,
            cur_delay: 0.0,
            lp: [Biquad::new(); 2],
            hp: [Biquad::new(); 2],
            last_cuts: (-1.0, -1.0),
        }
    }

    pub fn delay_samples(p: &DelayParams, bpm: f32, sr: f32) -> f32 {
        let secs = match p.sync.beats() {
            Some(b) => b * 60.0 / bpm.max(20.0),
            None => p.time_ms * 0.001,
        };
        (secs * sr).clamp(1.0, MAX_SECONDS * sr - 2.0)
    }

    #[inline]
    fn read(buf: &[f32], idx: usize, delay: f32) -> f32 {
        let n = buf.len();
        let pos = idx as f32 - delay + n as f32;
        let i = pos as usize;
        let t = pos - i as f32;
        let a = buf[i % n];
        let b = buf[(i + 1) % n];
        a + (b - a) * t
    }

    pub fn process(&mut self, p: &DelayParams, bpm: f32, l: &mut [f32], r: &mut [f32]) {
        if self.last_cuts != (p.high_cut, p.low_cut) {
            for ch in 0..2 {
                self.lp[ch].set(BiquadKind::LowPass, self.sr, p.high_cut, 0.707, 0.0);
                self.hp[ch].set(BiquadKind::HighPass, self.sr, p.low_cut, 0.707, 0.0);
            }
            self.last_cuts = (p.high_cut, p.low_cut);
        }
        let target = Self::delay_samples(p, bpm, self.sr);
        if self.cur_delay <= 0.0 {
            self.cur_delay = target;
        }
        let fb = p.feedback.clamp(0.0, 0.95);
        let wet = p.mix.clamp(0.0, 1.0);
        let n = self.buf[0].len();
        for i in 0..l.len() {
            // Glide delay time to avoid clicks when tempo/time changes.
            self.cur_delay += (target - self.cur_delay) * 0.0005;
            let dl = Self::read(&self.buf[0], self.idx, self.cur_delay);
            let dr = Self::read(&self.buf[1], self.idx, self.cur_delay);
            let fl = self.hp[0].process(self.lp[0].process(dl));
            let fr = self.hp[1].process(self.lp[1].process(dr));
            let (in_l, in_r) = if p.ping_pong {
                // Mono input enters left, then bounces between sides.
                ((l[i] + r[i]) * 0.5 + fr * fb, fl * fb)
            } else {
                (l[i] + fl * fb, r[i] + fr * fb)
            };
            self.buf[0][self.idx] = crate::util::undenorm(in_l);
            self.buf[1][self.idx] = crate::util::undenorm(in_r);
            self.idx = (self.idx + 1) % n;
            l[i] += dl * wet;
            r[i] += dr * wet;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_arrives_on_time() {
        let sr = 48000.0;
        let p = DelayParams { sync: DelaySync::Quarter, ping_pong: false, mix: 1.0, low_cut: 10.0, high_cut: 20000.0, ..Default::default() };
        let mut d = Delay::new(sr);
        let mut l = vec![0.0; 30000];
        let mut r = vec![0.0; 30000];
        l[0] = 1.0;
        d.process(&p, 120.0, &mut l, &mut r);
        // quarter at 120 bpm = 0.5 s = 24000 samples
        let peak_at = (1..30000).max_by(|&a, &b| l[a].abs().partial_cmp(&l[b].abs()).unwrap()).unwrap();
        assert!((peak_at as i64 - 24000).abs() < 4, "peak at {peak_at}");
    }
}
