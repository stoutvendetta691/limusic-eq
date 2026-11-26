//! AutoEQ headphone search for the parametric EQ.
//!
//! AutoEQ (github.com/jaakkopasanen/AutoEq) publishes a correction for thousands of headphones,
//! each as an Equalizer APO `ParametricEQ.txt` in exactly the subset `player::peq::apo` reads.
//! Its `results/INDEX.md` lists them all, one line each:
//!
//! ```text
//! - [HIFIMAN HE400se](./oratory1990/over-ear/HIFIMAN%20HE400se) by oratory1990
//! - [HIFIMAN HE400se](./crinacle/GRAS%2043AG-7%20over-ear/HIFIMAN%20HE400se) by crinacle on GRAS 43AG-7
//! ```
//!
//! The index is fetched once a session (about 850 KB) and searched here. A preset is fetched only
//! for a path that is in that index, so the window can never make this fetch an arbitrary URL,
//! and its text goes through the same strict importer and preview as a file the user picked:
//! nothing is applied until they confirm it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use player::peq::MAX_FILE_BYTES;
use serde::Serialize;
use tokio::sync::Mutex;

const RESULTS: &str = "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results/";
/// Long enough for one listening session; AutoEQ adds headphones every few weeks.
const INDEX_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// The index is under 1 MB today. Anything far larger is not it.
const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;
const MAX_RESULTS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// The headphone, as AutoEQ names it.
    pub name: String,
    /// Who measured it (`oratory1990`, `crinacle`, ...).
    pub source: String,
    /// The measurement rig, when the source used more than one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rig: Option<String>,
    /// The folder under `results/`, percent-encoded as the index has it. The key the window
    /// sends back to fetch this entry.
    pub path: String,
}

impl Entry {
    /// "HIFIMAN HE400se (oratory1990)", the name an import gets.
    pub fn label(&self) -> String {
        match &self.rig {
            Some(rig) => format!("{} ({}, {rig})", self.name, self.source),
            None => format!("{} ({})", self.name, self.source),
        }
    }

    /// `<path>/<last segment> ParametricEQ.txt` under [`RESULTS`].
    fn preset_url(&self) -> Option<reqwest::Url> {
        let folder = self.path.strip_prefix("./")?;
        let last = folder.rsplit('/').next()?;
        let url = reqwest::Url::parse(RESULTS)
            .ok()?
            .join(&format!("{folder}/{last}%20ParametricEQ.txt"))
            .ok()?;
        url.as_str().starts_with(RESULTS).then_some(url)
    }
}

/// A folder link is used only if it is a plain relative path of percent-encoded segments: no
/// scheme, query, fragment, `..` or empty segment, so joining it can only land under `results/`.
fn safe_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("./") else { return false };
    !rest.is_empty()
        && rest.split('/').all(|seg| {
            // URLs treat `%2e` as a dot, so `%2e%2e` would climb out of `results/` too.
            let dots = seg.to_ascii_lowercase().replace("%2e", ".");
            !seg.is_empty()
                && dots != "."
                && dots != ".."
                && seg.chars().all(|c| c.is_ascii_alphanumeric() || "%-_.~()!'*,+&=@$".contains(c))
        })
}

/// Every usable line of `INDEX.md`. Lines that do not have the expected shape are skipped.
pub fn parse_index(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("- [")?;
            let (name, rest) = rest.split_once("](")?;
            // The link itself can hold parentheses ("1MORE Aero (ANC Off)"), so its end is the
            // last ") by " on the line.
            let end = rest.rfind(") by ")?;
            let (path, by) = (&rest[..end], &rest[end + ") by ".len()..]);
            let (source, rig) = match by.split_once(" on ") {
                Some((s, r)) => (s.trim(), Some(r.trim().to_owned())),
                None => (by.trim(), None),
            };
            (!name.trim().is_empty() && !source.is_empty() && safe_path(path)).then(|| Entry {
                name: name.trim().to_owned(),
                source: source.to_owned(),
                rig,
                path: path.to_owned(),
            })
        })
        .collect()
}

fn fold(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Entries whose name (or measurer) contains every word of `query`, best first: names that
/// start with the query, then names containing it whole, then the rest; ties keep index order.
pub fn search<'a>(entries: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let q = fold(query);
    if q.is_empty() {
        return vec![];
    }
    let words: Vec<&str> = q.split(' ').collect();
    let mut hits: Vec<(u8, usize, &Entry)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let name = fold(&e.name);
            let hay = format!("{name} {}", fold(&e.source));
            if !words.iter().all(|w| hay.contains(w)) {
                return None;
            }
            let rank = if name.starts_with(&q) {
                0
            } else if name.contains(&q) {
                1
            } else {
                2
            };
            Some((rank, i, e))
        })
        .collect();
    hits.sort_by_key(|(rank, i, _)| (*rank, *i));
    hits.into_iter().take(MAX_RESULTS).map(|(_, _, e)| e).collect()
}

/// Read at most `limit + 1` bytes, so the caller can tell "too big" from "exactly the limit".
async fn bounded_get(url: reqwest::Url, limit: usize) -> Result<Vec<u8>, String> {
    let mut resp = crate::http::client()
        .get(url)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("AutoEQ could not be reached ({e})"))?;
    let mut bytes = Vec::new();
    while let Some(chunk) =
        resp.chunk().await.map_err(|e| format!("AutoEQ download failed ({e})"))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > limit {
            bytes.truncate(limit + 1);
            break;
        }
    }
    Ok(bytes)
}

