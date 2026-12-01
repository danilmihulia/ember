//! Ember Glitch: a 16-step pattern locked to the song grid that plays with
//! time and volume — stutter, repeat, reverse, half-speed, tape stop, gate.
//!
//! The input is written into a ring buffer; every step reads it back from a
//! position in the past that depends on the step's mode (nothing ever reads the
//! future, so there is no latency). Step changes are cross-faded and volumes
//! smoothed, so it never clicks.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StepMode {
    /// Plays normally.
    #[default]
    Thru,
    /// Silence.
    Mute,
    /// Repeats the first half of the step (fast stutter).
    Stutter,
    /// Plays the previous step again.
    Repeat,
    /// Plays the previous step backwards.
    Reverse,
    /// Half speed: an octave down, dragging behind.
    Slow,
    /// Slows to a stop like a turntable switched off.
    TapeStop,
    /// The previous step at double speed, twice (an octave up).
    Double,
}

impl StepMode {
    pub const ALL: [StepMode; 8] = [StepMode::Thru, StepMode::Mute, StepMode::Stutter, StepMode::Repeat, StepMode::Reverse, StepMode::Slow, StepMode::TapeStop, StepMode::Double];
    pub fn name(self) -> &'static str {
        match self {
            StepMode::Thru => "Thru",
            StepMode::Mute => "Mute",
            StepMode::Stutter => "Stutter",
            StepMode::Repeat => "Repeat",
            StepMode::Reverse => "Reverse",
            StepMode::Slow => "Half speed",
            StepMode::TapeStop => "Tape stop",
            StepMode::Double => "Double speed",
        }
    }
    /// Short label for the step grid.
    pub fn short(self) -> &'static str {
        match self {
            StepMode::Thru => "",
            StepMode::Mute => "×",
            StepMode::Stutter => "St",
            StepMode::Repeat => "Rp",
            StepMode::Reverse => "Rv",
            StepMode::Slow => "½",
            StepMode::TapeStop => "Ts",
            StepMode::Double => "2×",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GlitchStep {
    pub mode: StepMode,
    /// 0..1
    pub vol: f32,
}

impl Default for GlitchStep {
    fn default() -> Self {
        Self { mode: StepMode::Thru, vol: 1.0 }
    }
}

pub const STEPS: usize = 16;

/// Step lengths in beats, with labels.
pub const GRIDS: [(f32, &str); 3] = [(0.125, "1/32"), (0.25, "1/16"), (0.5, "1/8")];

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GlitchParams {
    pub steps: [GlitchStep; STEPS],
    /// Step length in beats (0.25 = 1/16: the 16 steps make one bar).
    pub grid: f32,
    /// 0 = dry, 1 = only the effect.
    pub mix: f32,
    /// Cross-fade / volume smoothing, ms.
    pub smooth: f32,
}

impl Default for GlitchParams {
    fn default() -> Self {
        Self { steps: [GlitchStep::default(); STEPS], grid: 0.25, mix: 1.0, smooth: 3.0 }
    }
}

/// Ready-made patterns.
pub fn patterns() -> Vec<(&'static str, GlitchParams)> {
    use StepMode::*;
    let make = |modes: [StepMode; STEPS], vols: Option<[f32; STEPS]>, grid: f32| {
        let mut p = GlitchParams { grid, ..Default::default() };
        for i in 0..STEPS {
            p.steps[i] = GlitchStep { mode: modes[i], vol: vols.map_or(1.0, |v| v[i]) };
        }
        p
    };
    let t = Thru;
    vec![
        ("Clear", GlitchParams::default()),
        ("Trance gate", make([t; STEPS], Some([1.0, 0.0, 0.8, 0.0, 1.0, 0.0, 0.8, 0.3, 1.0, 0.0, 0.8, 0.0, 1.0, 0.3, 0.8, 0.0]), 0.25)),
        ("Stutter end", make([t, t, t, t, t, t, t, t, t, t, t, t, Stutter, Stutter, Stutter, Stutter], None, 0.25)),
        ("Half-time drag", make([Slow; STEPS], None, 0.5)),
        ("Tape stop", make([t, t, t, t, t, t, t, t, t, t, t, t, TapeStop, TapeStop, Mute, Mute], None, 0.25)),
        ("Reverse fill", make([t, t, t, t, t, t, t, t, t, t, t, t, t, Reverse, Reverse, Reverse], None, 0.25)),
        ("Chopped", make([t, Repeat, t, Mute, t, Repeat, Stutter, t, t, Mute, Repeat, t, Double, Double, Reverse, t], None, 0.25)),
        ("Glitch roll", make([t, t, Stutter, Stutter, t, t, Double, Double, t, Stutter, Stutter, Stutter, Double, Double, Double, Double], None, 0.125)),
    ]
}

/// A random but musical pattern (seeded, so the same seed gives the same pattern).
pub fn random_pattern(seed: u32, grid: f32) -> GlitchParams {
    let mut rng = crate::util::Rng::new(seed.wrapping_mul(2654435761).max(1));
    let mut p = GlitchParams { grid, ..Default::default() };
    for (i, s) in p.steps.iter_mut().enumerate() {
        let r = (rng.next_f32() + 1.0) * 0.5;
        // Downbeats mostly stay clean; the end of the bar gets busier.
        let busy = if i % 4 == 0 { 0.15 } else if i >= 12 { 0.7 } else { 0.4 };
        s.mode = if r > busy {
            StepMode::Thru
        } else {
            let k = ((rng.next_f32() + 1.0) * 0.5 * 7.0) as usize;
            [StepMode::Mute, StepMode::Stutter, StepMode::Repeat, StepMode::Reverse, StepMode::Slow, StepMode::Double, StepMode::Stutter][k.min(6)]
        };
    }
    p
}

const BUF_SECS: f32 = 4.0;

pub struct Glitch {
    sr: f32,
    buf: [Vec<f32>; 2],
    w: usize,
    /// Smoothed step volume.
    vol: f32,
    /// Read position (delay) of the last sample and how fast it was changing.
    last_d: f64,
    last_rate: f64,
    /// After a jump in the read position: the old reader keeps going while it fades out.
    ghost: f64,
    ghost_rate: f64,
    fade_left: usize,
    fade_len: usize,
    running: bool,
}

impl Glitch {
    pub fn new(sr: f32) -> Self {
        let n = (sr * BUF_SECS) as usize;
        Self { sr, buf: [vec![0.0; n], vec![0.0; n]], w: 0, vol: 1.0, last_d: 0.0, last_rate: 0.0, ghost: 0.0, ghost_rate: 0.0, fade_left: 0, fade_len: 1, running: false }
    }

    /// Delay (samples back from "now") that `mode` reads at `t` samples into a step of `len` samples.
    #[inline]
    fn delay(mode: StepMode, t: f64, len: f64) -> f64 {
        match mode {
            StepMode::Thru | StepMode::Mute => 0.0,
            StepMode::Stutter => {
                let s = len * 0.5;
                t - (t % s)
            }
            StepMode::Repeat => len,
            StepMode::Reverse => 2.0 * t,
            StepMode::Slow => t * 0.5,
            StepMode::TapeStop => t * t / (2.0 * len),
            StepMode::Double => t + len - 2.0 * (t % (len * 0.5)),
        }
    }

    /// How fast the delay grows per sample inside a step (1 − playback speed).
    #[inline]
    fn rate(mode: StepMode, t: f64, len: f64) -> f64 {
        match mode {
            StepMode::Thru | StepMode::Mute | StepMode::Stutter | StepMode::Repeat => 0.0,
            StepMode::Reverse => 2.0,
            StepMode::Slow => 0.5,
            StepMode::TapeStop => t / len,
            StepMode::Double => -1.0,
        }
    }

    #[inline]
    fn gain(mode: StepMode, t: f64, len: f64) -> f32 {
        match mode {
            StepMode::Mute => 0.0,
            StepMode::TapeStop => (1.0 - t / len).max(0.0).sqrt() as f32,
            _ => 1.0,
        }
    }

    /// Read `d` samples back from the newest sample (linear interpolation).
    #[inline]
    fn read(&self, c: usize, d: f64) -> f32 {
        let n = self.buf[c].len();
        let d = d.clamp(0.0, (n - 2) as f64);
        let i = d as usize;
        let f = (d - i as f64) as f32;
        // Newest sample is at w-1.
        let a = self.buf[c][(self.w + n - 1 - i) % n];
        let b = self.buf[c][(self.w + n - 2 - i) % n];
        a + (b - a) * f
    }

    /// `pos_beats`: song position of the first sample (None = stopped: pass through).
    /// `loop_beats`: (start, end) where the transport wraps.
    pub fn process(&mut self, p: &GlitchParams, bpm: f32, pos_beats: Option<f64>, loop_beats: Option<(f64, f64)>, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let Some(mut beats) = pos_beats else {
            // Keep recording so a restart has history; output untouched.
            for i in 0..n {
                self.push(l[i], r[i]);
            }
            self.running = false;
            self.vol = 1.0;
            self.last_d = 0.0;
            self.last_rate = 0.0;
            self.fade_left = 0;
            return;
        };
        let spb = 60.0 / bpm.max(1.0) as f64 * self.sr as f64; // samples per beat
        let grid = (p.grid as f64).clamp(0.0625, 1.0);
        let len = grid * spb;
        let max_d = (self.buf[0].len() - 2) as f64;
        let beat_per_sample = 1.0 / spb;
        let fade = ((p.smooth.max(0.5) * 0.001 * self.sr) as usize).max(1);
        let vol_coef = crate::util::time_coef(p.smooth.max(0.5), self.sr);
        let mix = p.mix.clamp(0.0, 1.0);
        for i in 0..n {
            if let Some((ls, le)) = loop_beats {
                if beats >= le && le > ls {
                    beats = ls + (beats - le);
                }
            }
            self.push(l[i], r[i]);
            let k = (beats / grid).floor() as i64;
            let t = (beats - k as f64 * grid) * spb;
            let step = p.steps[k.rem_euclid(STEPS as i64) as usize];
            let d = Self::delay(step.mode, t, len).min(max_d);
            let rate = Self::rate(step.mode, t, len);
            // A jump in where we read (new step, stutter restart…): cross-fade
            // from the old reader carrying on as it was.
            let expected = self.last_d + self.last_rate;
            if self.running && (d - expected).abs() > 1.5 {
                self.ghost = expected;
                self.ghost_rate = self.last_rate;
                self.fade_left = fade;
                self.fade_len = fade;
            }
            self.running = true;
            self.last_d = d;
            self.last_rate = rate;
            let target = step.vol.clamp(0.0, 1.0) * Self::gain(step.mode, t, len);
            self.vol = target + (self.vol - target) * vol_coef;
            let (mut wl, mut wr) = (self.read(0, d), self.read(1, d));
            if self.fade_left > 0 {
                let g = self.ghost.clamp(0.0, max_d);
                let x = 1.0 - self.fade_left as f32 / self.fade_len as f32;
                wl = self.read(0, g) * (1.0 - x) + wl * x;
                wr = self.read(1, g) * (1.0 - x) + wr * x;
                self.ghost += self.ghost_rate;
                self.fade_left -= 1;
            }
            l[i] = l[i] * (1.0 - mix) + wl * self.vol * mix;
            r[i] = r[i] * (1.0 - mix) + wr * self.vol * mix;
            beats += beat_per_sample;
        }
    }

    #[inline]
    fn push(&mut self, l: f32, r: f32) {
        let n = self.buf[0].len();
        self.buf[0][self.w] = l;
        self.buf[1][self.w] = r;
        self.w = (self.w + 1) % n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    /// Unique, smooth-ish test signal: a slow chirp, so any sample position is recognisable.
    fn signal(n: usize) -> Vec<f32> {
        (0..n).map(|i| {
            let t = i as f32 / SR;
            0.5 * (std::f32::consts::TAU * (200.0 * t + 40.0 * t * t)).sin()
        }).collect()
    }

    fn run(p: &GlitchParams, x: &[f32], start_beats: f64) -> Vec<f32> {
        let mut g = Glitch::new(SR);
        let mut l = x.to_vec();
        let mut r = x.to_vec();
        let spb = 60.0 / 120.0 * SR as f64;
        let mut pos = start_beats;
        for (a, b) in l.chunks_mut(128).zip(r.chunks_mut(128)) {
            let n = a.len();
            g.process(p, 120.0, Some(pos), None, a, b);
            pos += n as f64 / spb;
        }
        l
    }

    // 120 BPM, 1/16 grid: one step = 0.125 s = 6000 samples.
    const STEP: usize = 6000;

    #[test]
    fn thru_is_transparent() {
        let x = signal(STEP * 20);
        let y = run(&GlitchParams::default(), &x, 0.0);
        assert!(x.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    #[test]
    fn mute_and_volume_follow_the_grid() {
        let mut p = GlitchParams::default();
        p.steps[2].mode = StepMode::Mute;
        p.steps[5].vol = 0.5;
        let x = vec![0.5f32; STEP * 16];
        let y = run(&p, &x, 0.0);
        let mid = |s: usize| y[s * STEP + STEP / 2];
        assert!(mid(2).abs() < 1e-3, "muted step: {}", mid(2));
        assert!((mid(5) - 0.25).abs() < 1e-3, "half volume: {}", mid(5));
        assert!((mid(1) - 0.5).abs() < 1e-3 && (mid(3) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn time_modes_read_the_right_audio() {
        let x = signal(STEP * 16);
        let check = |mode: StepMode, want: &dyn Fn(usize) -> usize| {
            let mut p = GlitchParams::default();
            p.steps[6].mode = mode;
            let y = run(&p, &x, 0.0);
            // Skip the cross-fade at the start of the step.
            for t in [400usize, 1500, 2900, 3500, 5000] {
                let got = y[6 * STEP + t];
                let src = want(t);
                assert!((got - x[src]).abs() < 0.02, "{mode:?} t={t}: {got} vs x[{src}]={}", x[src]);
            }
        };
        let s0 = 6 * STEP;
        check(StepMode::Repeat, &|t| s0 - STEP + t);
        check(StepMode::Reverse, &|t| s0 - t - 1);
        check(StepMode::Stutter, &|t| s0 + t % (STEP / 2));
        check(StepMode::Slow, &|t| s0 + t / 2);
        check(StepMode::Double, &|t| s0 - STEP + 2 * (t % (STEP / 2)));
    }

    #[test]
    fn locks_to_the_song_position() {
        // Starting at beat 1.5 = step 6: a muted step 6 is silent right away.
        let mut p = GlitchParams::default();
        p.steps[6].mode = StepMode::Mute;
        let x = vec![0.5f32; STEP * 3];
        let y = run(&p, &x, 1.5);
        assert!(y[STEP / 2].abs() < 1e-3, "{}", y[STEP / 2]);
        assert!((y[STEP + STEP / 2] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn never_clicks() {
        // A low sine through random patterns: no sample jump bigger than the sine's own slope allows (×4).
        let x: Vec<f32> = (0..STEP * 40).map(|i| 0.8 * (std::f32::consts::TAU * 110.0 * i as f32 / SR).sin()).collect();
        let max_slope = 0.8 * std::f32::consts::TAU * 110.0 / SR * 2.0; // double speed doubles the slope
        for seed in 0..8 {
            let p = random_pattern(seed, 0.25);
            let y = run(&p, &x, 0.0);
            let (wi, worst) = y.windows(2).enumerate().map(|(i, w)| (i, (w[1] - w[0]).abs())).fold((0, 0.0f32), |a, b| if b.1 > a.1 { b } else { a });
            let modes: Vec<_> = p.steps.iter().map(|s| s.mode.short()).collect();
            assert!(worst < max_slope * 4.0, "seed {seed}: jump {worst} at {wi} (step {}, t {}) {modes:?} {:?}", wi / STEP, wi % STEP, &y[wi.saturating_sub(3)..wi + 4]);
        }
        for (name, p) in patterns() {
            let y = run(&p, &x, 0.0);
            let worst = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
            assert!(worst < max_slope * 4.0, "{name}: jump {worst}");
        }
    }

    #[test]
    fn stopped_transport_passes_through() {
        let mut p = GlitchParams::default();
        p.steps = [GlitchStep { mode: StepMode::Mute, vol: 0.0 }; STEPS];
        let mut g = Glitch::new(SR);
        let mut l = vec![0.3f32; 512];
        let mut r = vec![0.3f32; 512];
        g.process(&p, 120.0, None, None, &mut l, &mut r);
        assert!(l.iter().all(|v| (*v - 0.3).abs() < 1e-6));
    }
}
