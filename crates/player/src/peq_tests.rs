//! The parametric EQ through real libmpv: rendered with `ao=pcm` to float samples and measured,
//! never inferred from the filter string. The yardstick is `peq::dsp::response_db`, an
//! independent RBJ cookbook implementation, not the graph generator.
use super::*;
use crate::peq::{apo, dsp, Curve};
use std::{collections::HashMap, path::Path, time::Instant};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/peq");

fn fixture(name: &str) -> Curve {
    apo::parse(&std::fs::read(Path::new(FIXTURES).join(name)).unwrap()).unwrap()
}

fn wait_for(label: &str, timeout: f64, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out: {label}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Stereo 32-bit float WAV at `rate`, the same `signal` on both channels.
fn float_wav(path: &Path, rate: u32, frames: usize, mut signal: impl FnMut(usize) -> f32) {
    let bytes = (frames * 8) as u32;
    let mut data = Vec::with_capacity(bytes as usize + 44);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(bytes + 36).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt \x10\0\0\0\x03\0\x02\0");
    data.extend_from_slice(&rate.to_le_bytes());
    data.extend_from_slice(&(rate * 8).to_le_bytes());
    data.extend_from_slice(b"\x08\0\x20\0data");
    data.extend_from_slice(&bytes.to_le_bytes());
    for n in 0..frames {
        let v = signal(n).to_le_bytes();
        data.extend_from_slice(&v);
        data.extend_from_slice(&v);
    }
    std::fs::write(path, data).unwrap();
}

/// Play `input` through a fresh player with `setup` applied, into raw float PCM at `rate`.
/// Returns (left, right).
fn render(
    dir: &Path,
    input: &Path,
    rate: u32,
    setup: impl FnOnce(&Player),
) -> (Vec<f64>, Vec<f64>) {
    let p = Player::new(dir.to_str().unwrap()).unwrap();
    let output = dir.join(format!("render-{}.pcm", rate));
    let _ = std::fs::remove_file(&output);
    let mpv = p.mpv();
    mpv.set_property("ao", "pcm").unwrap();
    mpv.set_property("ao-pcm-file", output.to_str().unwrap()).unwrap();
    mpv.set_property("ao-pcm-waveheader", false).unwrap();
    mpv.set_property("audio-format", "float").unwrap();
    mpv.set_property("audio-samplerate", rate as i64).unwrap();
    mpv.set_property("audio-channels", "stereo").unwrap();
    mpv.set_property("keep-open", true).unwrap();
    mpv.set_property("pause", true).unwrap();
    setup(&p);
    p.load(input.to_str().unwrap(), &HashMap::new(), None, None, false).unwrap();
    p.play().unwrap();
    wait_for("render EOF", 20.0, || p.mpv().get_property::<bool>("eof-reached").unwrap_or(false));
    p.stop().unwrap();
    wait_for("render unload", 2.0, || p.mpv().get_property::<String>("path").is_err());
    let raw = std::fs::read(&output).unwrap();
    let samples: Vec<f64> =
        raw.chunks_exact(4).map(|s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64).collect();
    (
        samples.iter().step_by(2).copied().collect(),
        samples.iter().skip(1).step_by(2).copied().collect(),
    )
}

/// |DFT| of `x` at `freq`, in dB, scaled by the input impulse height.
fn measured_db(x: &[f64], rate: f64, freq: f64, impulse: f64) -> f64 {
    // The impulse response has died away long before the render ends; skipping the silent tail
    // keeps these measurements from starving the real-time playback tests running beside them.
    let end = x.iter().rposition(|v| v.abs() > 1e-12).map_or(0, |i| i + 1);
    let w = std::f64::consts::TAU * freq / rate;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, v) in x[..end].iter().enumerate() {
        let (s, c) = (w * n as f64).sin_cos();
        re += v * c;
        im -= v * s;
    }
    20.0 * (re.hypot(im) / impulse).log10()
}

