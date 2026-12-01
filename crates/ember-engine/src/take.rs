//! Pure helpers for audio recording: where a captured take lands on the timeline.

/// Did the transport jump back (loop wrap) between two capture chunks?
/// `expected` = where the next chunk should start if playback ran straight on.
/// Small jitter (latency estimate changes) is tolerated.
pub fn is_wrap(expected: f64, chunk_tick: f64, chunk_frames: u32, ticks_per_frame: f64) -> bool {
    chunk_tick + 1.0 < expected - 2.0 * chunk_frames as f64 * ticks_per_frame
}

/// Place a take that starts at `tick` (latency-corrected, may be fractional or
/// negative) and is `frames` long. Returns (start tick, file offset seconds,
/// length ticks). A take recorded inside a loop is cut at `loop_end`.
pub fn place(tick: f64, frames: usize, sr: f64, tps: f64, loop_end: Option<u32>) -> (u32, f64, u32) {
    let (start, offset) = if tick < 0.0 {
        (0u32, -tick / tps)
    } else {
        let s = tick.ceil();
        (s as u32, (s - tick) / tps)
    };
    let secs = frames as f64 / sr;
    let mut len = (((secs - offset) * tps).floor().max(1.0)) as u32;
    if let Some(e) = loop_end {
        if e > start {
            len = len.min(e - start);
        }
    }
    (start, offset.max(0.0), len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_takes_with_latency_and_loops() {
        let tps = 192.0; // 120 bpm
        // Latency-corrected start 10.25 ticks: clip at 11, file skips 0.75 tick.
        let (s, off, len) = place(10.25, 48000, 48000.0, tps, None);
        assert_eq!(s, 11);
        assert!((off - 0.75 / tps).abs() < 1e-9);
        assert_eq!(len, 191);
        // Recording started right at 0: the latency makes it negative -> trimmed.
        let (s, off, _) = place(-3.84, 48000, 48000.0, tps, None);
        assert_eq!(s, 0);
        assert!((off - 0.02).abs() < 1e-9, "20 ms skipped: {off}");
        // Loop take ends at the loop end.
        let (s, _, len) = place(384.0, 48000 * 3, 48000.0, tps, Some(768));
        assert_eq!((s, len), (384, 384));
    }

    #[test]
    fn wrap_detection_ignores_jitter() {
        let tpf = 192.0 / 48000.0;
        assert!(!is_wrap(100.0, 100.0, 256, tpf));
        assert!(!is_wrap(100.0, 99.5, 256, tpf)); // latency estimate moved slightly
        assert!(is_wrap(768.0, 384.2, 256, tpf)); // jumped back to the loop start
    }
}
