//! Note-editing operations used by the piano roll: they work on a channel's
//! note list plus a selection (indices into that list) and return the new
//! selection, keeping the list sorted by (start, key).

use crate::project::{Note, BAR_TICKS, PPQ};
use ember_dsp::effects::Scale;

/// Sort notes and return the indices of the ones marked `true`.
fn finish(mut tagged: Vec<(Note, bool)>, notes: &mut Vec<Note>) -> Vec<usize> {
    tagged.sort_by_key(|(n, _)| (n.start, n.key));
    let sel = tagged.iter().enumerate().filter(|(_, t)| t.1).map(|(i, _)| i).collect();
    *notes = tagged.into_iter().map(|(n, _)| n).collect();
    sel
}

fn tag(notes: &[Note], sel: &[usize]) -> Vec<(Note, bool)> {
    notes.iter().enumerate().map(|(i, n)| (*n, sel.contains(&i))).collect()
}

/// Move selected notes by `semis` (clamped to the MIDI range per note).
pub fn transpose(notes: &mut Vec<Note>, sel: &[usize], semis: i32) -> Vec<usize> {
    let mut t = tag(notes, sel);
    for (n, s) in t.iter_mut() {
        if *s {
            n.key = (n.key as i32 + semis).clamp(0, 127) as u8;
        }
    }
    finish(t, notes)
}

/// Move selected notes in time by `ticks`; the group stops at 0 and at `limit`.
pub fn nudge(notes: &mut Vec<Note>, sel: &[usize], ticks: i64, limit: u32) -> Vec<usize> {
    let picked: Vec<&Note> = sel.iter().filter_map(|&i| notes.get(i)).collect();
    if picked.is_empty() {
        return sel.to_vec();
    }
    let first = picked.iter().map(|n| n.start as i64).min().unwrap_or(0);
    let last = picked.iter().map(|n| n.start as i64).max().unwrap_or(0);
    let d = ticks.max(-first).min(limit as i64 - 1 - last);
    let mut t = tag(notes, sel);
    for (n, s) in t.iter_mut() {
        if *s {
            n.start = (n.start as i64 + d) as u32;
        }
    }
    finish(t, notes)
}

/// Copy of the selected notes, shifted so the earliest starts at 0, and the
/// span they cover (rounded up to a beat).
pub fn copy(notes: &[Note], sel: &[usize]) -> (Vec<Note>, u32) {
    let picked: Vec<Note> = sel.iter().filter_map(|&i| notes.get(i).copied()).collect();
    let Some(first) = picked.iter().map(|n| n.start).min() else { return (vec![], 0) };
    let end = picked.iter().map(|n| n.start + n.len).max().unwrap_or(first);
    let span = (end - first).div_ceil(PPQ) * PPQ;
    (picked.into_iter().map(|n| Note { start: n.start - first, ..n }).collect(), span.max(PPQ))
}

/// Insert `clip` (from [`copy`]) starting at `at`; the pasted notes become the selection.
/// Returns (selection, end tick of the pasted block).
pub fn paste(notes: &mut Vec<Note>, clip: &[Note], at: u32) -> (Vec<usize>, u32) {
    let mut t: Vec<(Note, bool)> = notes.iter().map(|n| (*n, false)).collect();
    let mut end = at;
    for n in clip {
        let m = Note { start: n.start + at, ..*n };
        end = end.max(m.start + m.len);
        // Same key at the same tick: the pasted note replaces it.
        t.retain(|(o, _)| !(o.start == m.start && o.key == m.key));
        t.push((m, true));
    }
    (finish(t, notes), end)
}

/// Copy the selection right after itself (its span rounded up to a beat).
pub fn duplicate(notes: &mut Vec<Note>, sel: &[usize]) -> (Vec<usize>, u32) {
    let (clip, span) = copy(notes, sel);
    let Some(first) = sel.iter().filter_map(|&i| notes.get(i)).map(|n| n.start).min() else { return (sel.to_vec(), 0) };
    paste(notes, &clip, first + span)
}

pub fn delete(notes: &mut Vec<Note>, sel: &[usize]) {
    let mut i = 0;
    notes.retain(|_| {
        let keep = !sel.contains(&i);
        i += 1;
        keep
    });
}

/// Pull note starts towards the grid (`strength` 1 = exactly on it). Lengths stay.
pub fn quantize(notes: &mut Vec<Note>, sel: &[usize], grid: u32, strength: f32) -> Vec<usize> {
    let grid = grid.max(1) as f32;
    let all = sel.is_empty();
    let mut t = tag(notes, sel);
    for (n, s) in t.iter_mut() {
        if *s || all {
            let target = (n.start as f32 / grid).round() * grid;
            n.start = (n.start as f32 + (target - n.start as f32) * strength.clamp(0.0, 1.0)).round().max(0.0) as u32;
            *s = !all;
        }
    }
    finish(t, notes)
}

