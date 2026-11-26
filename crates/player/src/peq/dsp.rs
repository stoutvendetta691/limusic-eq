//! The DSP side of a [`Curve`]: the mpv filter it becomes, and an independent RBJ cookbook
//! reference used for the headroom estimate and as the yardstick in the response tests.

use super::{Band, Curve, FilterType};

impl FilterType {
    fn ffmpeg(self) -> &'static str {
        match self {
            Self::Peaking => "equalizer",
            Self::LowShelf => "lowshelf",
            Self::HighShelf => "highshelf",
        }
    }
}

/// The mpv `af` entry for `curve`, or `None` when it would not change the sound (no preamp and
/// no enabled band with gain). Labelled `@peq` so the chain owner can tell it apart.
///
/// Preamp first, for headroom, then the enabled bands in preset order. Every band runs in double
/// precision (`r=f64`): FFmpeg's float path is up to 0.13 dB off on a 20 Hz high-Q band, double is
/// within 3e-7 dB of [`response_db`]. FFmpeg computes the coefficients itself from the rate the
/// track actually decodes at, so the same string is right at 44.1, 48 or any other rate.
///
/// Deliberately no limiter: the preamp is the headroom control, and [`headroom`] tells the user
/// when it is not enough instead of anything adjusting their sound behind their back.
pub fn filter_chain(curve: &Curve) -> Option<String> {
    let mut graph = Vec::new();
    if curve.preamp != 0.0 {
        // Named so a preamp-only edit can be retuned with `af-command` too (see [`retune`]).
        graph.push(format!("volume@{PREAMP_FILTER}={}dB:precision=double", curve.preamp));
    }
    // A cookbook peak or shelf at 0 dB is exactly the identity, so leaving it out changes nothing.
    for b in curve.bands.iter().filter(|b| b.enabled && b.gain != 0.0) {
        // Named after the band's stable id so a value-only edit could retune it with `af-command`.
        graph.push(format!(
            "{}@b{}=f={}:t=q:w={}:g={}:r=f64",
            b.kind.ffmpeg(),
            b.id,
            b.freq,
            b.q,
            b.gain
        ));
    }
    if graph.is_empty() {
        return None;
    }
    let graph = graph.join(",");
    // Length quoting keeps mpv's option parser out of the graph's own commas and colons.
    Some(format!("@peq:lavfi=graph=%{}%{graph}", graph.len()))
}

/// The instance name of the preamp inside the `@peq` graph.
const PREAMP_FILTER: &str = "pre";

/// One live value change for a filter already running in the `@peq` graph: mpv's
/// `af-command peq <command> <argument> <target>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retune {
    /// The filter instance inside the graph, e.g. `equalizer@b3` or `volume@pre`.
    pub target: String,
    pub command: &'static str,
    pub argument: String,
}

/// One filter of a graph [`filter_chain`] wrote: its `name@id` and its options in order.
/// `name@id` and its `(key, value)` options, in order.
type GraphFilter<'a> = (&'a str, Vec<(&'a str, &'a str)>);

fn graph_filters(chain: &str) -> Option<Vec<GraphFilter<'_>>> {
    let graph = chain.strip_prefix("@peq:lavfi=graph=%")?;
    let (len, graph) = graph.split_once('%')?;
    if len.parse::<usize>().ok()? != graph.len() {
        return None;
    }
    graph
        .split(',')
        .map(|f| {
            let (target, options) = f.split_once('=')?;
            // A leading positional value (the preamp's `-6dB`) has the empty key.
            let options =
                options.split(':').map(|o| o.split_once('=').unwrap_or(("", o))).collect();
            Some((target, options))
        })
        .collect()
}

/// The live commands that turn the running graph `from` into `to`, or `None` when they differ
/// in more than values (a band added, removed, switched, retyped or reordered; the preamp or a
/// band crossing 0 dB, which [`filter_chain`] leaves out). `Some(vec![])` means nothing to do.
///
/// Only the values FFmpeg retunes in place are sent: `f`, `w` and `g` of `equalizer`, `lowshelf`
/// and `highshelf`, and `volume` of the preamp. Their coefficients are recomputed for the next
/// sample without rebuilding the graph, so a dragged band moves without a gap or a click, and the
/// rest of the chain (tempo, pitch, reverb) is never touched.
pub fn retune(from: &str, to: &str) -> Option<Vec<Retune>> {
    let (from, to) = (graph_filters(from)?, graph_filters(to)?);
    if from.len() != to.len() {
        return None;
    }
    let mut commands = Vec::new();
    for ((target, old), (new_target, new)) in from.iter().zip(&to) {
        let same_keys = old.len() == new.len() && old.iter().zip(new).all(|(a, b)| a.0 == b.0);
        if target != new_target || !same_keys {
            return None;
        }
        for ((key, before), (_, after)) in old.iter().zip(new) {
            if before == after {
                continue;
            }
            let command = match (target.split('@').next()?, *key) {
                ("equalizer" | "lowshelf" | "highshelf", "f") => "f",
                ("equalizer" | "lowshelf" | "highshelf", "w") => "w",
                ("equalizer" | "lowshelf" | "highshelf", "g") => "g",
                ("volume", "") => "volume",
                _ => return None,
            };
            commands.push(Retune {
                target: (*target).to_owned(),
                command,
                argument: (*after).to_owned(),
            });
        }
    }
    Some(commands)
}

