//! Samples to levels at the panel's frequencies: the spectrum's analysis, apart from the capture
//! so it can be tested anywhere.

use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use super::{Frame, FLOOR_DB};

/// Where a frequency's level comes from in one resolution: the loudest bin in its share of the
/// grid, or, where that share is narrower than a bin (the low end), the two bins either side of it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    Bins { first: usize, last: usize },
    Between { bin: usize, frac: f32 },
}

/// One FFT size: a Blackman-Harris window over the latest `size` samples.
struct Resolution {
    size: usize,
    window: Vec<f32>,
    /// Scales a bin's power so that a full-scale sine reads 1 (0 dB).
    norm: f32,
    fft: Arc<dyn RealToComplex<f32>>,
    input: Vec<f32>,
    output: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    power: Vec<f32>,
}

impl Resolution {
    fn new(planner: &mut RealFftPlanner<f32>, size: usize) -> Self {
        let window: Vec<f32> = (0..size)
            .map(|n| {
                let x = std::f64::consts::TAU * n as f64 / size as f64;
                (0.35875 - 0.48829 * x.cos() + 0.14128 * (2.0 * x).cos()
                    - 0.01168 * (3.0 * x).cos()) as f32
            })
            .collect();
        // A sine of amplitude 1 peaks at sum(window) / 2 in its bin.
        let peak = window.iter().sum::<f32>() / 2.0;
        let fft = planner.plan_fft_forward(size);
        Resolution {
            size,
            norm: 1.0 / (peak * peak),
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            power: vec![0.0; size / 2 + 1],
            window,
            fft,
        }
    }

    /// Where the level at `f` comes from, given its share of the grid (`below` to `above`).
    fn source(&self, rate: f64, below: f64, f: f64, above: f64) -> Source {
        let bin_hz = rate / self.size as f64;
        let last_bin = self.size / 2;
        let first = (below / bin_hz).ceil() as usize;
        let last = ((above / bin_hz).floor() as usize).min(last_bin);
        if first < last {
            Source::Bins { first, last }
        } else {
            let at = (f / bin_hz).min(last_bin as f64 - 1.0);
            Source::Between { bin: at.floor() as usize, frac: at.fract() as f32 }
        }
    }

    /// The power spectrum of the latest `size` samples of `history` (a ring ending at `write`).
    fn analyse(&mut self, history: &[f32], write: usize) -> bool {
        let start = write + history.len() - self.size;
        for (i, (x, w)) in self.input.iter_mut().zip(&self.window).enumerate() {
            *x = history[(start + i) % history.len()] * w;
        }
        if self
            .fft
            .process_with_scratch(&mut self.input, &mut self.output, &mut self.scratch)
            .is_err()
        {
            return false;
        }
        for (p, c) in self.power.iter_mut().zip(&self.output) {
            *p = c.norm_sqr() * self.norm;
        }
        true
    }

    fn db(&self, source: Source) -> f32 {
        let power = match source {
            Source::Bins { first, last } => {
                self.power[first..=last].iter().copied().fold(0.0, f32::max)
            }
            Source::Between { bin, frac } => {
                self.power[bin] * (1.0 - frac) + self.power[bin + 1] * frac
            }
        };
        10.0 * power.max(1e-14).log10()
    }
}

/// How one of the grid's frequencies is read: from one resolution, or blended between two.
struct Point {
    from: (usize, Source),
    to: (usize, Source),
    /// How much of `to`, 0 to 1.
    mix: f32,
    tilt: f32,
}

/// Where the resolutions hand over, each blended across an octave around it. Below the first,
/// the longest window (bass needs the resolution); above the last, the shortest (the treble's
/// shares are wide, and a short window follows the music closely).
const HANDOVERS_HZ: [f64; 2] = [160.0, 1250.0];

/// Short-time spectrum of a stream of samples, as levels at fixed frequencies.
///
/// Three window lengths, as multi-resolution analysers do, so the bass is sharp and the treble
/// quick: about 340 ms below 160 Hz (16384 samples at 44.1 or 48 kHz: 2.9 Hz bins), 170 ms in
/// the middle and 85 ms above 1.25 kHz, blended across an octave at each handover. Blackman-Harris
/// windows keep a loud tone from smearing over its neighbours. Levels are calibrated so that a
/// full-scale sine reads 0 dB at any frequency, with a tilt so music (which falls about 3 dB an
/// octave) reads about level, and ballistics that rise quickly and fall slowly, like an
/// analyser's display.
pub struct Analyzer {
    history: Vec<f32>,
    write: usize,
    resolutions: Vec<Resolution>,
    points: Vec<Point>,
    levels: Vec<f32>,
}

