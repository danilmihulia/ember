# Provenance (clean-room record)

Ember is written from scratch. This file records where every non-trivial idea
came from, so anyone can verify that no code, samples, artwork or proprietary
designs from other DAWs (FL Studio, Ableton Live, Logic Pro, GarageBand, etc.)
were used.

## Rules we follow

1. We never read, decompile or copy source code of commercial DAWs or plugins.
2. We never ship third-party samples, presets or artwork. All built-in sounds are
   synthesized by our own code at runtime (`ember-dsp/src/kit.rs`).
3. Workflow concepts that are industry-wide and not owned by anyone
   (step sequencer, piano roll, playlist/arrangement, mixer with inserts,
   sidechain compression) are implemented with our own UI and naming.
4. Our project format (`.ember`, JSON) is our own. Interchange with other
   DAWs is via standard formats (WAV, MP3/FLAC/OGG/AIFF import, Standard MIDI Files).
5. DSP uses classic, publicly documented techniques listed below.

## DSP techniques and their public sources

| Component | Technique | Public source |
|---|---|---|
| `filter.rs` Biquad | RBJ biquad formulas (LP, HP, peak, shelves) | R. Bristow-Johnson, "Audio EQ Cookbook" (public document) |
| `filter.rs` Svf | Trapezoidal / TPT state-variable filter | Published papers and notes by A. Simper; V. Zavalishin, "The Art of VA Filter Design" (free book) |
| `osc.rs` | PolyBLEP anti-aliased oscillators | V. Välimäki et al., public papers on polynomial band-limited steps |
| `env.rs` | Linear-attack, exponential decay/release ADSR | Textbook technique |
| `instruments/bass808.rs` | Sine + pitch envelope + tanh drive + glide | Generic analog-drum synthesis technique; our own parameter design |
| `kit.rs` hats | Six detuned square oscillators through high-pass | Well-known analog drum-machine principle (documented in public synthesis tutorials); our own code and tuning |
| `effects/comp.rs` | Feed-forward compressor, soft knee in dB domain | D. Giannoulis, M. Massberg, J. Reiss, "Digital Dynamic Range Compressor Design — A Tutorial and Analysis" (JAES 2012) |
| `effects/reverb.rs` | Parallel lowpass-feedback combs + series allpasses, with "Freeverb" tunings | Schroeder/Moorer reverberator; "Freeverb" by Jezar at Dreampoint is **public domain** — topology and delay lengths used, code is our own |
| `effects/delay.rs` | Fractional delay line, filtered feedback, ping-pong | Textbook technique |
| `effects/limiter.rs` | Lookahead peak limiter with windowed minimum gain | Textbook technique |
| `effects/sat.rs` | Static waveshapers (tanh, asymmetric, clip, sine fold) + DC blocker | Textbook technique |
| `engine.rs` | Block rendering split at event offsets (sample-accurate) | Standard audio-engine practice |
| `pitch.rs` | YIN pitch detection (difference function, cumulative-mean normalisation, threshold, parabolic interpolation) | A. de Cheveigné, H. Kawahara, "YIN, a fundamental frequency estimator for speech and music" (JASA 2002) |
| `effects/tune.rs` Ember Tune | Nearest-scale-note correction with smoothing (our design) + TD-PSOLA pitch shifting with Hann grains | E. Moulines, F. Charpentier, "Pitch-synchronous waveform processing techniques for text-to-speech synthesis using diphones" (Speech Communication 1990); the 1980s–90s PSOLA patents have expired. Hysteresis, humanize and voiced/unvoiced crossfade are our own |
| `fft.rs` | Iterative radix-2 Cooley–Tukey FFT; STFT with Hann windows, 75% overlap-add | J. W. Cooley, J. W. Tukey (1965); textbook |
| `effects/clean.rs` Ember Clean | Minimum-statistics noise floor (sub-window minima, bias factor) + spectral gating with floor, temporal release and max-over-neighbours smoothing; breath = flat, quiet frames | R. Martin, "Noise power spectral density estimation based on optimal smoothing and minimum statistics" (IEEE TSAP 2001), simplified; spectral subtraction/Wiener gain (S. Boll 1979). Breath detector is our own |
| `effects/deess.rs` | Band-limited envelope detector, complementary high-band reduction (dynamic EQ) | Textbook dynamics processing |
| `effects/gate.rs` | Downward expander/gate with hold and hysteresis, high-passed detector | Textbook dynamics processing |
| `effects/ott.rs` Ember OTT | 3-band upward/downward compressor on Linkwitz–Riley 4th-order crossovers with low-band all-pass compensation | S. Linkwitz (1976) crossover; textbook multiband dynamics. Thresholds/times are our own tuning |
| `presets.rs` | Vocal chains made only of Ember effects | Our own settings |
| `pitch_edit.rs` Ember Pitch | Offline pitch curve (YIN + median filter), note segmentation, time-preserving PSOLA driven by the curve with window-sum normalisation; per-note shift and flatten | Published YIN and PSOLA methods (above); segmentation rules, flatten and the editor UI are our own |
| `effects/ember_eq.rs` Ember EQ | RBJ biquads (incl. notch/band-pass), Butterworth cascades for 24/48 dB/oct, dynamic bands (band-pass detector drives band gain), FFT log-band analyzer published via atomics | Audio EQ Cookbook; Butterworth pole Qs (textbook); dynamic-EQ concept is generic; our own implementation |
| `loudness.rs` | K-weighting, gated integrated loudness, momentary/short-term, 4x true-peak | ITU-R BS.1770-4 and EBU R128 (public standards); analogue filter parameters for arbitrary rates as widely documented |
| `mastering.rs` | Measure → EQ/glue/clipper/limiter chain → iterate limiter drive to a LUFS target | Our own algorithm; targets reflect public streaming loudness practice |
| `warp.rs` Warp | Phase vocoder with identity phase locking and transient phase reset; stereo via one shared phase rotation; onset-sliced "beats" stretch with ping-pong tail fill; windowed-sinc resampler for pitch shift; tempo from spectral-flux onset envelope + comb autocorrelation, snapped to whole beats | Flanagan & Golden 1966, Laroche & Dolson 1999 (phase locking), Bello et al. 2005 (onset detection tutorial), textbook autocorrelation tempo estimation; our own implementation |
| `instruments/wave.rs` Ember Wave | Wavetable synthesis with FFT band-limited mip-maps per frame, frame morphing, unison detune/spread, TPT SVF filter, ADSR, LFOs (free/tempo-synced), mod matrix; all tables generated by our own code (basic shapes, pulse, additive sweep, vowel formants from public phonetics data, hard sync, FM, bit-crush, drawbar organ) | Textbook wavetable/additive synthesis (e.g. Puckette, *The Theory and Technique of Electronic Music*), Chowning 1973 (FM), Peterson & Barney 1952 (vowel formants); our own implementation, no third-party wavetables or presets |
| `effects/glitch.rs` Ember Glitch | Ring buffer read back at mode-dependent delays (stutter, repeat, reverse, half speed, tape-stop deceleration, double speed), locked to the transport position; jumps in the read position cross-faded from a continuing "ghost" reader; smoothed per-step volume | Generic tempo-synced buffer-manipulation / gate effect idea; our own design and implementation, our own patterns |
| `effects/lofi.rs` Ember Lo-Fi | Asymmetric tanh tape saturation, wow/flutter via modulated fractional delay (sine + random drift), sample-and-hold rate reduction, bit quantisation, random dropouts, filtered-noise hiss/rumble, Poisson dust clicks, mains-hum harmonics, envelope-following noise, Butterworth tone filters | Textbook DSP (Zölzer, *DAFX*: modulation, degradation and distortion effects); our own implementation and presets |
| `instruments/chop.rs` Ember Chop | Slicing at spectral-flux onsets (shared with warp) or evenly, zero-crossing snap, per-slice key mapping, one-shot/gate/mono voices with fades, slices-to-pattern export | Generic sampler/slicer concept; Bello et al. 2005 (onsets); our own implementation |
| Mixer sends / buses | Post-fader sends between tracks, topological processing order, loop prevention, solo-safe buses | Generic mixing-console aux-send concept; our own implementation |
| Sound browser | Folder tree, search, click-to-audition, drag to playlist/rack | Generic file-browser concept common to audio software; our own implementation |
| `midifile.rs` MIDI file import/export | Standard MIDI File reader/writer (format 0/1, running status, tempo/name meta) | Public SMF 1.0 format description; our own implementation |
| `effects/limiter.rs` true peak | 4x windowed-sinc peak estimation inside the lookahead detector | Same approach as BS.1770 Annex 2 |
| `midi.rs` | MIDI 1.0 message parsing, sustain-pedal note holding | MIDI 1.0 specification (public) |
| `take.rs`, comping | Latency-compensated take placement, split-and-mute comping with short boundary fades | Standard recording practice; our own implementation |

