//! Standard MIDI File (.mid) reading and writing, written from the public
//! SMF 1.0 format description: header chunk, track chunks, variable-length
//! delta times, running status, meta and sysex events.

use crate::project::{Note, PPQ};

/// Notes read from a MIDI file, in Ember ticks (PPQ 96), all tracks and
/// channels merged, sorted by (start, key).
pub struct MidiImport {
    pub notes: Vec<Note>,
    /// First tempo in the file, if any.
    pub bpm: Option<f32>,
    /// Track names found in the file.
    pub names: Vec<String>,
}

fn vlq(out: &mut Vec<u8>, mut v: u32) {
    let mut bytes = [0u8; 5];
    let mut n = 0;
    loop {
        bytes[n] = (v & 0x7f) as u8;
        n += 1;
        v >>= 7;
        if v == 0 {
            break;
        }
    }
    for i in (0..n).rev() {
        out.push(bytes[i] | if i > 0 { 0x80 } else { 0 });
    }
}

/// A one-track (format 0) file with a tempo, a name and the notes on MIDI channel 1.
pub fn write(notes: &[Note], bpm: f32, name: &str) -> Vec<u8> {
    // (tick, order, bytes): note-offs sort before note-ons at the same tick.
    let mut ev: Vec<(u32, u8, [u8; 3])> = vec![];
    for n in notes {
        let vel = (n.vel.clamp(0.0, 1.0) * 127.0).round().clamp(1.0, 127.0) as u8;
        ev.push((n.start, 1, [0x90, n.key.min(127), vel]));
        ev.push((n.start + n.len.max(1), 0, [0x80, n.key.min(127), 0]));
    }
    ev.sort_by_key(|e| (e.0, e.1, e.2[1]));
    let mut trk = vec![];
    // Track name.
    let nm = name.as_bytes();
    trk.extend_from_slice(&[0x00, 0xff, 0x03]);
    vlq(&mut trk, nm.len() as u32);
    trk.extend_from_slice(nm);
    // Tempo (microseconds per quarter note).
    let us = (60_000_000.0 / bpm.max(1.0) as f64).round() as u32;
    trk.extend_from_slice(&[0x00, 0xff, 0x51, 0x03, (us >> 16) as u8, (us >> 8) as u8, us as u8]);
    // 4/4.
    trk.extend_from_slice(&[0x00, 0xff, 0x58, 0x04, 4, 2, 24, 8]);
    let mut last = 0;
    for (t, _, b) in ev {
        vlq(&mut trk, t - last);
        trk.extend_from_slice(&b);
        last = t;
    }
    trk.extend_from_slice(&[0x00, 0xff, 0x2f, 0x00]);

    let mut out = b"MThd".to_vec();
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // format 0
    out.extend_from_slice(&1u16.to_be_bytes()); // one track
    out.extend_from_slice(&(PPQ as u16).to_be_bytes());
    out.extend_from_slice(b"MTrk");
    out.extend_from_slice(&(trk.len() as u32).to_be_bytes());
    out.extend_from_slice(&trk);
    out
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, String> {
        let v = *self.b.get(self.i).ok_or("unexpected end of MIDI data")?;
        self.i += 1;
        Ok(v)
    }
    fn vlq(&mut self) -> Result<u32, String> {
        let mut v = 0u32;
        for _ in 0..4 {
            let b = self.byte()?;
            v = (v << 7) | (b & 0x7f) as u32;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("bad variable-length number".into())
    }
    fn skip(&mut self, n: usize) -> Result<&[u8], String> {
        let s = self.b.get(self.i..self.i + n).ok_or("unexpected end of MIDI data")?;
        self.i += n;
        Ok(s)
    }
}

pub fn read(bytes: &[u8]) -> Result<MidiImport, String> {
    if bytes.len() < 14 || &bytes[0..4] != b"MThd" {
        return Err("not a MIDI file".into());
    }
    let hlen = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let ntrk = u16::from_be_bytes([bytes[10], bytes[11]]);
    let div = u16::from_be_bytes([bytes[12], bytes[13]]);
    if div & 0x8000 != 0 {
        return Err("SMPTE-timed MIDI files are not supported".into());
    }
    let div = div.max(1) as u64;
    let scale = |t: u64| ((t * PPQ as u64 + div / 2) / div) as u32;
    let mut pos = 8 + hlen;
    let mut notes = vec![];
    let mut bpm = None;
    let mut names = vec![];
    for _ in 0..ntrk {
        // Skip unknown chunks until the next track.
        let (body, next) = loop {
            let head = bytes.get(pos..pos + 8).ok_or("MIDI file ends early")?;
            let len = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize;
            let end = (pos + 8 + len).min(bytes.len());
            if &head[0..4] == b"MTrk" {
                break (&bytes[pos + 8..end], end);
            }
            pos = end;
        };
        pos = next;
        let mut r = Reader { b: body, i: 0 };
        let mut t: u64 = 0;
        let mut status = 0u8;
        // Open notes: (channel, key) -> (start tick, velocity), several per key allowed.
        let mut open: Vec<(u8, u8, u64, u8)> = vec![];
        while r.i < body.len() {
            t += r.vlq()? as u64;
            let mut b = r.byte()?;
            if b == 0xff {
                let kind = r.byte()?;
                let len = r.vlq()? as usize;
                let data = r.skip(len)?;
                match kind {
                    0x51 if len == 3 && bpm.is_none() => {
                        let us = ((data[0] as u32) << 16) | ((data[1] as u32) << 8) | data[2] as u32;
                        if us > 0 {
                            bpm = Some((60_000_000.0 / us as f64) as f32);
                        }
                    }
                    0x03 => names.push(String::from_utf8_lossy(data).into_owned()),
                    0x2f => break,
                    _ => {}
                }
                continue;
            }
            if b == 0xf0 || b == 0xf7 {
                let len = r.vlq()? as usize;
                r.skip(len)?;
                continue;
            }
            let d1 = if b & 0x80 != 0 {
                status = b;
                r.byte()?
            } else {
                // Running status: this byte is the first data byte.
                if status == 0 {
                    return Err("MIDI data without a status byte".into());
                }
                let d = b;
                b = status;
                d
            };
            let ch = b & 0x0f;
            match b & 0xf0 {
                0x80 | 0x90 => {
                    let vel = r.byte()?;
                    let on = b & 0xf0 == 0x90 && vel > 0;
                    if on {
                        open.push((ch, d1, t, vel));
                    } else if let Some(i) = open.iter().position(|o| o.0 == ch && o.1 == d1) {
                        let (_, key, st, v) = open.remove(i);
                        let start = scale(st);
                        let len = scale(t).saturating_sub(start).max(1);
                        notes.push(Note { start, len, key, vel: v as f32 / 127.0, slide: false });
                    }
                }
                0xa0 | 0xb0 | 0xe0 => {
                    r.byte()?;
                }
                0xc0 | 0xd0 => {}
                _ => return Err(format!("unknown MIDI event {b:#x}")),
            }
        }
        // Notes never switched off end where the track ends.
        for (_, key, st, v) in open {
            let start = scale(st);
            notes.push(Note { start, len: scale(t).saturating_sub(start).max(PPQ / 4), key, vel: v as f32 / 127.0, slide: false });
        }
    }
    notes.sort_by_key(|n| (n.start, n.key));
    Ok(MidiImport { notes, bpm, names })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_keeps_notes_and_tempo() {
        let notes = vec![
            Note { start: 0, len: 96, key: 60, vel: 1.0, slide: false },
            Note { start: 0, len: 48, key: 64, vel: 0.5, slide: false },
            Note { start: 96, len: 24, key: 60, vel: 0.8, slide: false },
            Note { start: 100, len: 400, key: 36, vel: 0.3, slide: false },
        ];
        let bytes = write(&notes, 143.0, "Lead");
        let m = read(&bytes).unwrap();
        assert!((m.bpm.unwrap() - 143.0).abs() < 0.01);
        assert_eq!(m.names, vec!["Lead".to_string()]);
        assert_eq!(m.notes.len(), 4);
        for (a, b) in m.notes.iter().zip(&notes) {
            assert_eq!((a.start, a.len, a.key), (b.start, b.len, b.key));
            assert!((a.vel - b.vel).abs() < 0.01);
        }
    }

    #[test]
    fn reads_running_status_other_resolution_and_two_tracks() {
        // Format 1, 480 ticks per quarter; track 1 tempo only, track 2 notes
        // with running status and note-on velocity 0 as note-off.
        let mut f = b"MThd".to_vec();
        f.extend_from_slice(&[0, 0, 0, 6, 0, 1, 0, 2, 0x01, 0xe0]);
        let t1 = [0x00, 0xff, 0x51, 0x03, 0x07, 0xa1, 0x20, 0x00, 0xff, 0x2f, 0x00]; // 120 bpm
        f.extend_from_slice(b"MTrk");
        f.extend_from_slice(&(t1.len() as u32).to_be_bytes());
        f.extend_from_slice(&t1);
        let t2 = [
            0x00, 0xc0, 0x05, // program change
            0x00, 0x91, 60, 100, // on, channel 2
            0x00, 64, 90, // running status: on
            0x83, 0x60, 60, 0, // after 480: off (velocity 0)
            0x00, 64, 0, // off
            0x00, 0xb1, 64, 127, // sustain (ignored)
            0x00, 0xff, 0x2f, 0x00,
        ];
        f.extend_from_slice(b"MTrk");
        f.extend_from_slice(&(t2.len() as u32).to_be_bytes());
        f.extend_from_slice(&t2);
        let m = read(&f).unwrap();
        assert_eq!(m.bpm, Some(120.0));
        assert_eq!(m.notes.len(), 2);
        assert!(m.notes.iter().all(|n| n.start == 0 && n.len == 96), "480 ticks = one beat = 96");
        assert!(read(b"RIFF....").is_err());
    }
}