/// RBJ Audio EQ Cookbook biquad `(b, a)`, unnormalized, for `band` at `sample_rate`.
pub fn coefficients(band: &Band, sample_rate: f64) -> ([f64; 3], [f64; 3]) {
    let a = 10f64.powf(band.gain / 40.0);
    let w0 = std::f64::consts::TAU * band.freq / sample_rate;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * band.q);
    let s = 2.0 * a.sqrt() * alpha;
    match band.kind {
        FilterType::Peaking => (
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        ),
        FilterType::LowShelf => (
            [
                a * ((a + 1.0) - (a - 1.0) * cos + s),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - s),
            ],
            [
                (a + 1.0) + (a - 1.0) * cos + s,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - s,
            ],
        ),
        FilterType::HighShelf => (
            [
                a * ((a + 1.0) + (a - 1.0) * cos + s),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - s),
            ],
            [
                (a + 1.0) - (a - 1.0) * cos + s,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - s,
            ],
        ),
    }
}

/// Whether the band's poles sit strictly inside the unit circle at `sample_rate` (the stability
/// triangle on the normalized denominator).
pub fn is_stable(band: &Band, sample_rate: f64) -> bool {
    let (_, a) = coefficients(band, sample_rate);
    let (a1, a2) = (a[1] / a[0], a[2] / a[0]);
    a.iter().all(|c| c.is_finite()) && a2.abs() < 1.0 && a1.abs() < 1.0 + a2
}

/// Magnitude response in dB of the whole curve (preamp plus enabled bands) at `freq`.
pub fn response_db(curve: &Curve, sample_rate: f64, freq: f64) -> f64 {
    let w = std::f64::consts::TAU * freq / sample_rate;
    let mut db = curve.preamp;
    for band in curve.bands.iter().filter(|b| b.enabled) {
        let (b, a) = coefficients(band, sample_rate);
        db += 20.0 * (magnitude(&b, w) / magnitude(&a, w)).log10();
    }
    db
}

/// |c0 + c1 z^-1 + c2 z^-2| on the unit circle at angle `w`.
fn magnitude(c: &[f64; 3], w: f64) -> f64 {
    let re = c[0] + c[1] * w.cos() + c[2] * (2.0 * w).cos();
    let im = -(c[1] * w.sin() + c[2] * (2.0 * w).sin());
    re.hypot(im)
}

/// Steady-state headroom estimate for the UI.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Headroom {
    /// Loudest point of the combined response, preamp included, 20 Hz to 20 kHz at 48 kHz.
    pub peak_db: f64,
    /// Where it is.
    pub peak_hz: f64,
    /// A preamp that would bring that peak to 0 dB, when the current one does not. Only ever
    /// offered, never applied.
    pub suggested_preamp: Option<f64>,
}

/// Peaks above this get the notice; below it the difference is inaudible rounding.
const HEADROOM_TOLERANCE_DB: f64 = 0.1;

/// How loud the curve gets anywhere in the audible band. This is a steady-state figure: it does
/// not prove that transients, or two crossfading decks summed, stay under full scale.
pub fn headroom(curve: &Curve) -> Headroom {
    let steps = 4000;
    let (peak_db, peak_hz) = (0..=steps)
        .map(|i| 20.0 * 1000f64.powf(i as f64 / steps as f64))
        .map(|f| (response_db(curve, 48_000.0, f), f))
        .fold((f64::NEG_INFINITY, 0.0), |m, x| if x.0 > m.0 { x } else { m });
    let suggested_preamp =
        (peak_db > HEADROOM_TOLERANCE_DB).then(|| ((curve.preamp - peak_db) * 10.0).floor() / 10.0);
    Headroom { peak_db, peak_hz, suggested_preamp }
}

#[cfg(test)]
mod tests {
    use super::super::tests::band;
    use super::*;

    fn curve(preamp: f64, bands: Vec<Band>) -> Curve {
        Curve { preamp, bands }
    }

    #[test]
    fn chain_puts_preamp_first_and_skips_what_does_nothing() {
        let mut c = curve(
            -6.0,
            vec![
                band(1, FilterType::Peaking, 1000.0, 3.0, 1.2),
                band(2, FilterType::LowShelf, 105.0, 5.0, 0.71),
                band(3, FilterType::HighShelf, 9000.0, 0.0, 0.71),
                band(4, FilterType::HighShelf, 9000.0, -2.0, 0.71),
            ],
        );
        c.bands[3].enabled = false;
        let graph = "volume@pre=-6dB:precision=double,\
            equalizer@b1=f=1000:t=q:w=1.2:g=3:r=f64,\
            lowshelf@b2=f=105:t=q:w=0.71:g=5:r=f64";
        assert_eq!(filter_chain(&c).unwrap(), format!("@peq:lavfi=graph=%{}%{graph}", graph.len()));
        assert_eq!(
            filter_chain(&curve(0.0, vec![band(1, FilterType::Peaking, 100.0, 0.0, 1.0)])),
            None
        );
        // A preamp alone still applies, as in APO.
        assert!(filter_chain(&curve(-3.0, vec![]))
            .unwrap()
            .ends_with("volume@pre=-3dB:precision=double"));
    }

