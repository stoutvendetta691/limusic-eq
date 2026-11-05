//! Parametric EQ coordinator: the preset library, its storage, and the one path by which a change
//! reaches the player. The DSP itself lives in `player::peq`.
//!
//! Every change goes through [`Peq::commit`]: validate the whole new document, apply it to the
//! player (which rolls both decks back itself if mpv refuses), then save it in one SQLite
//! transaction. If the save fails, the player is put back too, so what is heard is always what is
//! stored. Each committed change bumps `revision`; a window holding an older revision is refused
//! and handed the current state instead of overwriting someone else's edit.
//!
//! Status is never inferred from storage. `Active` is shown only once the heard deck is running
//! audio through the EQ (`Player::peq_confirmed`); before that it is `Pending`.

use std::collections::HashMap;
use std::sync::Arc;

use player::peq::{self, apo, dsp, Curve};
use player::{PeqError, PeqFallback};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Mutex;

use crate::db::Db;
use crate::state::AppState;

/// The stored document. Its own row in the existing `settings` table.
const KEY: &str = "peq_state";
/// The last document that was valid before the current one, for recovery.
const KEY_PREVIOUS: &str = "peq_state_previous";
/// Where an unreadable document is moved, so it is kept but never trusted.
const KEY_QUARANTINE: &str = "peq_state_quarantined";
const SCHEMA: u32 = 1;
/// Validated imports waiting for the user to confirm them.
const MAX_PENDING_IMPORTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub curve: Curve,
    pub file_name: String,
    /// Seconds since the Unix epoch.
    pub imported_at: u64,
    /// The file as it was read, so the import can be audited without the original.
    pub source_text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub id: u32,
    pub name: String,
    /// What plays. Edited in place.
    pub working: Curve,
    /// The values as first imported, never edited. "Revert" copies them back into `working`.
    /// A variant saved from an imported preset carries its ancestor's copy, so it can revert too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<Imported>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Doc {
    pub version: u32,
    pub enabled: bool,
    pub selected: Option<u32>,
    pub presets: Vec<Preset>,
    pub revision: u64,
    pub next_id: u32,
}

impl Default for Doc {
    fn default() -> Self {
        Doc {
            version: SCHEMA,
            enabled: false,
            selected: None,
            presets: vec![],
            revision: 0,
            next_id: 1,
        }
    }
}

impl Doc {
    fn preset(&self, id: u32) -> Result<&Preset, String> {
        self.presets
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| "That preset no longer exists".into())
    }

    fn preset_mut(&mut self, id: u32) -> Result<&mut Preset, String> {
        self.presets
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| "That preset no longer exists".into())
    }

    fn selected_preset(&self) -> Option<&Preset> {
        self.selected.and_then(|id| self.presets.iter().find(|p| p.id == id))
    }

    /// Structural checks for a document from anywhere (disk, an op). Every curve is validated,
    /// including unselected presets and switched-off bands.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != SCHEMA {
            return Err(format!("unsupported EQ settings version {}", self.version));
        }
        if self.presets.len() > peq::MAX_PRESETS {
            return Err(format!("more than {} presets", peq::MAX_PRESETS));
        }
        let mut ids = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for p in &self.presets {
            if !ids.insert(p.id) || p.id >= self.next_id {
                return Err(format!("preset id {} is duplicated or out of sequence", p.id));
            }
            let name = peq::check_name(&p.name).map_err(|e| e.to_string())?;
            if name != p.name || !names.insert(name.to_lowercase()) {
                return Err(format!("preset name \"{}\" is invalid or duplicated", p.name));
            }
            p.working.validate().map_err(|e| format!("{}: {e}", p.name))?;
            if let Some(i) = &p.imported {
                i.curve.validate().map_err(|e| format!("{} (imported values): {e}", p.name))?;
            }
        }
        if let Some(id) = self.selected {
            self.preset(id)?;
        }
        Ok(())
    }

    /// The `@peq` entry this document asks for, or `None` for no EQ.
    pub fn desired_chain(&self) -> Option<String> {
        if !self.enabled {
            return None;
        }
        self.selected_preset().and_then(|p| dsp::filter_chain(&p.working))
    }
}