## Third-party code (dependencies)

All dependencies are open source under permissive licenses
(MIT, Apache-2.0, BSD, Zlib, ISC, Unlicense). Checked with `cargo metadata`
on 2026-11-13: 165 crates, none GPL-only (`self_cell` is
"Apache-2.0 OR GPL-2.0-only"; we use it under Apache-2.0).

Main ones: `cpal` (audio I/O, Apache-2.0), `egui`/`eframe` (UI, MIT/Apache-2.0),
`rtrb` (lock-free ring buffer, MIT/Apache-2.0), `hound` (WAV, Apache-2.0),
`serde`/`serde_json` (MIT/Apache-2.0), `rfd` (file dialogs, MIT), `midir` (MIDI input, MIT).
`symphonia` (reading MP3/FLAC/OGG Vorbis/AIFF, added 2026-12-02) is under MPL-2.0: a
file-level copyleft that allows use in MIT software; we use it unmodified, as a library
(changes to its own files would have to stay MPL-2.0 and public). MP3 patents have expired;
AAC/M4A decoding is deliberately not enabled.
The default UI font bundled by egui is under the Ubuntu Font Licence / OFL.

## Patents

The algorithms above are decades-old and widely published. This is not legal
advice; before a commercial release, have a lawyer review features that resemble
patented technology (e.g. advanced pitch correction / time-stretching). Ember Tune deliberately uses only
the classic, expired-patent PSOLA method and published YIN detection.