/// Log-spaced 20 Hz to 16 kHz, plus every band's own Fc and its ±1/(2Q)-octave edges.
fn probe_freqs(curve: &Curve) -> Vec<f64> {
    let mut f: Vec<f64> = (0..=240).map(|i| 20.0 * 800f64.powf(i as f64 / 240.0)).collect();
    for b in &curve.bands {
        let edge = 2f64.powf(1.0 / (2.0 * b.q).max(0.02));
        f.extend([b.freq, b.freq * edge, b.freq / edge]);
    }
    f.retain(|f| (20.0..=16_000.0).contains(f));
    f
}

const IMPULSE: f64 = 0.25;

/// Worst |measured - reference| in dB over [`probe_freqs`], and whether L and R were identical.
fn response_error(dir: &Path, curve: &Curve, rate: u32) -> (f64, bool) {
    let input = dir.join(format!("impulse-{rate}.wav"));
    float_wav(&input, rate, rate as usize * 2, |n| if n == 0 { IMPULSE as f32 } else { 0.0 });
    let chain = dsp::filter_chain(curve);
    let (left, right) = render(dir, &input, rate, |p| p.set_peq(chain).unwrap());
    assert!(left.len() >= rate as usize, "short render: {} samples", left.len());
    let worst = probe_freqs(curve)
        .into_iter()
        .map(|f| {
            (measured_db(&left, rate as f64, f, IMPULSE) - dsp::response_db(curve, rate as f64, f))
                .abs()
        })
        .fold(0.0, f64::max);
    (worst, left == right)
}

#[test]
fn rendered_response_matches_the_reference_at_44k1_and_48k() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["he400se-oratory1990-harman2018.txt", "synthetic-12-bands.txt"] {
        let curve = fixture(name);
        for rate in [44_100, 48_000] {
            let (worst, same) = response_error(dir.path(), &curve, rate);
            println!("{name} @ {rate} Hz: worst error {worst:.2e} dB");
            assert!(worst <= 0.5, "{name} @ {rate}: {worst} dB off the reference");
            // The spec's bar is 0.5 dB; the double-precision filters should do far better, and
            // a drift towards the bar would mean something changed underneath.
            assert!(worst < 0.01, "{name} @ {rate}: {worst} dB, expected well under 0.01");
            assert!(same, "{name} @ {rate}: left and right differ");
        }
    }
}

#[test]
fn single_band_types_match_individually() {
    use crate::peq::{Band, FilterType};
    let dir = tempfile::tempdir().unwrap();
    for (kind, freq, gain, q) in [
        (FilterType::Peaking, 1000.0, 6.0, 1.41),
        (FilterType::Peaking, 25.0, -9.0, 5.0),
        (FilterType::LowShelf, 105.0, 5.5, 0.71),
        (FilterType::LowShelf, 300.0, -6.0, 2.0),
        (FilterType::HighShelf, 10_000.0, 1.0, 0.71),
        (FilterType::HighShelf, 3000.0, -8.0, 0.4),
    ] {
        let curve = Curve {
            preamp: 0.0,
            bands: vec![Band { id: 1, enabled: true, kind, freq, gain, q, source: None }],
        };
        for rate in [44_100, 48_000] {
            let (worst, _) = response_error(dir.path(), &curve, rate);
            assert!(worst < 0.01, "{kind:?} {freq} Hz {gain} dB Q {q} @ {rate}: {worst} dB");
        }
    }
}

#[test]
fn eq_off_is_the_untouched_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("noise.wav");
    let mut seed = 1u32;
    float_wav(&input, 48_000, 48_000, |_| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    });
    let curve = fixture("he400se-oratory1990-harman2018.txt");
    let baseline = render(dir.path(), &input, 48_000, |_| {});
    let toggled = render(dir.path(), &input, 48_000, |p| {
        p.set_peq(dsp::filter_chain(&curve)).unwrap();
        p.set_peq(None).unwrap();
    });
    assert_eq!(baseline, toggled, "EQ off must leave the samples bit-identical");
    let on = render(dir.path(), &input, 48_000, |p| p.set_peq(dsp::filter_chain(&curve)).unwrap());
    assert_ne!(baseline, on, "the EQ did nothing");
}

