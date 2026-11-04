//! Parametric EQ: validated band and curve types ([`Band`], [`Curve`]), the Equalizer APO-style
//! importer ([`apo`]), and the DSP side ([`dsp`]): reference response, headroom and the mpv filter
//! a curve becomes. Pure data in, strings out: nothing here touches mpv, the disk or a shell.
//!
//! Filter meaning. Equalizer APO's configuration reference lists `LSC`/`HSC` as shelves "with
//! center frequency" and an optional Q, and the fixed-slope `LS 6dB`/`LS 12dB` as "corner
//! frequency" shelves. AutoEq writes oratory1990-style shelves as `LSC`/`HSC` with Q and computes
//! them with the RBJ Audio EQ Cookbook, and FFmpeg's `lowshelf`/`highshelf`/`equalizer` with `t=q`
//! implement exactly those cookbook formulas. So each supported band maps onto one FFmpeg filter
//! with no conversion, and FFmpeg recomputes its coefficients for whatever sample rate the track
//! decodes at. Types whose APO meaning has not been verified against a reference are refused with
//! the line number rather than approximated (see [`apo`]).

use serde::{Deserialize, Serialize};

pub mod apo;
pub mod dsp;

pub const MAX_BANDS: usize = 32;
pub const MAX_PRESETS: usize = 128;
/// A preset is a few hundred bytes. Anything this large is not one.
pub const MAX_FILE_BYTES: usize = 256 * 1024;
pub const MAX_NAME_CHARS: usize = 80;
/// Before the sample-rate check, which [`Curve::bands_at_or_above_nyquist`] makes per track.
pub const FREQ_RANGE: (f64, f64) = (1.0, 100_000.0);
pub const GAIN_RANGE: (f64, f64) = (-30.0, 30.0);
pub const Q_RANGE: (f64, f64) = (0.05, 50.0);
pub const PREAMP_RANGE: (f64, f64) = (-60.0, 12.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterType {
    /// Peaking (RBJ "peakingEQ"), from `PK` or `PEQ` with Q.
    #[serde(rename = "PK")]
    Peaking,
    /// Low shelf, RBJ cookbook with f0 = Fc (the half-gain point) and the given Q, from `LSC`.
    #[serde(rename = "LSC")]
    LowShelf,
    /// High shelf, RBJ cookbook with f0 = Fc (the half-gain point) and the given Q, from `HSC`.
    #[serde(rename = "HSC")]
    HighShelf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Band {
    /// Stable within its curve, so the UI can key rows and edits survive reordering.
    pub id: u32,
    pub enabled: bool,
    #[serde(rename = "type")]
    pub kind: FilterType,
    pub freq: f64,
    pub gain: f64,
    pub q: f64,
    /// The filter token as the source file spelled it (`PK`, `PEQ`, `LSC`, ...), kept so an
    /// imported band never silently changes identity. `None` for bands added in the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// What reaches the audio engine: a preamp and the bands in order. No playback volume in here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Curve {
    pub preamp: f64,
    pub bands: Vec<Band>,
}

/// Why a curve or one band is unusable. Band numbers are 1-based positions.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Invalid {
    #[error("preset name is empty")]
    EmptyName,
    #[error("preset name is longer than {MAX_NAME_CHARS} characters")]
    LongName,
    #[error("preamp {0} dB is outside {lo} to {hi} dB", lo = PREAMP_RANGE.0, hi = PREAMP_RANGE.1)]
    Preamp(f64),
    #[error("more than {MAX_BANDS} filters")]
    TooManyBands,
    #[error("two filters share id {0}")]
    DuplicateId(u32),
    #[error("filter {0}: frequency {1} Hz is outside {lo} to {hi} Hz", lo = FREQ_RANGE.0, hi = FREQ_RANGE.1)]
    Freq(usize, f64),
    #[error("filter {0}: gain {1} dB is outside {lo} to {hi} dB", lo = GAIN_RANGE.0, hi = GAIN_RANGE.1)]
    Gain(usize, f64),
    #[error("filter {0}: Q {1} is outside {lo} to {hi}", lo = Q_RANGE.0, hi = Q_RANGE.1)]
    Q(usize, f64),
}

pub(crate) fn within(v: f64, (lo, hi): (f64, f64)) -> bool {
    v.is_finite() && v >= lo && v <= hi
}

impl Band {
    /// `position` is 1-based, for the message.
    pub fn check(&self, position: usize) -> Result<(), Invalid> {
        if !within(self.freq, FREQ_RANGE) {
            return Err(Invalid::Freq(position, self.freq));
        }
        if !within(self.gain, GAIN_RANGE) {
            return Err(Invalid::Gain(position, self.gain));
        }
        if !within(self.q, Q_RANGE) {
            return Err(Invalid::Q(position, self.q));
        }
        Ok(())
    }
}

impl Curve {
    /// Everything [`dsp::filter_chain`] relies on. Run on every curve, whether it came from a
    /// file, the UI or the database, disabled bands included (they can be switched on later).
    pub fn validate(&self) -> Result<(), Invalid> {
        if !within(self.preamp, PREAMP_RANGE) {
            return Err(Invalid::Preamp(self.preamp));
        }
        if self.bands.len() > MAX_BANDS {
            return Err(Invalid::TooManyBands);
        }
        let mut ids = std::collections::HashSet::new();
        for (i, band) in self.bands.iter().enumerate() {
            band.check(i + 1)?;
            if !ids.insert(band.id) {
                return Err(Invalid::DuplicateId(band.id));
            }
        }
        Ok(())
    }

    /// Enabled bands, 1-based, whose frequency is at or above Nyquist for `sample_rate`. Such a
    /// curve cannot be applied faithfully at that rate (FFmpeg would quietly bypass the band), so
    /// the app bypasses the whole EQ for that track and says why.
    pub fn bands_at_or_above_nyquist(&self, sample_rate: f64) -> Vec<usize> {
        self.bands
            .iter()
            .enumerate()
            .filter(|(_, b)| b.enabled && b.freq >= sample_rate / 2.0)
            .map(|(i, _)| i + 1)
            .collect()
    }

    /// One more than the largest id, for a band added in the app.
    pub fn next_id(&self) -> u32 {
        self.bands.iter().map(|b| b.id + 1).max().unwrap_or(1)
    }
}

/// A preset name as stored: trimmed, non-empty, at most [`MAX_NAME_CHARS`].
pub fn check_name(name: &str) -> Result<String, Invalid> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Invalid::EmptyName);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(Invalid::LongName);
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn band(id: u32, kind: FilterType, freq: f64, gain: f64, q: f64) -> Band {
        Band { id, enabled: true, kind, freq, gain, q, source: None }
    }

    #[test]
    fn validate_guards_curves_from_anywhere() {
        let mut c = Curve {
            preamp: -6.0,
            bands: vec![
                band(1, FilterType::Peaking, 1000.0, 3.0, 1.2),
                band(2, FilterType::LowShelf, 105.0, 5.0, 0.71),
            ],
        };
        assert_eq!(c.validate(), Ok(()));
        c.bands[0].q = f64::NAN;
        assert!(matches!(c.validate(), Err(Invalid::Q(1, q)) if q.is_nan()));
        c.bands[0].q = 1.0;
        c.bands[1].freq = f64::INFINITY;
        assert!(matches!(c.validate(), Err(Invalid::Freq(2, _))));
        c.bands[1].freq = 105.0;
        c.bands[1].id = 1;
        assert_eq!(c.validate(), Err(Invalid::DuplicateId(1)));
        c.bands[1].id = 2;
        c.preamp = -61.0;
        assert_eq!(c.validate(), Err(Invalid::Preamp(-61.0)));
        // A disabled band is still validated: it can be switched on without another check.
        c.preamp = 0.0;
        c.bands[1].enabled = false;
        c.bands[1].gain = 31.0;
        assert_eq!(c.validate(), Err(Invalid::Gain(2, 31.0)));
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(check_name("  HE400se  ").unwrap(), "HE400se");
        assert_eq!(check_name(" "), Err(Invalid::EmptyName));
        assert_eq!(check_name(&"x".repeat(81)), Err(Invalid::LongName));
    }

    #[test]
    fn flags_bands_at_or_above_nyquist() {
        let mut c = Curve {
            preamp: 0.0,
            bands: vec![
                band(1, FilterType::HighShelf, 22_050.0, 2.0, 0.7),
                band(2, FilterType::Peaking, 100.0, 1.0, 1.0),
                band(3, FilterType::Peaking, 30_000.0, 1.0, 1.0),
            ],
        };
        assert_eq!(c.bands_at_or_above_nyquist(44_100.0), [1, 3]);
        assert_eq!(c.bands_at_or_above_nyquist(48_000.0), [3]);
        c.bands[2].enabled = false;
        assert_eq!(c.bands_at_or_above_nyquist(96_000.0), Vec::<usize>::new());
        assert_eq!(c.next_id(), 4);
    }

    #[test]
    fn serializes_types_as_apo_tokens() {
        let b = band(7, FilterType::LowShelf, 105.0, 5.0, 0.71);
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(
            json,
            r#"{"id":7,"enabled":true,"type":"LSC","freq":105.0,"gain":5.0,"q":0.71}"#
        );
        assert_eq!(serde_json::from_str::<Band>(&json).unwrap(), b);
    }
}
