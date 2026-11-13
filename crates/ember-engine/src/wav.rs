//! WAV read/write (via `hound`).

use std::path::Path;

use ember_dsp::sample::SampleData;

pub fn read_wav(path: &Path) -> Result<SampleData, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let channels = spec.channels as usize;
    if channels == 0 {
        return Err("wav has no channels".into());
    }
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>().map_err(|e| e.to_string())?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>().map_err(|e| e.to_string())?
        }
    };
    // Keep mono/stereo; fold >2 channels down to stereo.
    let (out_ch, data) = if channels <= 2 {
        (channels, raw)
    } else {
        let frames = raw.len() / channels;
        let mut d = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            d.push(raw[f * channels]);
            d.push(raw[f * channels + 1]);
        }
        (2, d)
    };
    Ok(SampleData { channels: out_ch, sample_rate: spec.sample_rate as f32, data })
}

/// Write stereo 24-bit PCM (plays everywhere, including phones).
pub fn write_wav(path: &Path, l: &[f32], r: &[f32], sample_rate: u32) -> Result<(), String> {
    let spec = hound::WavSpec { channels: 2, sample_rate, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    let max = ((1 << 23) - 1) as f32;
    for i in 0..l.len().min(r.len()) {
        for x in [l[i], r[i]] {
            w.write_sample((x.clamp(-1.0, 1.0) * max) as i32).map_err(|e| e.to_string())?;
        }
    }
    w.finalize().map_err(|e| e.to_string())
}