#[test]
fn full_scale_tones_stay_under_the_estimated_peak() {
    let dir = tempfile::tempdir().unwrap();
    let curve = fixture("he400se-oratory1990-harman2018.txt");
    let headroom = dsp::headroom(&curve);
    assert_eq!(headroom.suggested_preamp, None, "{headroom:?}");
    let ceiling = 10f64.powf(headroom.peak_db / 20.0);
    for hz in [30.0, 105.0, 1900.0, 10_000.0, headroom.peak_hz] {
        let input = dir.path().join(format!("tone-{hz}.wav"));
        float_wav(&input, 48_000, 48_000, |n| {
            (std::f64::consts::TAU * hz * n as f64 / 48_000.0).sin() as f32
        });
        let chain = dsp::filter_chain(&curve);
        let (left, _) = render(dir.path(), &input, 48_000, |p| p.set_peq(chain).unwrap());
        // Skip the filters' start-up transient; steady state is what the estimate describes.
        let peak = left[4800..].iter().fold(0.0f64, |m, v| m.max(v.abs()));
        assert!(peak <= ceiling * 1.001 && peak <= 1.0, "{hz} Hz: peak {peak}, estimate {ceiling}");
    }
}

#[test]
fn eq_keeps_its_place_while_other_effects_change() {
    let dir = tempfile::tempdir().unwrap();
    let p = Player::new(dir.path().to_str().unwrap()).unwrap();
    let chain = dsp::filter_chain(&fixture("synthetic-12-bands.txt")).unwrap();
    let af = || p.mpv().get_property::<String>("af").unwrap();
    p.set_pitch(2).unwrap();
    p.set_peq(Some(chain.clone())).unwrap();
    assert!(af().contains("rubberband") && af().contains("@peq"), "{}", af());
    p.set_gain(Some(-4.0)).unwrap();
    p.set_speed(1.25).unwrap();
    let reverb = Reverb { enabled: true, ..Reverb::default() };
    p.set_playback_params(1.25, 2, reverb).unwrap();
    let now = af();
    assert!(
        now.contains("@peq") && now.contains("@reverb") && now.contains("volume=-4dB"),
        "{now}"
    );
    assert!(now.find("@reverb").unwrap() < now.find("@peq").unwrap(), "EQ must come last: {now}");
    assert_eq!(p.peq().as_deref(), Some(chain.as_str()));
    // And taking the EQ out leaves everything else exactly as it was.
    p.set_peq(None).unwrap();
    let without = af();
    p.set_peq(Some(chain)).unwrap();
    p.set_peq(None).unwrap();
    assert_eq!(af(), without);
    assert!(!without.contains("@peq") && without.contains("@reverb"), "{without}");
}

#[test]
fn rejected_eq_keeps_the_last_working_chain() {
    let dir = tempfile::tempdir().unwrap();
    let p = Player::new(dir.path().to_str().unwrap()).unwrap();
    let good = dsp::filter_chain(&fixture("he400se-oratory1990-harman2018.txt")).unwrap();
    p.set_peq(Some(good.clone())).unwrap();
    let before = p.mpv().get_property::<String>("af").unwrap();
    let graph = "equalizer=f=1000:t=q:w=1:g=3:no_such_option=1";
    let bad = format!("@peq:lavfi=graph=%{}%{graph}", graph.len());
    let err = p.set_peq(Some(bad)).unwrap_err();
    assert_eq!(err.left, PeqFallback::Previous);
    assert_eq!(p.peq().as_deref(), Some(good.as_str()));
    assert_eq!(p.mpv().get_property::<String>("af").unwrap(), before);
}