/// Indices of notes touching the tick/key rectangle.
pub fn select_rect(notes: &[Note], t0: u32, t1: u32, k0: u8, k1: u8) -> Vec<usize> {
    let (t0, t1) = (t0.min(t1), t0.max(t1));
    let (k0, k1) = (k0.min(k1), k0.max(k1));
    notes.iter().enumerate().filter(|(_, n)| n.key >= k0 && n.key <= k1 && n.start < t1.max(t0 + 1) && n.start + n.len > t0).map(|(i, _)| i).collect()
}

/// Pattern length in 1/16 steps needed to hold every note (whole bars).
pub fn steps_needed(notes: &[Note]) -> u32 {
    let end = notes.iter().map(|n| n.start + n.len).max().unwrap_or(0);
    end.div_ceil(BAR_TICKS) * (BAR_TICKS / crate::project::STEP_TICKS)
}

/// Is `key` in the scale built on `root` (0 = C)?
pub fn in_scale(key: u8, root: u8, scale: Scale) -> bool {
    scale.steps().contains(&((key as i32 - root as i32).rem_euclid(12) as u8))
}

/// The nearest scale note to `key` (ties go up).
pub fn snap_to_scale(key: u8, root: u8, scale: Scale) -> u8 {
    for d in 0..12i32 {
        for k in [key as i32 + d, key as i32 - d] {
            if (0..=127).contains(&k) && in_scale(k as u8, root, scale) {
                return k as u8;
            }
        }
    }
    key
}

/// Move the selected notes (or all) to the nearest scale note.
pub fn fit_to_scale(notes: &mut Vec<Note>, sel: &[usize], root: u8, scale: Scale) -> Vec<usize> {
    let all = sel.is_empty();
    let mut t = tag(notes, sel);
    for (n, s) in t.iter_mut() {
        if *s || all {
            n.key = snap_to_scale(n.key, root, scale);
            *s = !all;
        }
    }
    finish(t, notes)
}

/// Chord shapes the piano roll can stamp with one click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chord {
    /// Three notes stacked in thirds from the song's scale (falls back to major).
    ScaleTriad,
    /// Four notes stacked in thirds from the song's scale (falls back to dominant 7).
    Scale7,
    Major,
    Minor,
    Dim,
    Aug,
    Sus2,
    Sus4,
    Maj7,
    Min7,
    Dom7,
    Min9,
    Power,
    Octave,
}

