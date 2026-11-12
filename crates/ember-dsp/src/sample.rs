//! In-memory audio sample (mono or stereo, interleaved f32).

#[derive(Clone, Debug, Default)]
pub struct SampleData {
    pub channels: usize,
    pub sample_rate: f32,
    /// Interleaved frames.
    pub data: Vec<f32>,
}

impl SampleData {
    pub fn mono(sample_rate: f32, data: Vec<f32>) -> Self {
        Self { channels: 1, sample_rate, data }
    }

    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.data.len() / self.channels
        }
    }

    /// Linear-interpolated stereo read at fractional frame position.
    #[inline]
    pub fn read(&self, pos: f64) -> (f32, f32) {
        let frames = self.frames();
        if frames == 0 || pos < 0.0 {
            return (0.0, 0.0);
        }
        let i = pos as usize;
        if i + 1 >= frames {
            return (0.0, 0.0);
        }
        let t = (pos - i as f64) as f32;
        let c = self.channels;
        if c == 1 {
            let a = self.data[i];
            let b = self.data[i + 1];
            let v = a + (b - a) * t;
            (v, v)
        } else {
            let al = self.data[i * c];
            let ar = self.data[i * c + 1];
            let bl = self.data[(i + 1) * c];
            let br = self.data[(i + 1) * c + 1];
            (al + (bl - al) * t, ar + (br - ar) * t)
        }
    }

    pub fn peak(&self) -> f32 {
        self.data.iter().fold(0.0, |a, &b| a.max(b.abs()))
    }

    pub fn normalize(&mut self, target: f32) {
        let p = self.peak();
        if p > 0.0 {
            let g = target / p;
            self.data.iter_mut().for_each(|x| *x *= g);
        }
    }
}