/// A player with both decks, pitch shifted and the 12-band EQ on, plus a second, different EQ.
fn player_with_effects(dir: &Path) -> (Player, String, String) {
    let p = Player::new(dir.to_str().unwrap()).unwrap();
    p.idle_mpv().unwrap();
    let first = dsp::filter_chain(&fixture("synthetic-12-bands.txt")).unwrap();
    let second = dsp::filter_chain(&fixture("he400se-oratory1990-harman2018.txt")).unwrap();
    p.set_pitch(2).unwrap();
    p.set_peq(Some(first.clone())).unwrap();
    (p, first, second)
}

fn refuse(p: &Player, when: impl Fn(usize, &AudioFilters) -> bool + Send + 'static) {
    *p.decks.refuse.lock().unwrap() = Some(Box::new(when));
}

#[test]
fn a_change_mpv_refuses_puts_the_old_chain_back() {
    let dir = tempfile::tempdir().unwrap();
    let (p, first, second) = player_with_effects(dir.path());
    let before = p.mpv().get_property::<String>("af").unwrap();
    let refused = second.clone();
    refuse(&p, move |_, af| af.peq.as_deref() == Some(refused.as_str()));
    let err = p.set_peq(Some(second)).unwrap_err();
    assert_eq!(err.left, PeqFallback::Previous, "{err}");
    assert_eq!(p.peq().as_deref(), Some(first.as_str()));
    assert_eq!(p.mpv().get_property::<String>("af").unwrap(), before);
}

#[test]
fn when_the_old_chain_cannot_go_back_the_eq_comes_off_and_the_rest_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (p, _, second) = player_with_effects(dir.path());
    refuse(&p, |_, af| af.peq.is_some());
    let err = p.set_peq(Some(second)).unwrap_err();
    assert_eq!(err.left, PeqFallback::EqOff, "{err}");
    assert_eq!(p.peq(), None);
    let af = p.mpv().get_property::<String>("af").unwrap();
    assert!(!af.contains("@peq") && af.contains("rubberband"), "{af}");
}

#[test]
fn when_nothing_can_be_installed_it_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (p, _, second) = player_with_effects(dir.path());
    refuse(&p, |_, _| true);
    let err = p.set_peq(Some(second)).unwrap_err();
    assert_eq!(err.left, PeqFallback::Unknown, "{err}");
    assert!(!p.peq_known());
}

/// The filter chain each deck reports, deck a first.
fn decks_af(p: &Player) -> Vec<String> {
    (0..2).filter_map(|d| p.decks.mpv(d)).map(|m| m.get_property::<String>("af").unwrap()).collect()
}

#[test]
fn a_second_deck_refusal_undoes_the_first_deck_too() {
    let dir = tempfile::tempdir().unwrap();
    let (p, first, second) = player_with_effects(dir.path());
    let before = decks_af(&p);
    assert_eq!(before.len(), 2);
    let refused = second.clone();
    // Deck a takes the new EQ; deck b refuses it.
    refuse(&p, move |deck, af| deck == 1 && af.peq.as_deref() == Some(refused.as_str()));
    let err = p.set_peq(Some(second)).unwrap_err();
    assert_eq!(err.left, PeqFallback::Previous, "{err}");
    assert_eq!(decks_af(&p), before, "deck a must not keep the refused EQ");
    assert_eq!(p.peq().as_deref(), Some(first.as_str()));
    assert!(p.peq_known());
}

#[test]
fn a_second_deck_that_will_not_go_back_takes_both_decks_to_eq_off() {
    let dir = tempfile::tempdir().unwrap();
    let (p, _, second) = player_with_effects(dir.path());
    refuse(&p, |deck, af| deck == 1 && af.peq.is_some());
    let err = p.set_peq(Some(second)).unwrap_err();
    assert_eq!(err.left, PeqFallback::EqOff, "{err}");
    for af in decks_af(&p) {
        assert!(!af.contains("@peq") && af.contains("rubberband"), "{af}");
    }
    assert!(p.peq_known());
}