impl Chord {
    pub const ALL: [Chord; 14] = [
        Chord::ScaleTriad,
        Chord::Scale7,
        Chord::Major,
        Chord::Minor,
        Chord::Dim,
        Chord::Aug,
        Chord::Sus2,
        Chord::Sus4,
        Chord::Maj7,
        Chord::Min7,
        Chord::Dom7,
        Chord::Min9,
        Chord::Power,
        Chord::Octave,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Chord::ScaleTriad => "Scale triad",
            Chord::Scale7 => "Scale 7th",
            Chord::Major => "Major",
            Chord::Minor => "Minor",
            Chord::Dim => "Diminished",
            Chord::Aug => "Augmented",
            Chord::Sus2 => "Sus2",
            Chord::Sus4 => "Sus4",
            Chord::Maj7 => "Major 7",
            Chord::Min7 => "Minor 7",
            Chord::Dom7 => "Dominant 7",
            Chord::Min9 => "Minor 9",
            Chord::Power => "Power (5th)",
            Chord::Octave => "Octave",
        }
    }

    /// Keys of the chord with `bottom` as its lowest note (kept inside 0..=127).
    pub fn keys(self, bottom: u8, root: u8, scale: Scale) -> Vec<u8> {
        let fixed: &[u8] = match self {
            Chord::Major => &[0, 4, 7],
            Chord::Minor => &[0, 3, 7],
            Chord::Dim => &[0, 3, 6],
            Chord::Aug => &[0, 4, 8],
            Chord::Sus2 => &[0, 2, 7],
            Chord::Sus4 => &[0, 5, 7],
            Chord::Maj7 => &[0, 4, 7, 11],
            Chord::Min7 => &[0, 3, 7, 10],
            Chord::Dom7 => &[0, 4, 7, 10],
            Chord::Min9 => &[0, 3, 7, 10, 14],
            Chord::Power => &[0, 7],
            Chord::Octave => &[0, 12],
            Chord::ScaleTriad | Chord::Scale7 => &[],
        };
        let offsets: Vec<u8> = if fixed.is_empty() {
            let count = if self == Chord::ScaleTriad { 3 } else { 4 };
            // Thirds only make sense in 7-note scales.
            if scale.steps().len() == 7 && in_scale(bottom, root, scale) {
                // Scale notes upwards from `bottom`, every second one.
                let mut ladder = vec![];
                let mut k = bottom as i32;
                while ladder.len() < count * 2 && k <= bottom as i32 + 36 {
                    if in_scale((k.rem_euclid(128)) as u8, root, scale) {
                        ladder.push((k - bottom as i32) as u8);
                    }
                    k += 1;
                }
                ladder.into_iter().step_by(2).take(count).collect()
            } else if count == 3 {
                vec![0, 4, 7]
            } else {
                vec![0, 4, 7, 10]
            }
        } else {
            fixed.to_vec()
        };
        offsets.into_iter().map(|o| bottom as u32 + o as u32).filter(|&k| k <= 127).map(|k| k as u8).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(start: u32, key: u8) -> Note {
        Note { start, len: 24, key, vel: 0.8, slide: false }
    }

    #[test]
    fn transpose_and_nudge_keep_selection_and_order() {
        let mut v = vec![n(0, 60), n(24, 62), n(48, 64)];
        let sel = transpose(&mut v, &[1], 12);
        assert_eq!(v[sel[0]].key, 74);
        let sel = nudge(&mut v, &sel, -100, 384);
        assert_eq!(v[sel[0]].start, 0, "stops at 0");
        assert_eq!(v.iter().map(|x| x.start).collect::<Vec<_>>(), vec![0, 0, 48]);
        let sel = nudge(&mut v, &[2], 1000, 384);
        assert_eq!(v[sel[0]].start, 383, "stops at the pattern end");
    }

    #[test]
    fn copy_paste_duplicate() {
        let mut v = vec![n(0, 60), n(48, 62), n(200, 64)];
        let (clip, span) = copy(&v, &[0, 1]);
        assert_eq!(span, 96, "72 ticks rounded up to a beat");
        assert_eq!(clip[1].start, 48);
        let (sel, end) = paste(&mut v, &clip, 96);
        assert_eq!(sel.len(), 2);
        assert_eq!(end, 96 + 48 + 24);
        assert_eq!(v.iter().filter(|x| x.key == 60).count(), 2);
        // Duplicate the last two pasted notes right after themselves.
        let (sel, _) = duplicate(&mut v, &sel);
        let starts: Vec<u32> = sel.iter().map(|&i| v[i].start).collect();
        assert_eq!(starts, vec![192, 240]);
        // Pasting onto an identical note replaces it, never doubles it.
        let before = v.len();
        let (c, _) = copy(&v, &[0]);
        paste(&mut v, &c, 0);
        assert_eq!(v.len(), before);
    }

    #[test]
    fn quantize_and_select() {
        let mut v = vec![n(5, 60), n(30, 62), n(70, 64)];
        quantize(&mut v, &[], 24, 1.0);
        assert_eq!(v.iter().map(|x| x.start).collect::<Vec<_>>(), vec![0, 24, 72]);
        let mut w = vec![n(10, 60)];
        quantize(&mut w, &[0], 24, 0.5);
        assert_eq!(w[0].start, 5, "half strength: half way");
        let s = select_rect(&v, 20, 80, 61, 70);
        assert_eq!(s, vec![1, 2]);
        delete(&mut v, &s);
        assert_eq!(v.len(), 1);
        assert_eq!(steps_needed(&[n(380, 60)]), 32, "a note crossing bar 1 needs 2 bars");
    }

    #[test]
    fn scale_snapping_and_chords() {
        // A minor: A B C D E F G.
        let (a, m) = (9, Scale::Minor);
        assert!(in_scale(57, a, m) && in_scale(60, a, m) && !in_scale(61, a, m));
        assert_eq!(snap_to_scale(61, a, m), 62, "C# -> D (tie goes up)");
        assert_eq!(snap_to_scale(56, a, m), 57, "G# -> A");
        // Diatonic triads in A minor: Am, C major, Bdim.
        assert_eq!(Chord::ScaleTriad.keys(57, a, m), vec![57, 60, 64]);
        assert_eq!(Chord::ScaleTriad.keys(60, a, m), vec![60, 64, 67]);
        assert_eq!(Chord::ScaleTriad.keys(59, a, m), vec![59, 62, 65]);
        assert_eq!(Chord::Scale7.keys(62, a, m), vec![62, 65, 69, 72], "Dm7");
        // Outside the scale or with no key: plain major.
        assert_eq!(Chord::ScaleTriad.keys(61, a, m), vec![61, 65, 68]);
        assert_eq!(Chord::ScaleTriad.keys(60, 0, Scale::Chromatic), vec![60, 64, 67]);
        assert_eq!(Chord::Min9.keys(57, 0, Scale::Chromatic), vec![57, 60, 64, 67, 71]);
        assert_eq!(Chord::Octave.keys(120, 0, Scale::Chromatic), vec![120], "no keys above 127");
        let mut v = vec![n(0, 61), n(24, 66), n(48, 60)];
        let sel = fit_to_scale(&mut v, &[0, 1], a, m);
        assert_eq!(v.iter().map(|x| x.key).collect::<Vec<_>>(), vec![62, 67, 60]);
        assert_eq!(sel, vec![0, 1]);
    }
}