/// One user action. Each is applied whole or not at all.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Op {
    SetEnabled {
        enabled: bool,
    },
    Select {
        id: u32,
    },
    /// Replace a preset's working curve (band edits, preamp, add/remove band).
    EditCurve {
        id: u32,
        curve: Curve,
    },
    /// Store `curve` as a new preset called `name`, keeping `from`'s import ancestry, and select it.
    SaveAs {
        from: u32,
        name: String,
        curve: Curve,
    },
    RevertToImported {
        id: u32,
    },
    Rename {
        id: u32,
        name: String,
    },
    Delete {
        id: u32,
    },
    /// Turn a previewed import into a preset and select it.
    ImportAndSelect {
        token: u64,
        name: String,
    },
}

fn unique_name(doc: &Doc, name: &str, except: Option<u32>) -> Result<String, String> {
    let name = peq::check_name(name).map_err(|e| e.to_string())?;
    if doc.presets.iter().any(|p| Some(p.id) != except && p.name.eq_ignore_ascii_case(&name)) {
        return Err(format!("A preset called \"{name}\" already exists"));
    }
    Ok(name)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The document after `op`, or why it cannot be done. Pure: nothing is applied or saved here.
pub fn apply_op(doc: &Doc, op: Op, pending: &HashMap<u64, Imported>) -> Result<Doc, String> {
    let mut next = doc.clone();
    let add = |next: &mut Doc, preset: Preset| -> Result<(), String> {
        if next.presets.len() >= peq::MAX_PRESETS {
            return Err(format!(
                "There are already {} presets; delete one first",
                peq::MAX_PRESETS
            ));
        }
        next.selected = Some(preset.id);
        next.next_id += 1;
        next.presets.push(preset);
        Ok(())
    };
    match op {
        Op::SetEnabled { enabled } => next.enabled = enabled,
        Op::Select { id } => {
            next.preset(id)?;
            next.selected = Some(id);
        }
        Op::EditCurve { id, curve } => {
            curve.validate().map_err(|e| e.to_string())?;
            next.preset_mut(id)?.working = curve;
        }
        Op::SaveAs { from, name, curve } => {
            curve.validate().map_err(|e| e.to_string())?;
            let source = next.preset(from)?.clone();
            let name = unique_name(&next, &name, None)?;
            let preset = Preset {
                id: next.next_id,
                name,
                working: curve,
                imported: source.imported,
                derived_from: Some(source.derived_from.unwrap_or(source.id)),
            };
            add(&mut next, preset)?;
        }
        Op::RevertToImported { id } => {
            let p = next.preset_mut(id)?;
            let imported = p.imported.as_ref().ok_or("This preset was not imported from a file")?;
            p.working = imported.curve.clone();
        }
        Op::Rename { id, name } => {
            let name = unique_name(&next, &name, Some(id))?;
            next.preset_mut(id)?.name = name;
        }
        Op::Delete { id } => {
            next.preset(id)?;
            next.presets.retain(|p| p.id != id);
            if next.selected == Some(id) {
                next.selected = None;
            }
        }
        Op::ImportAndSelect { token, name } => {
            let imported =
                pending.get(&token).ok_or("That import has expired; import the file again")?;
            let name = unique_name(&next, &name, None)?;
            let preset = Preset {
                id: next.next_id,
                name,
                working: imported.curve.clone(),
                imported: Some(imported.clone()),
                derived_from: None,
            };
            add(&mut next, preset)?;
        }
    }
    next.validate()?;
    next.revision = doc.revision + 1;
    Ok(next)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Status {
    Off,
    /// Applied and accepted, but no audio has gone through it yet.
    Pending {
        preset: String,
    },
    Active {
        preset: String,
    },
    Error {
        reason: String,
    },
}

/// What the UI is sent: the document, plus how it is actually doing in the engine.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    #[serde(flatten)]
    pub doc: Doc,
    pub status: Status,
    /// For the selected preset's working curve.
    pub headroom: Option<dsp::Headroom>,
    /// Secondary explanation under the status (e.g. "the previous preset is still playing").
    pub detail: Option<String>,
    /// Set when the stored settings could not be used; editing is refused until the user resets.
    pub recovery: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// Present when the file is usable: pass it to `ImportAndSelect`.
    pub token: Option<u64>,
    pub file_name: String,
    pub curve: Option<Curve>,
    pub headroom: Option<dsp::Headroom>,
    pub issues: Vec<apo::Issue>,
}

struct Inner {
    doc: Doc,
    status: Status,
    detail: Option<String>,
    recovery: Option<String>,
    /// What the player currently holds, so we know what to restore.
    applied: Option<String>,
    /// The EQ is off for the current track only (a band it cannot play at this rate).
    bypassed: bool,
    pending: HashMap<u64, Imported>,
    next_token: u64,
}

pub struct Peq {
    db: Arc<Db>,
    inner: Mutex<Inner>,
}

/// Read the stored document. Anything unusable starts the EQ off. A document from a newer
/// version is left in place untouched (an older build must not overwrite it); a malformed one is
/// moved aside, never deleted.
pub fn load(db: &Db) -> (Doc, Option<String>) {
    let raw = match db.try_get_setting(KEY) {
        Ok(None) => return (Doc::default(), None),
        Ok(Some(raw)) => raw,
        Err(e) => return (Doc::default(), Some(format!("EQ settings could not be read: {e}"))),
    };
    let parsed: Result<Doc, String> = serde_json::from_str::<serde_json::Value>(&raw)
        .map_err(|e| e.to_string())
        .and_then(|v| {
            let version = v.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
            if version > SCHEMA as u64 {
                return Err(format!("newer:{version}"));
            }
            serde_json::from_value::<Doc>(v).map_err(|e| e.to_string())
        })
        .and_then(|d| d.validate().map(|_| d));
    match parsed {
        Ok(doc) => (doc, None),
        Err(e) if e.starts_with("newer:") => (
            Doc::default(),
            Some(format!(
                "EQ settings were saved by a newer version (format {}). They are kept as they are; \
                 this version starts with the EQ off and will not change them.",
                &e[6..]
            )),
        ),
        Err(e) => {
            let moved = db.try_set_settings(&[(KEY_QUARANTINE, Some(&raw)), (KEY, None)]);
            let mut message = format!("EQ settings were damaged ({e}) and have been set aside");
            if let Ok(Some(prev)) = db.try_get_setting(KEY_PREVIOUS) {
                if let Ok(doc) = serde_json::from_str::<Doc>(&prev) {
                    if doc.validate().is_ok() && moved.is_ok() {
                        message.push_str("; the last good settings were restored, with the EQ off");
                        return (Doc { enabled: false, ..doc }, Some(message));
                    }
                }
            }
            message.push_str("; the EQ starts off");
            (Doc::default(), Some(message))
        }
    }
}

impl Peq {
    pub fn new(db: Arc<Db>) -> Self {
        let (doc, recovery) = load(&db);
        Peq {
            db,
            inner: Mutex::new(Inner {
                doc,
                status: Status::Off,
                detail: None,
                recovery,
                applied: None,
                bypassed: false,
                pending: HashMap::new(),
                next_token: 1,
            }),
        }
    }

    fn snapshot(inner: &Inner) -> Snapshot {
        Snapshot {
            doc: inner.doc.clone(),
            status: inner.status.clone(),
            headroom: inner.doc.selected_preset().map(|p| dsp::headroom(&p.working)),
            detail: inner.detail.clone(),
            recovery: inner.recovery.clone(),
        }
    }

    pub async fn state(&self) -> Snapshot {
        Self::snapshot(&*self.inner.lock().await)
    }

    fn emit(app: &AppHandle, snapshot: &Snapshot) {
        let _ = app.emit("peq-state", snapshot);
    }

    /// Status after the player accepted `chain`: Active only with audio running through it.
    fn status_for(doc: &Doc, chain: &Option<String>, player: &player::Player) -> Status {
        match (chain, doc.selected_preset()) {
            (Some(_), Some(p)) if player.peq_confirmed() => {
                Status::Active { preset: p.name.clone() }
            }
            (Some(_), Some(p)) => Status::Pending { preset: p.name.clone() },
            _ => Status::Off,
        }
    }

    /// Apply the stored document at startup, before anything plays.
    pub async fn restore(&self, app: &AppHandle) {
        let state = app.state::<Arc<AppState>>();
        let mut inner = self.inner.lock().await;
        let chain = inner.doc.desired_chain();
        match state.player.set_peq(chain.clone()) {
            Ok(()) => {
                inner.applied = chain.clone();
                inner.status = Self::status_for(&inner.doc, &chain, &state.player);
            }
            Err(e) => {
                // Nothing was installed before this, so a refusal leaves the EQ off.
                inner.applied = state.player.peq();
                inner.status = Status::Error { reason: e.reason.clone() };
                inner.detail = Some(match e.left {
                    PeqFallback::Unknown => UNKNOWN_STATE.into(),
                    _ => "The EQ is off until the preset is changed.".into(),
                });
            }
        }
        Self::emit(app, &Self::snapshot(&inner));
    }

    /// Validate, apply, save; all or nothing. A stale `expected` revision is refused with the
    /// current state.
    pub async fn commit(&self, app: &AppHandle, op: Op, expected: u64) -> Result<Snapshot, String> {
        let state = app.state::<Arc<AppState>>();
        let mut inner = self.inner.lock().await;
        if inner.recovery.as_deref().is_some_and(|r| r.contains("newer version")) {
            return Err(inner.recovery.clone().unwrap());
        }
        if expected != inner.doc.revision {
            let snapshot = Self::snapshot(&inner);
            Self::emit(app, &snapshot);
            return Err("These EQ settings were changed elsewhere; showing the latest.".into());
        }
        let import_token = match &op {
            Op::ImportAndSelect { token, .. } => Some(*token),
            _ => None,
        };
        let next = apply_op(&inner.doc, op, &inner.pending)?;
        let chain = next.desired_chain();
        let previous_chain = inner.applied.clone();
        let rate_problem = chain.as_ref().and(state.player.sample_rate()).and_then(|rate| {
            next.selected_preset().map(|p| (rate, p.working.bands_at_or_above_nyquist(rate)))
        });
        // A band the current track cannot play: store the change, but keep the EQ out of this
        // track rather than letting FFmpeg drop that band without a word.
        let bypass = rate_problem.as_ref().is_some_and(|(_, bands)| !bands.is_empty());
        let wanted = if bypass { None } else { chain.clone() };
        if let Err(e) = state.player.set_peq(wanted.clone()) {
            // The player says what it fell back to; report that, not what was hoped for.
            inner.applied = state.player.peq();
            inner.status = Status::Error { reason: e.reason.clone() };
            inner.detail = Some(refused_detail(&e, previous_chain.is_some()));
            let snapshot = Self::snapshot(&inner);
            Self::emit(app, &snapshot);
            return Err(e.to_string());
        }
        let json = serde_json::to_string(&next).map_err(|e| e.to_string())?;
        let previous_json = serde_json::to_string(&inner.doc).map_err(|e| e.to_string())?;
        if let Err(e) =
            self.db.try_set_settings(&[(KEY, Some(&json)), (KEY_PREVIOUS, Some(&previous_json))])
        {
            // Unsaved means unapplied: put back what was playing, or failing that turn the EQ
            // off, so the sound always matches what is stored. Then say which of those happened.
            let put_back = state.player.set_peq(previous_chain.clone());
            if put_back.is_err() {
                let _ = state.player.set_peq(None);
            }
            inner.applied = state.player.peq();
            let now = if inner.applied == previous_chain {
                "so it was not applied"
            } else if inner.applied.is_none() {
                "and the previous EQ could not be put back, so the EQ is off for now"
            } else {
                "and the player could not be returned to the saved EQ. Restart Limusic"
            };
            let message = format!("The EQ change could not be saved ({e}), {now}.");
            if inner.applied != previous_chain {
                inner.status = Status::Error { reason: message.clone() };
                inner.detail = None;
                Self::emit(app, &Self::snapshot(&inner));
            }
            return Err(message);
        }
        inner.doc = next;
        inner.applied = wanted;
        inner.bypassed = bypass;
        inner.recovery = None;
        if let Some(token) = import_token {
            inner.pending.remove(&token);
        }
        match rate_problem {
            Some((rate, bands)) if bypass => {
                inner.status = Status::Error { reason: nyquist_reason(&bands, rate) };
                inner.detail = Some("Saved. The EQ is bypassed for this track only.".into());
            }
            _ => {
                inner.status = Self::status_for(&inner.doc, &chain, &state.player);
                inner.detail = None;
            }
        }
        let snapshot = Self::snapshot(&inner);
        Self::emit(app, &snapshot);
        Ok(snapshot)
    }

    /// Read and validate a preset file without applying anything. `bytes` is at most
    /// [`peq::MAX_FILE_BYTES`] + 1 long (the caller reads no more than that).
    pub async fn preview(&self, file_name: String, bytes: &[u8]) -> Preview {
        let mut inner = self.inner.lock().await;
        match apo::parse(bytes) {
            Ok(curve) => {
                let token = inner.next_token;
                inner.next_token += 1;
                if inner.pending.len() >= MAX_PENDING_IMPORTS {
                    let oldest = *inner.pending.keys().min().unwrap();
                    inner.pending.remove(&oldest);
                }
                inner.pending.insert(
                    token,
                    Imported {
                        curve: curve.clone(),
                        file_name: file_name.clone(),
                        imported_at: now(),
                        source_text: String::from_utf8_lossy(bytes).into_owned(),
                    },
                );
                Preview {
                    token: Some(token),
                    file_name,
                    headroom: Some(dsp::headroom(&curve)),
                    curve: Some(curve),
                    issues: vec![],
                }
            }
            Err(issues) => Preview { token: None, file_name, curve: None, headroom: None, issues },
        }
    }

    /// A new file is playing (or the same one started over): check the EQ can run at its rate,
    /// put it back if the previous track had to go without it, and confirm it is being heard.
    pub async fn on_track(&self, app: &AppHandle) {
        let state = app.state::<Arc<AppState>>();
        let mut inner = self.inner.lock().await;
        let chain = inner.doc.desired_chain();
        if chain.is_none() {
            return;
        }
        let Some(rate) = state.player.sample_rate() else { return };
        let bands = inner.doc.selected_preset().map(|p| p.working.bands_at_or_above_nyquist(rate));
        let before = (inner.status.clone(), inner.bypassed);
        match bands {
            Some(bands) if !bands.is_empty() => {
                let reason = nyquist_reason(&bands, rate);
                if !inner.bypassed {
                    if let Err(e) = state.player.set_peq(None) {
                        // Could not take it out: the EQ is running without the band FFmpeg
                        // cannot build, and the user has to know.
                        inner.applied = state.player.peq();
                        inner.status = Status::Error { reason: format!("{reason}. {e}") };
                        inner.detail = Some(UNKNOWN_STATE.into());
                        return Self::emit(app, &Self::snapshot(&inner));
                    }
                    inner.applied = None;
                    inner.bypassed = true;
                }
                inner.status = Status::Error { reason };
                inner.detail = Some("The EQ is bypassed for this track only.".into());
            }
            _ => {
                if inner.bypassed {
                    match state.player.set_peq(chain.clone()) {
                        Ok(()) => {
                            inner.applied = chain.clone();
                            inner.bypassed = false;
                        }
                        Err(e) => {
                            inner.applied = state.player.peq();
                            inner.status = Status::Error { reason: e.reason.clone() };
                            inner.detail = Some(refused_detail(&e, false));
                            return Self::emit(app, &Self::snapshot(&inner));
                        }
                    }
                }
                // A refused change keeps its error up until the user does something about it.
                let refused =
                    inner.detail.as_deref().is_some_and(|d| d.starts_with("Nothing was changed"));
                if !refused {
                    inner.status = Self::status_for(&inner.doc, &chain, &state.player);
                    inner.detail = None;
                }
            }
        }
        if (inner.status.clone(), inner.bypassed) != before {
            Self::emit(app, &Self::snapshot(&inner));
        }
    }
}

const UNKNOWN_STATE: &str =
    "The player could not be returned to a known state. Turn the EQ off, or restart Limusic.";

/// What a refused change left playing, in words, from the player's own account of it.
fn refused_detail(e: &PeqError, had_eq: bool) -> String {
    match (e.left, had_eq) {
        (PeqFallback::Previous, true) => "Nothing was changed; the previous EQ is still playing.",
        (PeqFallback::Previous, false) => "Nothing was changed; the EQ is still off.",
        (PeqFallback::EqOff, _) => {
            "Nothing was changed in your presets, but the previous EQ could not be put back, so \
             the EQ is off for now. Other effects are unchanged."
        }
        (PeqFallback::Unknown, _) => UNKNOWN_STATE,
    }
    .into()
}

fn nyquist_reason(bands: &[usize], rate: f64) -> String {
    let list = bands.iter().map(|b| b.to_string()).collect::<Vec<_>>().join(", ");
    format!(
        "Filter {list} is at or above {} Hz, half this track's {} Hz sample rate, so it cannot be applied",
        rate / 2.0,
        rate
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use player::peq::{Band, FilterType};

    fn curve(gain: f64) -> Curve {
        Curve {
            preamp: -3.0,
            bands: vec![Band {
                id: 1,
                enabled: true,
                kind: FilterType::Peaking,
                freq: 1000.0,
                gain,
                q: 1.0,
                source: None,
            }],
        }
    }

    fn imported(gain: f64) -> Imported {
        Imported {
            curve: curve(gain),
            file_name: "x.txt".into(),
            imported_at: 1,
            source_text: String::new(),
        }
    }

    fn with_import() -> Doc {
        let pending = HashMap::from([(7, imported(2.0))]);
        apply_op(&Doc::default(), Op::ImportAndSelect { token: 7, name: " Mine ".into() }, &pending)
            .unwrap()
    }

    #[test]
    fn import_selects_and_keeps_an_untouched_copy() {
        let doc = with_import();
        assert_eq!(doc.revision, 1);
        assert_eq!(doc.selected, Some(1));
        assert_eq!(doc.presets[0].name, "Mine");
        assert_eq!(doc.presets[0].working, curve(2.0));
        assert_eq!(doc.desired_chain(), None, "importing does not switch the EQ on");
        let on = apply_op(&doc, Op::SetEnabled { enabled: true }, &HashMap::new()).unwrap();
        assert!(on.desired_chain().unwrap().contains("equalizer@b1"));
    }

    #[test]
    fn edit_save_as_and_revert_keep_the_ancestry() {
        let none = HashMap::new();
        let doc = with_import();
        let doc = apply_op(&doc, Op::EditCurve { id: 1, curve: curve(5.0) }, &none).unwrap();
        let doc = apply_op(
            &doc,
            Op::SaveAs { from: 1, name: "Brighter".into(), curve: curve(6.0) },
            &none,
        )
        .unwrap();
        assert_eq!(doc.selected, Some(2));
        assert_eq!(doc.presets[1].derived_from, Some(1));
        let doc = apply_op(&doc, Op::RevertToImported { id: 2 }, &none).unwrap();
        assert_eq!(
            doc.presets[1].working,
            curve(2.0),
            "a variant reverts to its ancestor's import"
        );
        assert_eq!(doc.presets[0].working, curve(5.0));
        assert_eq!(doc.revision, 4);
    }

    #[test]
    fn invalid_ops_change_nothing() {
        let none = HashMap::new();
        let doc = with_import();
        let mut bad = curve(2.0);
        bad.bands[0].q = f64::NAN;
        for op in [
            Op::EditCurve { id: 1, curve: bad.clone() },
            Op::EditCurve { id: 99, curve: curve(1.0) },
            Op::SaveAs { from: 1, name: "mine".into(), curve: curve(1.0) },
            Op::SaveAs { from: 1, name: "  ".into(), curve: curve(1.0) },
            Op::Select { id: 42 },
            Op::ImportAndSelect { token: 7, name: "Other".into() },
        ] {
            assert!(apply_op(&doc, op.clone(), &none).is_err(), "{op:?}");
        }
        let fresh = Doc { presets: vec![], selected: None, ..doc.clone() };
        assert!(apply_op(&fresh, Op::RevertToImported { id: 1 }, &none).is_err());
    }

    #[test]
    fn deleting_the_selected_preset_turns_the_eq_off() {
        let none = HashMap::new();
        let doc = apply_op(&with_import(), Op::SetEnabled { enabled: true }, &none).unwrap();
        let doc = apply_op(&doc, Op::Delete { id: 1 }, &none).unwrap();
        assert_eq!(doc.selected, None);
        assert_eq!(doc.desired_chain(), None);
    }

    fn mem_db() -> Db {
        Db::open(std::path::Path::new(":memory:")).unwrap()
    }

    #[test]
    fn storage_round_trips_and_damage_falls_back_safely() {
        let db = mem_db();
        assert_eq!(load(&db), (Doc::default(), None));
        let good =
            apply_op(&with_import(), Op::SetEnabled { enabled: true }, &HashMap::new()).unwrap();
        db.try_set_settings(&[(KEY, Some(&serde_json::to_string(&good).unwrap()))]).unwrap();
        assert_eq!(load(&db), (good.clone(), None));

        // Damaged, with a good previous copy: that comes back, but switched off.
        db.try_set_settings(&[
            (KEY, Some("{not json")),
            (KEY_PREVIOUS, Some(&serde_json::to_string(&good).unwrap())),
        ])
        .unwrap();
        let (doc, note) = load(&db);
        assert_eq!(doc, Doc { enabled: false, ..good.clone() });
        assert!(note.unwrap().contains("set aside"));
        assert_eq!(db.try_get_setting(KEY_QUARANTINE).unwrap().as_deref(), Some("{not json"));
        assert_eq!(db.try_get_setting(KEY).unwrap(), None);

        // Valid JSON that breaks a rule is damaged too.
        let mut evil = good.clone();
        evil.presets[0].working.bands[0].gain = 1e9;
        db.try_set_settings(&[
            (KEY, Some(&serde_json::to_string(&evil).unwrap())),
            (KEY_PREVIOUS, None),
        ])
        .unwrap();
        assert_eq!(load(&db).0, Doc::default());

        // A newer format is left exactly where it is.
        let newer = r#"{"version":2,"somethingNew":true}"#;
        db.try_set_settings(&[(KEY, Some(newer))]).unwrap();
        let (doc, note) = load(&db);
        assert_eq!(doc, Doc::default());
        assert!(note.unwrap().contains("newer version"));
        assert_eq!(db.try_get_setting(KEY).unwrap().as_deref(), Some(newer));
    }
}