    #[test]
    fn retune_sends_only_changed_values_and_refuses_new_shapes() {
        let bands = |g1: f64, f2: f64| {
            vec![
                band(1, FilterType::Peaking, 1000.0, g1, 1.2),
                band(2, FilterType::LowShelf, f2, 5.0, 0.71),
            ]
        };
        let chain = |c: &Curve| filter_chain(c).unwrap();
        let a = curve(-6.0, bands(3.0, 105.0));
        assert_eq!(retune(&chain(&a), &chain(&a)), Some(vec![]));

        let mut b = curve(-7.5, bands(-2.5, 90.0));
        b.bands[0].q = 2.0;
        let cmd = |target: &str, command, argument: &str| Retune {
            target: target.into(),
            command,
            argument: argument.into(),
        };
        assert_eq!(
            retune(&chain(&a), &chain(&b)).unwrap(),
            [
                cmd("volume@pre", "volume", "-7.5dB"),
                cmd("equalizer@b1", "w", "2"),
                cmd("equalizer@b1", "g", "-2.5"),
                cmd("lowshelf@b2", "f", "90"),
            ]
        );

        // Anything that changes which filters run needs a rebuild.
        let mut retyped = a.clone();
        retyped.bands[1].kind = FilterType::HighShelf;
        let mut off = a.clone();
        off.bands[0].enabled = false;
        let flat = curve(-6.0, bands(0.0, 105.0));
        let no_preamp = curve(0.0, bands(3.0, 105.0));
        let mut reordered = a.clone();
        reordered.bands.reverse();
        for other in [retyped, off, flat, no_preamp, reordered] {
            assert_eq!(retune(&chain(&a), &chain(&other)), None, "{other:?}");
        }
        assert_eq!(retune(&chain(&a), "@peq:lavfi=graph=%3%abc"), None);
        assert_eq!(retune("not a chain", &chain(&a)), None);
    }

    #[test]
    fn reference_response_hits_the_textbook_points() {
        let fs = 48_000.0;
        let one = |b: Band| curve(0.0, vec![b]);
        let pk = one(band(1, FilterType::Peaking, 1000.0, 6.0, 1.0));
        assert!((response_db(&pk, fs, 1000.0) - 6.0).abs() < 1e-9);
        // A cookbook shelf is at half its gain at Fc and reaches full gain far from it.
        let ls = one(band(1, FilterType::LowShelf, 100.0, 6.0, 0.71));
        assert!((response_db(&ls, fs, 100.0) - 3.0).abs() < 1e-9);
        assert!((response_db(&ls, fs, 5.0) - 6.0).abs() < 0.05);
        assert!(response_db(&ls, fs, 5000.0).abs() < 0.01);
        let hs = one(band(1, FilterType::HighShelf, 5000.0, -4.0, 0.71));
        assert!((response_db(&hs, fs, 5000.0) + 2.0).abs() < 1e-9);
        assert!(response_db(&hs, fs, 50.0).abs() < 0.01);
    }

    #[test]
    fn every_allowed_band_is_stable_below_nyquist() {
        for fs in [22_050.0, 44_100.0, 48_000.0, 96_000.0] {
            for kind in [FilterType::Peaking, FilterType::LowShelf, FilterType::HighShelf] {
                for freq in [1.0, 20.0, 1000.0, 0.49 * fs] {
                    for gain in [-30.0, -0.1, 0.1, 30.0] {
                        for q in [0.05, 0.71, 50.0] {
                            let b = band(1, kind, freq, gain, q);
                            assert!(is_stable(&b, fs), "{b:?} at {fs}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn headroom_suggests_but_never_applies() {
        let c = curve(
            -6.0,
            vec![
                band(1, FilterType::Peaking, 1000.0, 3.0, 1.2),
                band(2, FilterType::LowShelf, 105.0, 5.0, 0.71),
            ],
        );
        let h = headroom(&c);
        assert!(h.peak_db < 0.0 && h.peak_db > -2.0, "{h:?}");
        assert_eq!(h.suggested_preamp, None);
        let hot = curve(0.0, c.bands.clone());
        let h = headroom(&hot);
        assert!(h.peak_db > 4.9 && h.peak_hz < 100.0, "{h:?}");
        let suggestion = h.suggested_preamp.unwrap();
        assert!(suggestion <= -h.peak_db && suggestion > -h.peak_db - 0.11, "{h:?}");
        assert_eq!(hot.preamp, 0.0);
        let fixed = curve(suggestion, hot.bands.clone());
        assert_eq!(headroom(&fixed).suggested_preamp, None);
    }
}
