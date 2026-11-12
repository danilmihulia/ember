//! "Ember 808": mono sub bass with pitch punch, drive and glide.
//! The core instrument of trap and modern rap.

use crate::filter::Svf;
use crate::util::{db_to_gain, key_to_hz, time_coef, TAU};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Bass808Params {
    /// Fine tune in semitones.
    pub tune: f32,
    /// Start pitch offset of the punch, semitones above the note.
    pub punch_semis: f32,
    /// Punch pitch envelope time, ms.
    pub punch_ms: f32,
    /// Amp decay to -80 dB, ms (while held).
    pub decay: f32,
    /// Release after note-off, ms.
    pub release: f32,
    /// 0..1 saturation amount.
    pub drive: f32,
    /// Post-drive lowpass, Hz.
    pub tone: f32,
    /// Glide time, ms.
    pub glide: f32,
    /// Glide on overlapping notes even without slide flag.
    pub legato_glide: bool,
    pub gain_db: f32,
}

impl Default for Bass808Params {
    fn default() -> Self {
        Self {
            tune: 0.0,
            punch_semis: 12.0,
            punch_ms: 35.0,
            decay: 1600.0,
            release: 60.0,
            drive: 0.35,
            tone: 3500.0,
            glide: 70.0,
            legato_glide: true,
            gain_db: -3.0,
        }
    }
}

pub struct Bass808 {
    sr: f32,
    phase: f32,
    pitch: f32,
    target: f32,
    key: u8,
    held: bool,
    amp: f32,
    releasing: bool,
    punch: f32,
    vel: f32,
    tone: Svf,
    click: f32,
}

impl Bass808 {
    pub fn new(sr: f32) -> Self {
        Self {
            sr,
            phase: 0.0,
            pitch: 36.0,
            target: 36.0,
            key: 0,
            held: false,
            amp: 0.0,
            releasing: false,
            punch: 0.0,
            vel: 1.0,
            tone: Svf::default(),
            click: 0.0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.amp > 1e-4
    }

    pub fn note_on(&mut self, p: &Bass808Params, key: u8, vel: f32, slide: bool) {
        let sounding = self.is_active() && !self.releasing;
        let glide = sounding && (slide || (p.legato_glide && self.held));
        self.key = key;
        self.held = true;
        self.target = key as f32;
        self.vel = vel;
        if glide {
            // Keep amp and phase: smooth legato slide.
            return;
        }
        self.pitch = key as f32;
        self.punch = 1.0;
        self.releasing = false;
        if !self.is_active() {
            self.phase = 0.0;
        }
        self.amp = 1.0;
        self.click = 1.0;
    }

    pub fn note_off(&mut self, key: u8) {
        if self.held && self.key == key {
            self.held = false;
            self.releasing = true;
        }
    }

    pub fn all_off(&mut self) {
        self.held = false;
        self.releasing = true;
    }

    pub fn panic(&mut self) {
        self.held = false;
        self.amp = 0.0;
    }

    pub fn process(&mut self, p: &Bass808Params, l: &mut [f32], r: &mut [f32]) {
        if !self.is_active() {
            return;
        }
        let sr = self.sr;
        let decay_c = (-9.21 / (p.decay.max(10.0) * 0.001 * sr)).exp();
        let release_c = (-9.21 / (p.release.max(1.0) * 0.001 * sr)).exp();
        let punch_c = time_coef(p.punch_ms.max(1.0), sr);
        let glide_c = time_coef(p.glide, sr);
        let gain = db_to_gain(p.gain_db);
        let drive = 1.0 + p.drive.clamp(0.0, 1.0) * 9.0;
        let drive_norm = 1.0 / drive.tanh();
        self.tone.set(sr, p.tone, 0.1);
        for i in 0..l.len() {
            self.pitch = self.target + (self.pitch - self.target) * glide_c;
            self.punch *= punch_c;
            let key = self.pitch + p.tune + self.punch * p.punch_semis;
            let dt = key_to_hz(key) / sr;
            let mut s = (self.phase * TAU).sin();
            self.phase += dt;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            // Tiny transient so the 808 cuts on small speakers.
            s += self.click * 0.3;
            self.click *= 0.9;
            self.amp *= if self.releasing { release_c } else { decay_c };
            let mut y = (s * drive).tanh() * drive_norm;
            y = self.tone.process(y).low;
            let out = y * self.amp * self.vel * gain;
            l[i] += out;
            r[i] += out;
            if self.amp < 1e-4 {
                self.amp = 0.0;
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glide_moves_pitch_without_retrigger() {
        let sr = 48000.0;
        let p = Bass808Params::default();
        let mut b = Bass808::new(sr);
        b.note_on(&p, 36, 1.0, false);
        let mut l = vec![0.0; 4800];
        let mut r = vec![0.0; 4800];
        b.process(&p, &mut l, &mut r);
        let amp_before = b.amp;
        b.note_on(&p, 43, 1.0, true);
        assert!((b.amp - amp_before).abs() < 1e-6, "slide must not retrigger amp");
        let mut l = vec![0.0; 24000];
        let mut r = vec![0.0; 24000];
        b.process(&p, &mut l, &mut r);
        assert!((b.pitch - 43.0).abs() < 0.5, "pitch {}", b.pitch);
    }
}