impl Analyzer {
    /// For a stream at `rate` Hz, with levels at `freqs`, tilted by `tilt_db_per_octave` around
    /// 1 kHz (0 for calibrated levels).
    pub fn new(rate: f64, freqs: &[f64], tilt_db_per_octave: f32) -> Self {
        let long = ((rate * 0.34) as usize).next_power_of_two().clamp(4096, 65536);
        let mut planner = RealFftPlanner::<f32>::new();
        let resolutions: Vec<Resolution> = [long, long / 2, long / 4]
            .into_iter()
            .map(|size| Resolution::new(&mut planner, size))
            .collect();
        let points = freqs
            .iter()
            .enumerate()
            .map(|(i, &f)| {
                // This frequency's share of the grid: halfway (on a log scale) to its neighbours.
                let below = if i > 0 { (freqs[i - 1] * f).sqrt() } else { f };
                let above = if i + 1 < freqs.len() { (freqs[i + 1] * f).sqrt() } else { f };
                let read = |r: usize| (r, resolutions[r].source(rate, below, f, above));
                // The first handover not yet fully passed decides; past them all, the shortest.
                let (r, mix) = HANDOVERS_HZ
                    .iter()
                    .enumerate()
                    .map(|(r, &at)| (r, ((f / at).log2() + 0.5).clamp(0.0, 1.0) as f32))
                    .find(|&(_, mix)| mix < 1.0)
                    .unwrap_or((HANDOVERS_HZ.len(), 0.0));
                Point {
                    from: read(r),
                    to: read((r + 1).min(resolutions.len() - 1)),
                    mix,
                    tilt: tilt_db_per_octave * (f / 1000.0).log2() as f32,
                }
            })
            .collect();
        Analyzer {
            history: vec![0.0; long],
            write: 0,
            resolutions,
            points,
            levels: vec![FLOOR_DB; freqs.len()],
        }
    }

    /// Add interleaved samples (any channel count; the channels are averaged).
    pub fn push(&mut self, samples: &[f32], channels: usize) {
        let channels = channels.max(1);
        let len = self.history.len();
        for frame in samples.chunks_exact(channels) {
            self.history[self.write] = frame.iter().sum::<f32>() / channels as f32;
            self.write = (self.write + 1) % len;
        }
    }

    /// Add `frames` frames of silence (nothing was played).
    pub fn push_silence(&mut self, frames: usize) {
        let len = self.history.len();
        for _ in 0..frames.min(len) {
            self.history[self.write] = 0.0;
            self.write = (self.write + 1) % len;
        }
    }

    /// The spectrum of the latest samples, without ballistics: dB per frequency.
    pub fn measure(&mut self) -> Vec<f32> {
        for r in &mut self.resolutions {
            if !r.analyse(&self.history, self.write) {
                return vec![FLOOR_DB; self.points.len()];
            }
        }
        self.points
            .iter()
            .map(|p| {
                let from = self.resolutions[p.from.0].db(p.from.1);
                let db = if p.mix > 0.0 {
                    from + (self.resolutions[p.to.0].db(p.to.1) - from) * p.mix
                } else {
                    from
                };
                (db + p.tilt).max(FLOOR_DB)
            })
            .collect()
    }

    /// [`Self::measure`] with display ballistics: a rise shows almost at once, a fall over about
    /// a fifth of a second at 60 frames a second.
    pub fn frame(&mut self) -> Frame {
        let now = self.measure();
        for (level, new) in self.levels.iter_mut().zip(now) {
            let k = if new > *level { 0.6 } else { 0.18 };
            *level += (new - *level) * k;
        }
        Frame { levels: self.levels.iter().map(|&db| encode(db)).collect(), whole_device: false }
    }

    /// Whether every level has settled at the floor (nothing to draw until sound comes back).
    pub fn silent(&self) -> bool {
        self.levels.iter().all(|&db| db <= FLOOR_DB + 1.0)
    }
}

