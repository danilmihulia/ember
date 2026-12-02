//! Audio file reading (WAV via `hound`; MP3, FLAC, OGG Vorbis, AIFF via
//! `symphonia`) and WAV writing.

use std::path::Path;

use ember_dsp::sample::SampleData;

/// File extensions [`read_audio`] understands (lower case).
pub const AUDIO_EXTENSIONS: [&str; 8] = ["wav", "wave", "mp3", "flac", "ogg", "oga", "aif", "aiff"];

/// True if the file name looks like something [`read_audio`] can open.
pub fn is_audio_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Read any supported audio file (see [`AUDIO_EXTENSIONS`]) as mono or stereo.
pub fn read_audio(path: &Path) -> Result<SampleData, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "wav" || ext == "wave" {
        // hound is exact for every PCM WAV; fall back for odd encodings.
        return read_wav(path).or_else(|e| decode(path, &ext).map_err(|_| e));
    }
    decode(path, &ext)
}

/// Decode with symphonia (compressed and other formats).
fn decode(path: &Path, ext: &str) -> Result<SampleData, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let name = path.display().to_string();
    let file = std::fs::File::open(path).map_err(|e| format!("{name}: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("{name}: not a supported audio file ({e})"))?;
    let mut format = probed.format;
    let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or(format!("{name}: no audio in the file"))?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| format!("{name}: {e}"))?;
    let mut rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut channels = 0usize;
    let mut out: Vec<f32> = vec![];
    let mut buf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(format!("{name}: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // A damaged frame: skip it, keep the rest.
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(format!("{name}: {e}")),
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count();
        if channels == 0 {
            channels = ch;
            rate = spec.rate;
        }
        if ch != channels {
            continue;
        }
        let need = decoded.capacity() as u64;
        if buf.as_ref().is_none_or(|b| (b.capacity() as u64) < need * ch as u64) {
            buf = Some(SampleBuffer::new(need, spec));
        }
        let b = buf.as_mut().unwrap();
        b.copy_interleaved_ref(decoded);
        let s = b.samples();
        if ch <= 2 {
            out.extend_from_slice(s);
        } else {
            for f in s.chunks_exact(ch) {
                out.push(f[0]);
                out.push(f[1]);
            }
        }
    }
    if channels == 0 || out.is_empty() || rate == 0 {
        return Err(format!("{name}: no audio decoded"));
    }
    Ok(SampleData { channels: channels.min(2), sample_rate: rate as f32, data: out })
}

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