#[derive(Default)]
pub struct AutoEq {
    index: Mutex<Option<(Instant, Arc<Vec<Entry>>)>>,
}

impl AutoEq {
    async fn index(&self) -> Result<Arc<Vec<Entry>>, String> {
        let mut cached = self.index.lock().await;
        if let Some((at, entries)) = cached.as_ref() {
            if at.elapsed() < INDEX_TTL {
                return Ok(entries.clone());
            }
        }
        let url = reqwest::Url::parse(RESULTS)
            .and_then(|u| u.join("INDEX.md"))
            .map_err(|e| e.to_string())?;
        let bytes = bounded_get(url, MAX_INDEX_BYTES).await?;
        if bytes.len() > MAX_INDEX_BYTES {
            return Err("The AutoEQ index is unexpectedly large; not using it".into());
        }
        let entries = parse_index(&String::from_utf8_lossy(&bytes));
        if entries.is_empty() {
            return Err("The AutoEQ index could not be read".into());
        }
        let entries = Arc::new(entries);
        *cached = Some((Instant::now(), entries.clone()));
        Ok(entries)
    }

    pub async fn search(&self, query: &str) -> Result<Vec<Entry>, String> {
        let index = self.index().await?;
        Ok(search(&index, query).into_iter().cloned().collect())
    }

    /// The preset text for an entry of the index, with the name an import should get. Bounded
    /// like a picked file: one byte over [`MAX_FILE_BYTES`] and the importer refuses it.
    pub async fn fetch(&self, path: &str) -> Result<(Entry, Vec<u8>, String), String> {
        let index = self.index().await?;
        let entry = index
            .iter()
            .find(|e| e.path == path)
            .cloned()
            .ok_or("That headphone is not in the AutoEQ index any more; search again")?;
        let url = entry.preset_url().ok_or("That AutoEQ entry has an unusable address")?;
        let bytes = bounded_get(url.clone(), MAX_FILE_BYTES).await?;
        Ok((entry, bytes, url.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = "# Index\n\
        This is a list of all equalization profiles.\n\
        \n\
        - [HIFIMAN HE400se](./oratory1990/over-ear/HIFIMAN%20HE400se) by oratory1990\n\
        - [HIFIMAN HE400se](./crinacle/GRAS%2043AG-7%20over-ear/HIFIMAN%20HE400se) by crinacle on GRAS 43AG-7\n\
        - [1MORE Aero (ANC Off)](./HypetheSonics/GRAS%20RA0045%20in-ear/1MORE%20Aero%20(ANC%20Off)) by HypetheSonics on GRAS RA0045\n\
        - [Sneaky](./../../elsewhere) by nobody\n\
        - [Absolute](https://example.com/x) by nobody\n\
        - [Query](./a/b?x=1) by nobody\n\
        - [Sennheiser HD 600](./oratory1990/over-ear/Sennheiser%20HD%20600) by oratory1990\n\
        not a list line\n";

    #[test]
    fn index_lines_parse_and_unsafe_links_are_dropped() {
        let entries = parse_index(INDEX);
        let names: Vec<_> = entries.iter().map(|e| e.label()).collect();
        assert_eq!(
            names,
            [
                "HIFIMAN HE400se (oratory1990)",
                "HIFIMAN HE400se (crinacle, GRAS 43AG-7)",
                "1MORE Aero (ANC Off) (HypetheSonics, GRAS RA0045)",
                "Sennheiser HD 600 (oratory1990)",
            ]
        );
        assert_eq!(
            entries[2].path,
            "./HypetheSonics/GRAS%20RA0045%20in-ear/1MORE%20Aero%20(ANC%20Off)"
        );
    }

    #[test]
    fn preset_urls_stay_under_results() {
        let entries = parse_index(INDEX);
        assert_eq!(
            entries[0].preset_url().unwrap().as_str(),
            "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results/oratory1990/over-ear/\
             HIFIMAN%20HE400se/HIFIMAN%20HE400se%20ParametricEQ.txt"
        );
        assert!(entries[2]
            .preset_url()
            .unwrap()
            .as_str()
            .ends_with("1MORE%20Aero%20(ANC%20Off)%20ParametricEQ.txt"));
        for bad in [
            "../x",
            "./a/../b",
            "./a//b",
            "./a/b?c",
            "./a/b#c",
            "https://x/y",
            "./",
            "./a/%2e%2e\\b",
            "./a/%2E%2e/b",
            "./a/.%2e/b",
        ] {
            assert!(!safe_path(bad), "{bad}");
        }
    }

    #[test]
    fn search_ranks_prefix_then_whole_then_words() {
        let entries = parse_index(INDEX);
        let names = |q: &str| search(&entries, q).iter().map(|e| e.label()).collect::<Vec<_>>();
        assert_eq!(
            names("he400"),
            ["HIFIMAN HE400se (oratory1990)", "HIFIMAN HE400se (crinacle, GRAS 43AG-7)"]
        );
        assert_eq!(names("  HIFIMAN   he400SE "), names("hifiman he400se"));
        assert_eq!(names("hd 600 oratory"), ["Sennheiser HD 600 (oratory1990)"]);
        assert_eq!(names("sennheiser"), ["Sennheiser HD 600 (oratory1990)"]);
        assert!(names("").is_empty());
        assert!(names("nothing like this").is_empty());
    }
}