/// dB to the half-decibel steps of [`Frame::levels`].
fn encode(db: f32) -> u8 {
    ((db - FLOOR_DB) * 2.0).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::log_grid;

    fn sine(rate: f64, freq: f64, amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|n| {
                let v = amplitude * (std::f64::consts::TAU * freq * n as f64 / rate).sin() as f32;
                [v, v]
            })
            .collect()
    }

    fn at(freqs: &[f64], levels: &[f32], f: f64) -> f32 {
        let i = freqs
            .iter()
            .enumerate()
            .min_by(|a, b| (a.1 - f).abs().total_cmp(&(b.1 - f).abs()))
            .unwrap()
            .0;
        levels[i]
    }

    #[test]
    fn a_full_scale_sine_reads_0_db_where_it_is_and_little_elsewhere() {
        let rate = 48_000.0;
        let freqs = log_grid(240, 20.0, 20_000.0);
        for f in [31.5, 100.0, 1000.0, 6300.0, 15_000.0] {
            let mut a = Analyzer::new(rate, &freqs, 0.0);
            a.push(&sine(rate, f, 1.0, 16_384), 2);
            let levels = a.measure();
            let here = at(&freqs, &levels, f);
            assert!(here.abs() < 1.0, "{f} Hz reads {here} dB");
            // Two octaves away the window's sidelobes are far down.
            for other in [f / 4.0, f * 4.0] {
                if (20.0..=20_000.0).contains(&other) {
                    let there = at(&freqs, &levels, other);
                    assert!(there < -80.0, "{f} Hz leaks {there} dB at {other} Hz");
                }
            }
        }
    }

    #[test]
    fn levels_follow_the_amplitude_and_close_tones_stay_apart() {
        let rate = 44_100.0;
        let freqs = log_grid(240, 20.0, 20_000.0);
        let mut a = Analyzer::new(rate, &freqs, 0.0);
        // In the bass, a fifth apart (40 and 60 Hz); in the treble, a semitone (4 and 4.24 kHz).
        let tones = [(40.0, 0.5), (60.0, 0.05), (4000.0, 0.25), (4238.0, 0.25)];
        let mut mixed = vec![0.0f32; 2 * 32_768];
        for (f, amplitude) in tones {
            for (m, s) in mixed.iter_mut().zip(sine(rate, f, amplitude, 32_768)) {
                *m += s;
            }
        }
        a.push(&mixed, 2);
        let levels = a.measure();
        let read = |f: f64| at(&freqs, &levels, f);
        assert!((read(40.0) + 6.0).abs() < 1.0, "40 Hz reads {}", read(40.0));
        assert!((read(60.0) + 26.0).abs() < 1.0, "60 Hz reads {}", read(60.0));
        assert!(read(49.0) < -40.0, "40 and 60 Hz blur together: {} between", read(49.0));
        assert!((read(4000.0) + 12.0).abs() < 1.0 && (read(4238.0) + 12.0).abs() < 1.0);
        assert!(read(4117.0) < -30.0, "the semitone blurs: {} between", read(4117.0));
    }

    #[test]
    fn pink_noise_reads_about_level_with_the_tilt() {
        let rate = 48_000.0;
        let freqs = log_grid(120, 20.0, 20_000.0);
        let mut a = Analyzer::new(rate, &freqs, 3.0);
        // Voss-McCartney pink noise from a fixed-seed generator.
        let mut seed = 0x2545_f491u32;
        let mut rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 - 0.5
        };
        let mut rows = [0.0f32; 16];
        let mut levels = vec![0.0f32; freqs.len()];
        let frames = 40;
        for n in 0..frames * 8192usize {
            let k = (n + 1).trailing_zeros() as usize;
            if k < rows.len() {
                rows[k] = rand();
            }
            let v = rows.iter().sum::<f32>() * 0.05;
            a.push(&[v], 1);
            if n % 8192 == 8191 {
                for (l, m) in levels.iter_mut().zip(a.measure()) {
                    *l += m / frames as f32;
                }
            }
        }
        let band = |lo: f64, hi: f64| {
            let picked: Vec<f32> = freqs
                .iter()
                .zip(&levels)
                .filter(|(f, _)| (lo..hi).contains(*f))
                .map(|(_, l)| *l)
                .collect();
            picked.iter().sum::<f32>() / picked.len() as f32
        };
        let (lows, mids, highs) = (band(60.0, 250.0), band(500.0, 2000.0), band(4000.0, 12_000.0));
        // Untilted, these would be about 23 dB apart. The bass still reads a little low: there a
        // level is one fine bin, where higher up it is the loudest of several, and noise (unlike
        // a tone) spreads over all of them.
        assert!(
            (-8.0..0.0).contains(&(lows - mids)) && (highs - mids).abs() < 6.0,
            "{lows} {mids} {highs}"
        );
    }

    #[test]
    fn ballistics_rise_fast_fall_slowly_and_settle_at_the_floor() {
        let rate = 48_000.0;
        let freqs = log_grid(60, 20.0, 20_000.0);
        let i = (0..freqs.len())
            .min_by(|&x, &y| (freqs[x] - 1000.0).abs().total_cmp(&(freqs[y] - 1000.0).abs()))
            .unwrap();
        let decode = |f: &Frame| f.levels[i] as f32 / 2.0 + FLOOR_DB;
        let mut a = Analyzer::new(rate, &freqs, 0.0);
        a.push(&sine(rate, 1000.0, 1.0, 8192), 2);
        let first = decode(&a.frame());
        let second = decode(&a.frame());
        assert!(first > -50.0 && second > first && second > -25.0, "{first} {second}");
        a.push_silence(16_384);
        let fall = decode(&a.frame());
        assert!(fall < second && fall > -60.0, "fell too fast: {second} -> {fall}");
        for _ in 0..200 {
            a.frame();
        }
        assert!(a.silent());
    }

    #[test]
    fn frames_encode_half_decibels_from_the_floor() {
        assert_eq!(encode(FLOOR_DB), 0);
        assert_eq!(encode(0.0), 240);
        assert_eq!(encode(-60.25), 120);
        assert_eq!(encode(-500.0), 0);
        assert_eq!(encode(40.0), 255);
        assert_eq!(log_grid(240, 20.0, 20_000.0).len(), 241);
    }
}
