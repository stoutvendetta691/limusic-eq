//! Strict reader for the Equalizer APO text subset that headphone presets use:
//!
//! ```text
//! Preamp: -6.0 dB
//! Filter 1: ON PK Fc 1000 Hz Gain 3.0 dB Q 1.20
//! Filter 2: ON LSC Fc 105 Hz Gain 5.0 dB Q 0.71
//! ```
//!
//! Either every line is understood and the whole curve comes back, or the caller gets every
//! problem with its line number. Nothing in between is ever applied. Supported: one `Preamp:`;
//! `Filter[ n]: ON|OFF` with `PK`/`PEQ`, `LSC` or `HSC` and `Fc`, `Gain`, `Q`; blank lines and
//! `#` comments; LF or CRLF; an optional UTF-8 BOM. Everything else, including switched-off filters
//! of unsupported types, is refused: `LS`/`HS` in every form, with or without a Q, and
//! fixed-slope shelves (their APO conversion is unverified), `BW Oct` widths, pass/notch/all-pass and `IIR` filters, and every
//! routing or control command (`Channel:`, `Include:`, `If:`, `Eval:` and so on). Text is only
//! read, never run.

use super::{within, Band, Curve, FilterType, Invalid, MAX_BANDS, MAX_FILE_BYTES, PREAMP_RANGE};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    /// 1-based; 0 for a problem with the file as a whole.
    pub line: usize,
    /// The field at fault (`Fc`, `Gain`, `Q`, `Preamp`, `type`), when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<&'static str>,
    pub message: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 {
            write!(f, "line {}: ", self.line)?;
        }
        f.write_str(&self.message)
    }
}

fn issue(line: usize, field: Option<&'static str>, message: impl Into<String>) -> Issue {
    Issue { line, field, message: message.into() }
}

/// Parse preset `bytes` (must be UTF-8, BOM allowed). Band ids are 1, 2, 3... in file order.
pub fn parse(bytes: &[u8]) -> Result<Curve, Vec<Issue>> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(vec![issue(0, None, "the file is too large to be a preset (over 256 KiB)")]);
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Err(vec![issue(0, None, "the file is not UTF-8 text")]);
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut issues = Vec::new();
    let mut preamp: Option<(usize, f64)> = None;
    let mut bands = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((head, rest)) = trimmed.split_once(':') else {
            issues.push(issue(line, None, format!("not a preset line: \"{}\"", clip(trimmed))));
            continue;
        };
        let mut words = head.split_whitespace();
        let command = words.next().unwrap_or("").to_ascii_lowercase();
        let number = words.next();
        match (command.as_str(), number, words.next()) {
            ("preamp", None, None) => match parse_preamp(rest) {
                Ok(db) => match preamp {
                    Some((first, _)) => issues.push(issue(
                        line,
                        Some("Preamp"),
                        format!("a second Preamp line (the first is on line {first}); keep one"),
                    )),
                    None => preamp = Some((line, db)),
                },
                Err(message) => issues.push(issue(line, Some("Preamp"), message)),
            },
            ("filter", n, None) if n.is_none_or(|n| n.parse::<u32>().is_ok()) => {
                match parse_filter(rest) {
                    Ok(mut band) => {
                        band.id = bands.len() as u32 + 1;
                        bands.push(band);
                    }
                    Err((field, message)) => issues.push(issue(line, field, message)),
                }
            }
            _ => issues.push(issue(
                line,
                None,
                format!("\"{}:\" lines are not supported", clip(head.trim())),
            )),
        }
    }
    if bands.len() > MAX_BANDS {
        issues.push(issue(0, None, Invalid::TooManyBands.to_string()));
    }
    if issues.is_empty() && bands.is_empty() {
        issues.push(issue(0, None, "no filters found"));
    }
    if issues.is_empty() {
        Ok(Curve { preamp: preamp.map_or(0.0, |(_, db)| db), bands })
    } else {
        Err(issues)
    }
}

fn clip(s: &str) -> String {
    let mut out: String = s.chars().take(40).collect();
    if s.chars().count() > 40 {
        out.push('…');
    }
    out
}