#[test]
fn after_an_unknown_state_reselecting_the_old_eq_really_reinstalls_it() {
    let dir = tempfile::tempdir().unwrap();
    let (p, first, second) = player_with_effects(dir.path());
    // Deck b refuses everything, so deck a ends up wherever the last attempt (EQ off) left it.
    refuse(&p, |deck, _| deck == 1);
    let err = p.set_peq(Some(second)).unwrap_err();
    assert_eq!(err.left, PeqFallback::Unknown, "{err}");
    assert!(!p.peq_known());
    // The record still says `first`, but deck a is not running it.
    assert_eq!(p.peq().as_deref(), Some(first.as_str()));
    assert!(!decks_af(&p)[0].contains(&first));

    // Asking for that same EQ again must install it, not report success from the record.
    *p.decks.refuse.lock().unwrap() = None;
    p.set_peq(Some(first.clone())).unwrap();
    assert!(p.peq_known());
    for af in decks_af(&p) {
        assert!(af.contains(&first) && af.contains("rubberband"), "{af}");
    }
    assert!(!p.peq_confirmed(&first), "nothing is playing, so nothing is heard yet");
}

#[test]
fn while_unknown_a_failed_retry_stays_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let (p, first, second) = player_with_effects(dir.path());
    refuse(&p, |deck, _| deck == 1);
    assert_eq!(p.set_peq(Some(second)).unwrap_err().left, PeqFallback::Unknown);
    assert_eq!(p.set_peq(Some(first)).unwrap_err().left, PeqFallback::Unknown);
    assert!(!p.peq_known());
}

/// [`render`], with `live` run once the file is open and its audio chain built (paused before
/// the first sample is written), so it acts on a running graph the way a drag in the app does.
fn render_live(
    dir: &Path,
    input: &Path,
    rate: u32,
    setup: impl FnOnce(&Player),
    live: impl FnOnce(&Player),
) -> (Vec<f64>, Vec<f64>) {
    let p = Player::new(dir.to_str().unwrap()).unwrap();
    let output = dir.join(format!("render-live-{}.pcm", rate));
    let _ = std::fs::remove_file(&output);
    let mpv = p.mpv();
    mpv.set_property("ao", "pcm").unwrap();
    mpv.set_property("ao-pcm-file", output.to_str().unwrap()).unwrap();
    mpv.set_property("ao-pcm-waveheader", false).unwrap();
    mpv.set_property("audio-format", "float").unwrap();
    mpv.set_property("audio-samplerate", rate as i64).unwrap();
    mpv.set_property("audio-channels", "stereo").unwrap();
    mpv.set_property("keep-open", true).unwrap();
    mpv.set_property("pause", true).unwrap();
    setup(&p);
    p.load(input.to_str().unwrap(), &HashMap::new(), None, None, false).unwrap();
    wait_for("audio chain", 10.0, || p.mpv().get_property::<MpvNode>("audio-out-params").is_ok());
    live(&p);
    p.play().unwrap();
    wait_for("render EOF", 20.0, || p.mpv().get_property::<bool>("eof-reached").unwrap_or(false));
    p.stop().unwrap();
    wait_for("render unload", 2.0, || p.mpv().get_property::<String>("path").is_err());
    let raw = std::fs::read(&output).unwrap();
    let samples: Vec<f64> =
        raw.chunks_exact(4).map(|s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64).collect();
    (
        samples.iter().step_by(2).copied().collect(),
        samples.iter().skip(1).step_by(2).copied().collect(),
    )
}

#[test]
fn tune_retunes_a_running_graph_in_place() {
    use crate::peq::{Band, FilterType};
    let dir = tempfile::tempdir().unwrap();
    let rate = 48_000;
    let input = dir.path().join("impulse-live.wav");
    // The impulse five seconds in: with the untimed `pcm` output, mpv has already filtered well
    // over a second into its buffers by the time the paused deck reports a running chain. A real
    // audio device buffers about 0.2 s, which is how soon a change is heard in the app.
    let at = rate as usize * 5;
    float_wav(&input, rate, rate as usize * 8, |n| if n == at { IMPULSE as f32 } else { 0.0 });
    let band =
        |id, kind, freq, gain, q| Band { id, enabled: true, kind, freq, gain, q, source: None };
    let from = Curve {
        preamp: -3.0,
        bands: vec![
            band(1, FilterType::Peaking, 1000.0, 6.0, 1.0),
            band(2, FilterType::LowShelf, 105.0, 4.0, 0.71),
        ],
    };
    // Every retunable value moves: preamp, and each band's frequency, gain and Q.
    let to = Curve {
        preamp: -7.5,
        bands: vec![
            band(1, FilterType::Peaking, 2500.0, -9.0, 4.0),
            band(2, FilterType::LowShelf, 60.0, 8.5, 1.2),
        ],
    };
    let (installed, wanted) = (dsp::filter_chain(&from).unwrap(), dsp::filter_chain(&to).unwrap());
    let mut after = None;
    let (left, right) = render_live(
        dir.path(),
        &input,
        rate,
        |p| p.set_peq(Some(installed.clone())).unwrap(),
        |p| {
            p.tune_peq(Some(wanted.clone())).unwrap();
            after = Some((
                p.mpv().get_property::<String>("af").unwrap(),
                p.peq(),
                p.peq_confirmed(&wanted),
            ));
        },
    );
    let (af, peq, confirmed) = after.unwrap();
    // Retuned, not rebuilt: mpv's option still names the graph the deck was built from.
    assert!(af.contains("f=1000") && !af.contains("f=2500"), "chain was rebuilt: {af}");
    assert_eq!(peq.as_deref(), Some(wanted.as_str()));
    assert!(confirmed, "the retuned EQ should count as heard");
    let worst = probe_freqs(&to)
        .into_iter()
        .map(|f| {
            (measured_db(&left, rate as f64, f, IMPULSE) - dsp::response_db(&to, rate as f64, f))
                .abs()
        })
        .fold(0.0, f64::max);
    assert!(worst < 0.01, "retuned response is {worst} dB off the new curve");
    assert_eq!(left, right);
}

/// A drag is many retunes in a row. A value that moves away and comes back to what the graph
/// was built with must be sent again, and a band dragged through 0 dB (which the chain leaves out)
/// must go silent in the running graph rather than force a rebuild.
#[test]
fn successive_retunes_land_on_the_last_curve() {
    use crate::peq::{Band, FilterType};
    let dir = tempfile::tempdir().unwrap();
    let rate = 48_000;
    let input = dir.path().join("impulse-steps.wav");
    // Five seconds in, for the same reason as in `tune_retunes_a_running_graph_in_place`.
    let at = rate as usize * 5;
    float_wav(&input, rate, rate as usize * 8, |n| if n == at { IMPULSE as f32 } else { 0.0 });
    let band =
        |id, kind, freq, gain, q| Band { id, enabled: true, kind, freq, gain, q, source: None };
    let curve = |preamp, g1, f2, g2, g3| Curve {
        preamp,
        bands: vec![
            band(1, FilterType::Peaking, 1000.0, g1, 1.0),
            band(2, FilterType::LowShelf, f2, g2, 0.71),
            band(3, FilterType::HighShelf, 8000.0, g3, 0.71),
        ],
    };
    let installed = curve(-4.0, 6.0, 105.0, 4.0, 2.0);
    let steps = [
        curve(-6.0, 3.0, 80.0, 1.5, 2.0),
        curve(-6.0, 0.0, 80.0, 0.0, 2.5), // bands 1 and 2 through 0 dB
        curve(0.0, 6.0, 105.0, 0.0, 2.5), // band 1 and the preamp back where they were built
    ];
    let last = steps.last().unwrap().clone();
    let wanted = dsp::filter_chain(&last).unwrap();
    let built = dsp::filter_chain(&installed).unwrap();
    let mut after = None;
    let (left, right) = render_live(
        dir.path(),
        &input,
        rate,
        |p| p.set_peq(Some(built.clone())).unwrap(),
        |p| {
            for step in &steps {
                p.tune_peq(dsp::filter_chain(step)).unwrap();
            }
            after = Some((p.mpv().get_property::<String>("af").unwrap(), p.peq_confirmed(&wanted)));
        },
    );
    let (af, confirmed) = after.unwrap();
    assert!(af.contains(&built), "chain was rebuilt: {af}");
    assert!(confirmed, "the retuned EQ should count as heard");
    let worst = probe_freqs(&last)
        .into_iter()
        .chain([105.0, 80.0])
        .map(|f| {
            (measured_db(&left, rate as f64, f, IMPULSE) - dsp::response_db(&last, rate as f64, f))
                .abs()
        })
        .fold(0.0, f64::max);
    assert!(worst < 0.01, "response after the steps is {worst} dB off the last curve");
    assert_eq!(left, right);
}