fn number(token: Option<&str>, what: &str) -> Result<f64, String> {
    let token = token.ok_or_else(|| format!("missing {what} value"))?;
    if token.contains(',') && token.replace(',', ".").parse::<f64>().is_ok() {
        return Err(format!(
            "{what} \"{token}\" uses a decimal comma; write it with a point ({})",
            token.replace(',', ".")
        ));
    }
    // Only plain decimals: `inf`, `NaN`, hex and exponents are not preset values.
    let plain = token.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
        && token.chars().any(|c| c.is_ascii_digit());
    match token.parse::<f64>() {
        Ok(v) if plain && v.is_finite() => Ok(v),
        _ => Err(format!("{what} \"{}\" is not a number", clip(token))),
    }
}

fn parse_preamp(rest: &str) -> Result<f64, String> {
    let mut t = rest.split_whitespace();
    let db = number(t.next(), "Preamp")?;
    match (t.next(), t.next()) {
        (None, None) => {}
        (Some(u), None) if u.eq_ignore_ascii_case("dB") => {}
        _ => return Err("expected \"Preamp: <number> dB\"".into()),
    }
    if !within(db, PREAMP_RANGE) {
        return Err(Invalid::Preamp(db).to_string());
    }
    Ok(db)
}

type FieldError = (Option<&'static str>, String);

fn parse_filter(rest: &str) -> Result<Band, FieldError> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let enabled = match tokens.first().map(|s| s.to_ascii_uppercase()).as_deref() {
        Some("ON") => true,
        Some("OFF") => false,
        _ => return Err((None, "expected ON or OFF after \"Filter:\"".into())),
    };
    let token = tokens.get(1).copied().unwrap_or("");
    let upper = token.to_ascii_uppercase();
    let kind = match upper.as_str() {
        "PK" | "PEQ" => Some(FilterType::Peaking),
        "LSC" => Some(FilterType::LowShelf),
        "HSC" => Some(FilterType::HighShelf),
        _ => None,
    };
    // `LSC 10.8 dB` / `LS 6dB`: a slope where `Fc` should be. Its APO meaning is unverified.
    let slope = tokens.get(2).filter(|t| !t.eq_ignore_ascii_case("Fc"));
    let Some(kind) = kind.filter(|_| slope.is_none()) else {
        let shown = match slope {
            Some(s) => format!("{token} {s}"),
            None => token.to_string(),
        };
        let hint = match upper.as_str() {
            "LS" | "HS" | "LSC" | "HSC" => {
                "; supported shelves are LSC or HSC with Fc, Gain and Q, for example \
                 \"ON LSC Fc 105 Hz Gain 5.5 dB Q 0.71\""
            }
            _ => "; supported types are PK, PEQ, LSC and HSC",
        };
        let state = if enabled { "" } else { " (even switched off, it would be lost)" };
        return Err((
            Some("type"),
            format!("filter type \"{}\" is not supported{hint}{state}", clip(&shown)),
        ));
    };
    let mut fc = None;
    let mut gain = None;
    let mut q = None;
    let mut i = 2;
    while i < tokens.len() {
        let key = tokens[i];
        let (field, slot, unit): (&'static str, &mut Option<f64>, &str) =
            match key.to_ascii_lowercase().as_str() {
                "fc" => ("Fc", &mut fc, "hz"),
                "gain" => ("Gain", &mut gain, "db"),
                "q" => ("Q", &mut q, ""),
                "bw" => {
                    return Err((
                        Some("Q"),
                        "bandwidth (BW Oct) is not supported; give the width as Q".into(),
                    ))
                }
                _ => return Err((None, format!("unexpected \"{}\"", clip(key)))),
            };
        if slot.is_some() {
            return Err((Some(field), format!("{field} is given twice")));
        }
        *slot = Some(number(tokens.get(i + 1).copied(), field).map_err(|m| (Some(field), m))?);
        i += 2;
        if !unit.is_empty() && tokens.get(i).is_some_and(|u| u.eq_ignore_ascii_case(unit)) {
            i += 1;
        }
    }
    let missing = |field: &'static str| (Some(field), format!("missing {field}"));
    let band = Band {
        id: 0,
        enabled,
        kind,
        freq: fc.ok_or_else(|| missing("Fc"))?,
        gain: gain.ok_or_else(|| missing("Gain"))?,
        q: q.ok_or_else(|| missing("Q"))?,
        source: Some(token.to_string()),
    };
    band.check(0).map_err(|e| {
        let field = match e {
            Invalid::Freq(..) => Some("Fc"),
            Invalid::Gain(..) => Some("Gain"),
            Invalid::Q(..) => Some("Q"),
            _ => None,
        };
        (field, e.to_string().replacen("filter 0: ", "", 1))
    })?;
    Ok(band)
}

/// `curve` as Equalizer APO text, the form [`parse`] reads back to the same values. Switched-off
/// bands are written `OFF`, and each band keeps the token its file spelled it with (`PEQ` stays
/// `PEQ`). Numbers are written in full (`{}` of the `f64`), so nothing is rounded on the way out.
pub fn write(curve: &Curve) -> String {
    let mut out = format!("Preamp: {} dB\n", curve.preamp);
    for (i, b) in curve.bands.iter().enumerate() {
        let token = b.source.as_deref().unwrap_or(match b.kind {
            FilterType::Peaking => "PK",
            FilterType::LowShelf => "LSC",
            FilterType::HighShelf => "HSC",
        });
        out += &format!(
            "Filter {}: {} {token} Fc {} Hz Gain {} dB Q {}\n",
            i + 1,
            if b.enabled { "ON" } else { "OFF" },
            b.freq,
            b.gain,
            b.q
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic numbers, not any real headphone preset.
    const SAMPLE: &str = "\u{feff}Preamp: -6.0 dB\r\n\
        Filter 1: ON PK Fc 1000 Hz Gain 3.0 dB Q 1.20\r\n\
        Filter 2: ON LSC Fc 105 Hz Gain 5.0 dB Q 0.71\r\n\
        Filter 3: OFF HSC Fc 9000 Hz Gain -2.0 dB Q 0.71\r\n";

    fn b(
        id: u32,
        enabled: bool,
        kind: FilterType,
        freq: f64,
        gain: f64,
        q: f64,
        src: &str,
    ) -> Band {
        Band { id, enabled, kind, freq, gain, q, source: Some(src.into()) }
    }

    #[test]
    fn imports_every_field_exactly() {
        assert_eq!(
            parse(SAMPLE.as_bytes()).unwrap(),
            Curve {
                preamp: -6.0,
                bands: vec![
                    b(1, true, FilterType::Peaking, 1000.0, 3.0, 1.2, "PK"),
                    b(2, true, FilterType::LowShelf, 105.0, 5.0, 0.71, "LSC"),
                    b(3, false, FilterType::HighShelf, 9000.0, -2.0, 0.71, "HSC"),
                ],
            }
        );
    }

    #[test]
    fn accepts_autoeq_and_rew_spellings() {
        let text = "# comment\n\n   Preamp:-4.2 dB\n\
            Filter: ON PEQ Fc 50 Hz Gain -1 dB Q 2\n\
            filter 12:   on   pk   fc 20000 hz gain +0.5 db q 0.05\n\
            Filter 3: ON HSC Fc 10000 Gain 2 Q 0.7\n\
            Filter 9:\tON\tLSC\tFc 30 Hz Gain 3.8 dB Q 0.71\n";
        let c = parse(text.as_bytes()).unwrap();
        assert_eq!(c.preamp, -4.2);
        assert_eq!(c.bands.len(), 4);
        assert_eq!(c.bands[1], b(2, true, FilterType::Peaking, 20000.0, 0.5, 0.05, "pk"));
        assert_eq!(c.bands[2].kind, FilterType::HighShelf);
        assert_eq!(c.bands[3].id, 4, "ids follow file order, not the file's own numbering");
    }

    #[test]
    fn missing_preamp_means_zero() {
        assert_eq!(parse(b"Filter: ON PK Fc 100 Hz Gain 1 dB Q 1\n").unwrap().preamp, 0.0);
    }

    #[test]
    fn twelve_active_bands_fit() {
        let text: String = (0..12)
            .map(|i| {
                format!(
                    "Filter {}: ON PK Fc {} Hz Gain {} dB Q 1.5\n",
                    i + 1,
                    50 * (i + 1),
                    (i % 5) - 2
                )
            })
            .collect();
        let c = parse(text.as_bytes()).unwrap();
        assert_eq!(c.bands.iter().filter(|b| b.enabled).count(), 12);
    }

    #[test]
    fn reports_each_bad_line_by_number() {
        let text = "Preamp: -6 dB\n\
            Filter 1: ON PK Fc 1000 Hz Gain 3 dB Q 1\n\
            Filter 2: ON LS Fc 100 Hz Gain 3 dB\n\
            Filter 3: ON LP Fc 8000 Hz\n\
            Filter 4: ON PK Fc 1000 Hz Gain 3 dB BW Oct 0.5\n\
            Channel: L\n\
            Filter 6: ON PK Fc NaN Hz Gain 3 dB Q 1\n\
            Filter 7: ON PK Fc 1e3 Hz Gain 3 dB Q 1\n\
            Filter 8: ON PK Fc 1000 Hz Gain 3 dB Q 0\n\
            Filter 9: ON LSC 10.8 dB Fc 300 Hz Gain 5 dB\n\
            Filter 10: ON PK Fc 1000 Hz Gain 3 dB\n\
            garbage\n\
            Filter 12: MAYBE PK Fc 1000 Hz Gain 3 dB Q 1\n\
            Include: other.txt\n\
            Filter 14: OFF NO Fc 50 Hz\n\
            Filter 15: ON PK Fc 1000 Hz Gain 1,5 dB Q 1\n\
            Preamp: -3 dB\n";
        let issues = parse(text.as_bytes()).unwrap_err();
        let lines: Vec<usize> = issues.iter().map(|e| e.line).collect();
        assert_eq!(lines, (3..=17).collect::<Vec<_>>());
        let at = |line: usize| issues.iter().find(|i| i.line == line).unwrap();
        assert!(at(3).message.contains("LSC or HSC"), "{}", at(3));
        assert_eq!(at(5).field, Some("Q"));
        assert!(at(6).message.contains("Channel"), "{}", at(6));
        assert_eq!(at(9).field, Some("Q"));
        assert_eq!(at(11).message, "missing Q");
        assert!(at(15).message.contains("switched off"), "{}", at(15));
        assert!(at(16).message.contains("(1.5)"), "{}", at(16));
        assert!(at(17).message.contains("line 1"), "{}", at(17));
    }

    #[test]
    fn refuses_empty_huge_binary_and_pathological_files() {
        assert!(parse(b"").is_err());
        assert!(parse(b"Preamp: -3 dB\n").is_err());
        assert!(parse(&vec![b'#'; MAX_FILE_BYTES + 1]).is_err());
        assert!(parse(&[0xff, 0xfe, b'P']).unwrap_err()[0].message.contains("UTF-8"));
        let many: String =
            (0..=MAX_BANDS).map(|_| "Filter: ON PK Fc 100 Hz Gain 1 dB Q 1\n").collect();
        assert!(parse(many.as_bytes()).unwrap_err()[0].message.contains("more than"));
        for bad in [
            "Preamp: -100 dB\nFilter: ON PK Fc 100 Hz Gain 1 dB Q 1\n",
            "Filter: ON PK Fc 100 Hz Gain 99 dB Q 1\n",
            "Filter: ON PK Fc 100 Hz Gain inf dB Q 1\n",
            "Filter: ON PK Fc 100 Hz Fc 200 Hz Gain 1 dB Q 1\n",
            "Filter: ON PK Fc 0 Hz Gain 1 dB Q 1\n",
            "Filter: ON PK Fc 100 Hz Gain 1 dB Q 51\n",
            "Filter: ON PK Fc 100 Hz Gain 1 dB Q 1 extra\n",
        ] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn write_reads_back_to_the_same_curve() {
        let text = "Preamp: -6.5 dB\nFilter 1: ON PEQ Fc 1000 Hz Gain -3.25 dB Q 1.41\n\
                    Filter 2: OFF LSC Fc 105 Hz Gain 5.5 dB Q 0.71\nFilter 3: ON HSC Fc 10000 Hz Gain 2 dB Q 0.7071\n";
        let curve = parse(text.as_bytes()).unwrap();
        let written = write(&curve);
        assert!(written.contains("Filter 1: ON PEQ Fc 1000 Hz Gain -3.25 dB Q 1.41"), "{written}");
        assert!(written.contains("Filter 2: OFF LSC"), "{written}");
        assert_eq!(parse(written.as_bytes()).unwrap(), curve);
        let mut app_made = curve.clone();
        app_made.bands.iter_mut().for_each(|b| b.source = None);
        assert!(write(&app_made).contains("Filter 1: ON PK Fc"));
        assert_eq!(
            parse(write(&app_made).as_bytes()).unwrap().bands[2].kind,
            FilterType::HighShelf
        );
    }
}