#[test]
fn tune_falls_back_to_a_full_install_when_the_shape_changes() {
    use crate::peq::{Band, FilterType};
    let dir = tempfile::tempdir().unwrap();
    let rate = 48_000;
    let input = dir.path().join("impulse-shape.wav");
    // The impulse five seconds in: with the untimed `pcm` output, mpv has already filtered well
    // over a second into its buffers by the time the paused deck reports a running chain. A real
    // audio device buffers about 0.2 s, which is how soon a change is heard in the app.
    let at = rate as usize * 5;
    float_wav(&input, rate, rate as usize * 8, |n| if n == at { IMPULSE as f32 } else { 0.0 });
    let band =
        |id, kind, freq, gain, q| Band { id, enabled: true, kind, freq, gain, q, source: None };
    let from = Curve { preamp: -3.0, bands: vec![band(1, FilterType::Peaking, 1000.0, 6.0, 1.0)] };
    let to = Curve {
        preamp: -3.0,
        bands: vec![
            band(1, FilterType::HighShelf, 1000.0, 6.0, 1.0),
            band(2, FilterType::Peaking, 200.0, -4.0, 2.0),
        ],
    };
    let wanted = dsp::filter_chain(&to).unwrap();
    let mut af = String::new();
    let (left, _) = render_live(
        dir.path(),
        &input,
        rate,
        |p| p.set_peq(dsp::filter_chain(&from)).unwrap(),
        |p| {
            p.tune_peq(Some(wanted.clone())).unwrap();
            af = p.mpv().get_property::<String>("af").unwrap();
        },
    );
    assert!(af.contains("highshelf@b1") && af.contains("equalizer@b2"), "not reinstalled: {af}");
    let worst = probe_freqs(&to)
        .into_iter()
        .map(|f| {
            (measured_db(&left, rate as f64, f, IMPULSE) - dsp::response_db(&to, rate as f64, f))
                .abs()
        })
        .fold(0.0, f64::max);
    assert!(worst < 0.01, "reinstalled response is {worst} dB off");
}

#[test]
fn tune_on_a_cold_deck_only_updates_the_option() {
    let dir = tempfile::tempdir().unwrap();
    let p = Player::new(dir.path().to_str().unwrap()).unwrap();
    let curve = fixture("synthetic-12-bands.txt");
    let mut tuned = curve.clone();
    tuned.preamp -= 1.0;
    tuned.bands[0].gain += 0.5;
    let (a, b) = (dsp::filter_chain(&curve).unwrap(), dsp::filter_chain(&tuned).unwrap());
    p.set_peq(Some(a)).unwrap();
    let probes = FILTER_PROBES.get();
    p.tune_peq(Some(b.clone())).unwrap();
    assert_eq!(FILTER_PROBES.get(), probes, "a value-only change must not spawn a probe instance");
    assert_eq!(p.peq().as_deref(), Some(b.as_str()));
    assert!(p.mpv().get_property::<String>("af").unwrap().contains(&b));
    // Turning it off is never a retune.
    p.tune_peq(None).unwrap();
    assert_eq!(p.peq(), None);
}

/// 32-bit float WAV at `rate` with one entry of `channels` per channel (all the same length).
fn float_wav_channels(path: &Path, rate: u32, channels: &[Vec<f32>]) {
    let count = channels.len() as u16;
    let frames = channels[0].len();
    let bytes = (frames * 4 * channels.len()) as u32;
    let mut data = Vec::with_capacity(bytes as usize + 44);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(bytes + 36).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt \x10\0\0\0\x03\0");
    data.extend_from_slice(&count.to_le_bytes());
    data.extend_from_slice(&rate.to_le_bytes());
    data.extend_from_slice(&(rate * 4 * count as u32).to_le_bytes());
    data.extend_from_slice(&(4 * count).to_le_bytes());
    data.extend_from_slice(b"\x20\0data");
    data.extend_from_slice(&bytes.to_le_bytes());
    for n in 0..frames {
        for channel in channels {
            data.extend_from_slice(&channel[n].to_le_bytes());
        }
    }
    std::fs::write(path, data).unwrap();
}

/// Two different noises, so a swap can't pass by accident.
fn noise_pair(frames: usize) -> Vec<Vec<f32>> {
    [7u32, 1_234_567].iter().map(|&start| {
        let mut seed = start;
        (0..frames)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect()
    })
    .collect()
}

#[test]
fn channel_swap_moves_every_sample_bit_for_bit() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("pair.wav");
    float_wav_channels(&input, 48_000, &noise_pair(48_000));
    let (left, right) = render(dir.path(), &input, 48_000, |_| {});
    assert_ne!(left, right);
    let swapped = render(dir.path(), &input, 48_000, |p| p.set_channel_swap(true).unwrap());
    assert!(swapped.0 == right && swapped.1 == left, "the swap changed sample values");
    // Off again is the untouched baseline.
    let toggled = render(dir.path(), &input, 48_000, |p| {
        p.set_channel_swap(true).unwrap();
        p.set_channel_swap(false).unwrap();
    });
    assert!(toggled == (left, right), "swap off must leave the samples bit-identical");
}

#[test]
fn channel_swap_with_the_eq_is_the_eq_on_swapped_input() {
    let dir = tempfile::tempdir().unwrap();
    let pair = noise_pair(48_000);
    let input = dir.path().join("pair.wav");
    float_wav_channels(&input, 48_000, &pair);
    let swapped_input = dir.path().join("swapped.wav");
    float_wav_channels(&swapped_input, 48_000, &[pair[1].clone(), pair[0].clone()]);
    let chain = dsp::filter_chain(&fixture("synthetic-12-bands.txt"));
    let expected = render(dir.path(), &swapped_input, 48_000, |p| p.set_peq(chain.clone()).unwrap());
    let both = render(dir.path(), &input, 48_000, |p| {
        p.set_peq(chain.clone()).unwrap();
        p.set_channel_swap(true).unwrap();
    });
    assert!(both == expected, "swap plus EQ differs from the EQ on swapped input");
}

#[test]
fn channel_swap_plays_mono_files() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("mono.wav");
    float_wav_channels(&input, 48_000, &noise_pair(48_000)[..1]);
    let plain = render(dir.path(), &input, 48_000, |_| {});
    let swapped = render(dir.path(), &input, 48_000, |p| p.set_channel_swap(true).unwrap());
    assert!(!plain.0.is_empty() && plain.0 == plain.1);
    assert!(swapped == plain, "a mono file must sound the same with the swap on");
}

#[test]
fn channel_swap_sits_before_the_eq_and_keeps_other_effects() {
    let dir = tempfile::tempdir().unwrap();
    let (p, first, _) = player_with_effects(dir.path());
    let af = || p.mpv().get_property::<String>("af").unwrap();
    let before = af();
    p.set_channel_swap(true).unwrap();
    assert!(p.channel_swap());
    let now = af();
    assert!(now.contains("@swap") && now.contains("rubberband"), "{now}");
    assert!(now.find("@swap").unwrap() < now.find("@peq").unwrap(), "swap must precede the EQ: {now}");
    p.set_peq(None).unwrap();
    p.set_peq(Some(first)).unwrap();
    assert!(af().contains("@swap"), "EQ changes must keep the swap: {}", af());
    p.set_channel_swap(false).unwrap();
    assert_eq!(af(), before);
}
