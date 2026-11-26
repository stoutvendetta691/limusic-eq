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
    /// Where it was downloaded from, for a preset fetched from AutoEQ. `None` for a picked file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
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
        self.playing_chain(None)
    }

    /// The curve to be heard: the selected preset's unsaved `draft` if there is one, else its
    /// working curve.
    fn playing<'a>(&'a self, draft: Option<&'a Draft>) -> Option<&'a Curve> {
        let p = self.selected_preset()?;
        Some(match draft {
            Some(d) if d.id == p.id => &d.curve,
            _ => &p.working,
        })
    }

    /// [`Self::desired_chain`] with the selected preset's unsaved `draft` in place of its curve.
    fn playing_chain(&self, draft: Option<&Draft>) -> Option<String> {
        if !self.enabled {
            return None;
        }
        self.playing(draft).and_then(dsp::filter_chain)
    }
}

/// Edits made in the EQ panel and not saved yet. They are heard and survive track changes and
/// switching the EQ off and on, but are never written to disk: saving is an `EditCurve` (or
/// `SaveAs`) of this curve, discarding is an audition of no curve, and any other change to the
/// presets drops them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub id: u32,
    pub curve: Curve,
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
    /// A new preset from scratch (the EQ panel's flat starting point), selected.
    Create {
        name: String,
        curve: Curve,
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
        Op::Create { name, curve } => {
            curve.validate().map_err(|e| e.to_string())?;
            let name = unique_name(&next, &name, None)?;
            let preset = Preset {
                id: next.next_id,
                name,
                working: curve,
                imported: None,
                derived_from: None,
            };
            add(&mut next, preset)?;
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
    /// Unsaved edits of the selected preset that are being heard instead of its stored curve.
    pub draft: Option<Draft>,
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
    /// An install was refused or left the player unsure: keep the error up until a later
    /// install is confirmed, instead of letting the next track's status replace it.
    hold: bool,
    pending: HashMap<u64, Imported>,
    next_token: u64,
    /// See [`Draft`].
    draft: Option<Draft>,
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
                hold: false,
                pending: HashMap::new(),
                next_token: 1,
                draft: None,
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
            draft: inner.draft.clone(),
        }
    }

    pub async fn state(&self) -> Snapshot {
        Self::snapshot(&*self.inner.lock().await)
    }

    fn emit(app: &AppHandle, snapshot: &Snapshot) {
        let _ = app.emit("peq-state", snapshot);
    }

    /// Status after the player accepted `chain`: Active only once every deck reports exactly
    /// that EQ and audio is running through the heard one.
    fn status_for(doc: &Doc, chain: &Option<String>, engine: &dyn Engine) -> Status {
        match (chain, doc.selected_preset()) {
            (Some(c), Some(p)) if engine.peq_confirmed(c) => {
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
        restore_with(&mut inner, &state.player);
        Self::emit(app, &Self::snapshot(&inner));
    }

    /// Validate, apply, save; all or nothing. A stale `expected` revision is refused with the
    /// current state.
    pub async fn commit(&self, app: &AppHandle, op: Op, expected: u64) -> Result<Snapshot, String> {
        let state = app.state::<Arc<AppState>>();
        let mut inner = self.inner.lock().await;
        let save = |rows: &[(&str, Option<&str>)]| {
            self.db.try_set_settings(rows).map_err(|e| e.to_string())
        };
        let (result, changed) = commit_with(&mut inner, &state.player, &save, op, expected);
        if changed {
            Self::emit(app, &Self::snapshot(&inner));
        }
        result
    }

    /// Read and validate a preset file without applying anything. `bytes` is at most
    /// [`peq::MAX_FILE_BYTES`] + 1 long (the caller reads no more than that).
    pub async fn preview(&self, file_name: String, bytes: &[u8]) -> Preview {
        self.preview_from(file_name, bytes, None).await
    }

    /// [`Self::preview`] for text that was downloaded, remembering where from.
    pub async fn preview_from(
        &self,
        file_name: String,
        bytes: &[u8],
        origin: Option<String>,
    ) -> Preview {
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
                        origin,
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

    /// Let the selected preset be heard as `curve`, an unsaved edit from the EQ panel (see
    /// [`Draft`]), without saving anything or bumping the revision. Value-only changes are
    /// retuned in place by the player, so this can run many times a second while a dot is
    /// dragged. `None` discards the edit and puts back what is stored. The state is emitted only
    /// when what other windows show changes (edits appear or go, the status), so a drag does not
    /// flood them.
    pub async fn audition(
        &self,
        app: &AppHandle,
        id: u32,
        curve: Option<Curve>,
        expected: u64,
    ) -> Result<(), String> {
        let state = app.state::<Arc<AppState>>();
        let mut inner = self.inner.lock().await;
        let result = audition_with(&mut inner, &state.player, id, curve, expected);
        if !matches!(result, Ok(false)) {
            Self::emit(app, &Self::snapshot(&inner));
        }
        result.map(|_| ())
    }

    /// The APO text of a preset's working curve, or of its unsaved edits, for Export.
    pub async fn export_text(&self, id: u32) -> Result<(String, String), String> {
        let inner = self.inner.lock().await;
        let p = inner.doc.preset(id)?;
        // What the panel shows and what is heard: unsaved edits included.
        let curve = inner.draft.as_ref().filter(|d| d.id == id).map_or(&p.working, |d| &d.curve);
        Ok((p.name.clone(), apo::write(curve)))
    }

    /// A new file is playing (or the same one started over): check the EQ can run at its rate,
    /// put it back if it is not what the player holds, and confirm it is being heard.
    pub async fn on_track(&self, app: &AppHandle) {
        let state = app.state::<Arc<AppState>>();
        let mut inner = self.inner.lock().await;
        if track_with(&mut inner, &state.player) {
            Self::emit(app, &Self::snapshot(&inner));
        }
    }
}

/// What [`Peq`] needs from the player. `player::Player` is the real one; tests script their own.
pub trait Engine {
    fn set_peq(&self, chain: Option<String>) -> Result<(), PeqError>;
    /// `set_peq` that retunes the running filters in place when only values change.
    fn tune_peq(&self, chain: Option<String>) -> Result<(), PeqError>;
    fn peq(&self) -> Option<String>;
    fn peq_known(&self) -> bool;
    fn peq_confirmed(&self, expected: &str) -> bool;
    fn sample_rate(&self) -> Option<f64>;
}

impl Engine for player::Player {
    fn set_peq(&self, chain: Option<String>) -> Result<(), PeqError> {
        player::Player::set_peq(self, chain)
    }
    fn tune_peq(&self, chain: Option<String>) -> Result<(), PeqError> {
        player::Player::tune_peq(self, chain)
    }
    fn peq(&self) -> Option<String> {
        player::Player::peq(self)
    }
    fn peq_known(&self) -> bool {
        player::Player::peq_known(self)
    }
    fn peq_confirmed(&self, expected: &str) -> bool {
        player::Player::peq_confirmed(self, expected)
    }
    fn sample_rate(&self) -> Option<f64> {
        player::Player::sample_rate(self)
    }
}

/// Record a refused install: what the player says it holds now, and an error that stays up
/// until an install is confirmed.
fn refused(inner: &mut Inner, engine: &dyn Engine, reason: String, detail: String) {
    inner.applied = engine.peq();
    inner.status = Status::Error { reason };
    inner.detail = Some(detail);
    inner.hold = true;
}

fn restore_with(inner: &mut Inner, engine: &dyn Engine) {
    let chain = inner.doc.desired_chain();
    match engine.set_peq(chain.clone()) {
        Ok(()) => {
            inner.applied = chain.clone();
            inner.status = Peq::status_for(&inner.doc, &chain, engine);
        }
        Err(e) => {
            let detail = match e.left {
                PeqFallback::Unknown => UNKNOWN_STATE.into(),
                _ => "The EQ is off. It is tried again when the next track starts.".into(),
            };
            refused(inner, engine, e.reason, detail);
        }
    }
}

/// Writes settings rows in one transaction (`None` deletes a row).
type SaveRows<'a> = dyn Fn(&[(&str, Option<&str>)]) -> Result<(), String> + 'a;

/// The body of [`Peq::commit`]. Returns the result and whether the state shown changed.
fn commit_with(
    inner: &mut Inner,
    engine: &dyn Engine,
    save: &SaveRows<'_>,
    op: Op,
    expected: u64,
) -> (Result<Snapshot, String>, bool) {
    if inner.recovery.as_deref().is_some_and(|r| r.contains("newer version")) {
        return (Err(inner.recovery.clone().unwrap()), false);
    }
    if expected != inner.doc.revision {
        return (Err("These EQ settings were changed elsewhere; showing the latest.".into()), true);
    }
    let import_token = match &op {
        Op::ImportAndSelect { token, .. } => Some(*token),
        _ => None,
    };
    // Unsaved edits outlive switching the EQ off and on, and a rename. Saving them is an edit of
    // that preset, and anything else that changes the presets would leave them meaningless.
    let keeps_draft = matches!(op, Op::SetEnabled { .. } | Op::Rename { .. });
    let next = match apply_op(&inner.doc, op, &inner.pending) {
        Ok(next) => next,
        Err(e) => return (Err(e), false),
    };
    let draft = inner.draft.clone().filter(|d| keeps_draft && next.selected == Some(d.id));
    let chain = next.playing_chain(draft.as_ref());
    let previous_chain = inner.applied.clone();
    let rate_problem = chain.as_ref().and(engine.sample_rate()).and_then(|rate| {
        next.playing(draft.as_ref()).map(|c| (rate, c.bands_at_or_above_nyquist(rate)))
    });
    // A band the current track cannot play: store the change, but keep the EQ out of this
    // track rather than letting FFmpeg drop that band without a word.
    let bypass = rate_problem.as_ref().is_some_and(|(_, bands)| !bands.is_empty());
    let wanted = if bypass { None } else { chain.clone() };
    // Retuned in place when only values changed (a field edit, the end of a drag), so the change
    // is heard without a gap; otherwise a full install. Either way the error means the same.
    if let Err(e) = engine.tune_peq(wanted.clone()) {
        // The player says what it fell back to; report that, not what was hoped for.
        let detail = refused_detail(&e, previous_chain.is_some());
        let message = e.to_string();
        refused(inner, engine, e.reason, detail);
        return (Err(message), true);
    }
    let rows = serde_json::to_string(&next)
        .and_then(|json| serde_json::to_string(&inner.doc).map(|previous| (json, previous)));
    let saved = match &rows {
        Ok((json, previous)) => save(&[(KEY, Some(json)), (KEY_PREVIOUS, Some(previous))]),
        Err(e) => Err(e.to_string()),
    };
    if let Err(e) = saved {
        // Unsaved means unapplied. Say what is actually playing now, from the player's answers.
        return match undo_unsaved(engine, &previous_chain) {
            Undo::Restored => {
                inner.applied = previous_chain;
                (
                    Err(format!("The EQ change could not be saved ({e}), so it was not applied.")),
                    false,
                )
            }
            undo => {
                let now = match undo {
                    Undo::EqOff => {
                        "and the previous EQ could not be put back, so the EQ is off for now. \
                         Other effects are unchanged"
                    }
                    Undo::StillPlaying => {
                        "but it is still playing because the previous EQ could not be put back. \
                         Turn the EQ off, or restart Limusic"
                    }
                    Undo::Unknown | Undo::Restored => {
                        "and the player could not be returned to a known state. Turn the EQ off, \
                         or restart Limusic"
                    }
                };
                let message = format!("The EQ change could not be saved ({e}), {now}.");
                refused(inner, engine, message.clone(), "Nothing was saved.".into());
                (Err(message), true)
            }
        };
    }
    inner.doc = next;
    inner.draft = draft;
    inner.applied = wanted;
    inner.bypassed = bypass;
    inner.recovery = None;
    inner.hold = false;
    if let Some(token) = import_token {
        inner.pending.remove(&token);
    }
    match rate_problem {
        Some((rate, bands)) if bypass => {
            inner.status = Status::Error { reason: nyquist_reason(&bands, rate) };
            inner.detail = Some("Saved. The EQ is bypassed for this track only.".into());
        }
        _ => {
            inner.status = Peq::status_for(&inner.doc, &chain, engine);
            inner.detail = None;
        }
    }
    (Ok(Peq::snapshot(inner)), true)
}

/// The body of [`Peq::audition`]. Returns whether the state shown changed (the status, or
/// whether there are unsaved edits; not the edits themselves, which change on every call).
fn audition_with(
    inner: &mut Inner,
    engine: &dyn Engine,
    id: u32,
    curve: Option<Curve>,
    expected: u64,
) -> Result<bool, String> {
    if inner.recovery.as_deref().is_some_and(|r| r.contains("newer version")) {
        return Err(inner.recovery.clone().unwrap());
    }
    if expected != inner.doc.revision {
        return Err("These EQ settings were changed elsewhere; showing the latest.".into());
    }
    let shown = |inner: &Inner| {
        (inner.status.clone(), inner.detail.clone(), inner.bypassed, inner.draft.is_some())
    };
    let before = shown(inner);
    let previous_draft = inner.draft.clone();
    match curve {
        Some(c) => {
            // Only the selected preset is edited here; anything else is a stale panel.
            let Some(stored) = inner.doc.selected_preset().filter(|p| p.id == id) else {
                return Ok(false);
            };
            c.validate().map_err(|e| e.to_string())?;
            inner.draft = (c != stored.working).then_some(Draft { id, curve: c });
        }
        None => inner.draft = None,
    }
    // From here as a track change would: heard if the EQ is on, bypassed if a band is too high.
    let chain = inner.doc.playing_chain(inner.draft.as_ref());
    let too_high = match (&chain, engine.sample_rate()) {
        (Some(_), Some(rate)) => inner
            .doc
            .playing(inner.draft.as_ref())
            .map(|c| (c.bands_at_or_above_nyquist(rate), rate))
            .filter(|(bands, _)| !bands.is_empty()),
        _ => None,
    };
    let wanted = if too_high.is_some() { None } else { chain.clone() };
    if !engine.peq_known() || inner.applied != wanted {
        if let Err(e) = engine.tune_peq(wanted.clone()) {
            let detail = refused_detail(&e, inner.applied.is_some());
            let message = e.to_string();
            refused(inner, engine, e.reason, detail);
            // What could not be installed is not kept as the edit being heard.
            inner.draft = previous_draft;
            return Err(message);
        }
        inner.applied = wanted;
        inner.hold = false;
    }
    inner.bypassed = too_high.is_some();
    if let Some((bands, rate)) = too_high {
        inner.status = Status::Error { reason: nyquist_reason(&bands, rate) };
        inner.detail = Some("The EQ is bypassed for this track only.".into());
    } else if !inner.hold {
        inner.status = Peq::status_for(&inner.doc, &chain, engine);
        inner.detail = None;
    }
    Ok(shown(inner) != before)
}

/// What taking back an applied but unsaved change achieved.
#[derive(Debug, PartialEq)]
enum Undo {
    /// The chain from before the change is back.
    Restored,
    /// The EQ is off; other effects are kept.
    EqOff,
    /// Neither could be installed, and the decks went back to the unsaved change.
    StillPlaying,
    /// The player does not know what the decks hold.
    Unknown,
}

fn undo_unsaved(engine: &dyn Engine, previous: &Option<String>) -> Undo {
    let first = match engine.set_peq(previous.clone()) {
        Ok(()) => return Undo::Restored,
        Err(e) => e.left,
    };
    if first == PeqFallback::EqOff {
        return Undo::EqOff;
    }
    // The old chain would not go back: settle for EQ off, if that was not what just failed.
    if previous.is_some() || !engine.peq_known() {
        match engine.set_peq(None) {
            Ok(()) => return Undo::EqOff,
            Err(e) if e.left == PeqFallback::EqOff => return Undo::EqOff,
            Err(e) if e.left == PeqFallback::Previous => return Undo::StillPlaying,
            Err(_) => return Undo::Unknown,
        }
    }
    if first == PeqFallback::Previous {
        Undo::StillPlaying
    } else {
        Undo::Unknown
    }
}

/// The body of [`Peq::on_track`]. Returns whether the state shown changed.
fn track_with(inner: &mut Inner, engine: &dyn Engine) -> bool {
    let chain = inner.doc.playing_chain(inner.draft.as_ref());
    let before = (inner.status.clone(), inner.detail.clone(), inner.bypassed);
    let bands = match (&chain, engine.sample_rate()) {
        (None, _) => vec![],
        (Some(_), None) => return false, // nothing open yet; the next event will say
        (Some(_), Some(rate)) => inner
            .doc
            .playing(inner.draft.as_ref())
            .map(|c| c.bands_at_or_above_nyquist(rate))
            .unwrap_or_default()
            .into_iter()
            .map(|b| (b, rate))
            .collect(),
    };
    let bypass = !bands.is_empty();
    let wanted = if bypass { None } else { chain.clone() };
    // Install when the player holds something else, or cannot say what it holds. A known,
    // matching chain is left alone, so a refused change keeps its message.
    if !engine.peq_known() || inner.applied != wanted {
        if let Err(e) = engine.set_peq(wanted.clone()) {
            let detail = refused_detail(&e, inner.applied.is_some());
            refused(inner, engine, e.reason, detail);
            return (inner.status.clone(), inner.detail.clone(), inner.bypassed) != before;
        }
        // Confirmed installed: whatever error was held is resolved.
        inner.applied = wanted;
        inner.hold = false;
    }
    inner.bypassed = bypass;
    if bypass {
        let rate = bands[0].1;
        let list: Vec<usize> = bands.iter().map(|(b, _)| *b).collect();
        inner.status = Status::Error { reason: nyquist_reason(&list, rate) };
        inner.detail = Some("The EQ is bypassed for this track only.".into());
    } else if !inner.hold {
        inner.status = Peq::status_for(&inner.doc, &chain, engine);
        inner.detail = None;
    }
    (inner.status.clone(), inner.detail.clone(), inner.bypassed) != before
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
            origin: None,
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

    /// A scripted player. Each `set_peq` takes the next scripted answer (Ok when the script is
    /// empty) and changes its state the way `player::Player` documents for that answer.
    #[derive(Default)]
    struct FakeEngine {
        script: std::cell::RefCell<std::collections::VecDeque<Option<PeqFallback>>>,
        installed: std::cell::RefCell<Option<String>>,
        unknown: std::cell::Cell<bool>,
        heard: std::cell::Cell<bool>,
        calls: std::cell::RefCell<Vec<Option<String>>>,
    }

    impl FakeEngine {
        fn then(&self, answers: &[Option<PeqFallback>]) {
            self.script.borrow_mut().extend(answers.iter().copied());
        }
    }

    impl Engine for FakeEngine {
        fn set_peq(&self, chain: Option<String>) -> Result<(), PeqError> {
            self.calls.borrow_mut().push(chain.clone());
            match self.script.borrow_mut().pop_front().flatten() {
                None => {
                    *self.installed.borrow_mut() = chain;
                    self.unknown.set(false);
                    Ok(())
                }
                Some(left) => {
                    match left {
                        PeqFallback::Previous => self.unknown.set(false),
                        PeqFallback::EqOff => {
                            *self.installed.borrow_mut() = None;
                            self.unknown.set(false);
                        }
                        PeqFallback::Unknown => self.unknown.set(true),
                    }
                    Err(PeqError { reason: "refused".into(), left })
                }
            }
        }
        fn tune_peq(&self, chain: Option<String>) -> Result<(), PeqError> {
            self.set_peq(chain)
        }
        fn peq(&self) -> Option<String> {
            self.installed.borrow().clone()
        }
        fn peq_known(&self) -> bool {
            !self.unknown.get()
        }
        fn peq_confirmed(&self, expected: &str) -> bool {
            self.heard.get()
                && !self.unknown.get()
                && self.installed.borrow().as_deref() == Some(expected)
        }
        fn sample_rate(&self) -> Option<f64> {
            Some(48_000.0)
        }
    }

    const OK: Option<PeqFallback> = None;
    const PREVIOUS: Option<PeqFallback> = Some(PeqFallback::Previous);
    const EQ_OFF: Option<PeqFallback> = Some(PeqFallback::EqOff);
    const UNKNOWN: Option<PeqFallback> = Some(PeqFallback::Unknown);

    /// An app with the imported preset switched on, installed and heard.
    fn running() -> (Inner, FakeEngine, String) {
        let doc =
            apply_op(&with_import(), Op::SetEnabled { enabled: true }, &HashMap::new()).unwrap();
        let chain = doc.desired_chain().unwrap();
        let engine = FakeEngine::default();
        engine.heard.set(true);
        let mut inner = Inner {
            doc,
            status: Status::Off,
            detail: None,
            recovery: None,
            applied: None,
            bypassed: false,
            hold: false,
            pending: HashMap::new(),
            next_token: 1,
            draft: None,
        };
        restore_with(&mut inner, &engine);
        assert!(matches!(inner.status, Status::Active { .. }), "{:?}", inner.status);
        (inner, engine, chain)
    }

    fn edit(inner: &mut Inner, engine: &FakeEngine, saves: bool) -> Result<Snapshot, String> {
        let save = |_: &[(&str, Option<&str>)]| {
            if saves {
                Ok(())
            } else {
                Err("disk full".to_string())
            }
        };
        let op = Op::EditCurve { id: 1, curve: curve(5.0) };
        let revision = inner.doc.revision;
        commit_with(inner, engine, &save, op, revision).0
    }

    #[test]
    fn audition_is_heard_but_not_saved_until_the_commit() {
        let (mut inner, engine, stored) = running();
        let doc = inner.doc.clone();
        let rev = doc.revision;
        for gain in [1.0, 2.5, 4.0] {
            audition_with(&mut inner, &engine, 1, Some(curve(gain)), rev).unwrap();
        }
        let heard = dsp::filter_chain(&curve(4.0));
        assert_eq!(engine.peq(), heard);
        assert_eq!(inner.applied, heard);
        assert_eq!(inner.doc, doc, "an audition never changes the document");
        assert_eq!(inner.draft, Some(Draft { id: 1, curve: curve(4.0) }));
        // The drag's end commits the same curve: already installed, so nothing is reinstalled.
        let calls = engine.calls.borrow().len();
        let save = |_: &[(&str, Option<&str>)]| Ok(());
        let op = Op::EditCurve { id: 1, curve: curve(4.0) };
        commit_with(&mut inner, &engine, &save, op, rev).0.unwrap();
        assert_eq!(engine.calls.borrow().len(), calls + 1);
        assert_eq!(engine.peq(), heard);
        assert_eq!(inner.doc.revision, rev + 1);
        assert_eq!(inner.draft, None, "saved, so no longer an unsaved edit");
        assert_ne!(Some(stored), heard);
    }

    #[test]
    fn a_cancelled_audition_puts_back_what_is_stored() {
        let (mut inner, engine, stored) = running();
        let rev = inner.doc.revision;
        audition_with(&mut inner, &engine, 1, Some(curve(9.0)), rev).unwrap();
        audition_with(&mut inner, &engine, 1, None, rev).unwrap();
        assert_eq!(engine.peq().as_deref(), Some(stored.as_str()));
        assert_eq!(inner.applied.as_deref(), Some(stored.as_str()));
        assert_eq!(inner.draft, None);
    }

    #[test]
    fn audition_edits_only_the_selected_preset_and_plays_only_what_can_play() {
        let (mut inner, engine, _) = running();
        let rev = inner.doc.revision;
        let calls = engine.calls.borrow().len();
        // Another preset, a stale revision, a bad curve: nothing reaches the player or the edit.
        assert_eq!(audition_with(&mut inner, &engine, 99, Some(curve(9.0)), rev), Ok(false));
        assert!(audition_with(&mut inner, &engine, 1, Some(curve(9.0)), rev + 7).is_err());
        let mut bad = curve(9.0);
        bad.bands[0].q = 0.0;
        assert!(audition_with(&mut inner, &engine, 1, Some(bad), rev).is_err());
        // The stored curve itself is not an edit.
        assert_eq!(audition_with(&mut inner, &engine, 1, Some(curve(2.0)), rev), Ok(false));
        assert_eq!(engine.calls.borrow().len(), calls);
        assert_eq!(inner.draft, None);
        // A band the track's rate cannot play: kept as the edit, and the EQ is bypassed for this
        // track and says why, as for a saved curve.
        let mut high = curve(9.0);
        high.bands[0].freq = 30_000.0;
        assert_eq!(audition_with(&mut inner, &engine, 1, Some(high), rev), Ok(true));
        assert_eq!(engine.peq(), None);
        assert!(inner.bypassed && matches!(inner.status, Status::Error { .. }));
        assert!(inner.draft.is_some());
        // Switched off: an edit is kept but not heard; switched back on, it is.
        let save = |_: &[(&str, Option<&str>)]| Ok(());
        let off = Op::SetEnabled { enabled: false };
        commit_with(&mut inner, &engine, &save, off, rev).0.unwrap();
        let rev = inner.doc.revision;
        audition_with(&mut inner, &engine, 1, Some(curve(9.0)), rev).unwrap();
        assert_eq!(engine.peq(), None);
        commit_with(&mut inner, &engine, &save, Op::SetEnabled { enabled: true }, rev).0.unwrap();
        assert_eq!(engine.peq(), dsp::filter_chain(&curve(9.0)));
        assert_eq!(inner.doc.presets[0].working, curve(2.0), "an edit is never saved by itself");
    }

    #[test]
    fn a_draft_plays_across_tracks_until_saved_or_dropped() {
        let (mut inner, engine, _) = running();
        let save = |_: &[(&str, Option<&str>)]| Ok(());
        let rev = inner.doc.revision;
        assert_eq!(audition_with(&mut inner, &engine, 1, Some(curve(9.0)), rev), Ok(true));
        let heard = dsp::filter_chain(&curve(9.0));
        // The next track keeps playing the edit, and it counts as heard.
        track_with(&mut inner, &engine);
        assert_eq!(engine.peq(), heard);
        assert!(matches!(inner.status, Status::Active { .. }), "{:?}", inner.status);
        assert_eq!(Peq::snapshot(&inner).draft.map(|d| d.curve), Some(curve(9.0)));
        // A rename keeps it.
        let rename = Op::Rename { id: 1, name: "Renamed".into() };
        commit_with(&mut inner, &engine, &save, rename, rev).0.unwrap();
        assert!(inner.draft.is_some());
        assert_eq!(engine.peq(), heard);
        // Any change to the curves drops it, and what is stored plays.
        let op = Op::EditCurve { id: 1, curve: curve(4.0) };
        let rev = inner.doc.revision;
        commit_with(&mut inner, &engine, &save, op, rev).0.unwrap();
        assert_eq!(inner.draft, None);
        assert_eq!(engine.peq(), dsp::filter_chain(&curve(4.0)));
    }

    #[test]
    fn a_refused_audition_is_reported_like_a_refused_change() {
        let (mut inner, engine, stored) = running();
        let rev = inner.doc.revision;
        engine.then(&[PREVIOUS]);
        let err = audition_with(&mut inner, &engine, 1, Some(curve(9.0)), rev).unwrap_err();
        assert!(err.contains("refused"), "{err}");
        assert!(matches!(inner.status, Status::Error { .. }) && inner.hold);
        assert_eq!(inner.applied.as_deref(), Some(stored.as_str()));
        assert_eq!(inner.draft, None, "what could not be installed is not kept");
    }

    #[test]
    fn create_adds_a_selected_preset_with_no_import() {
        let doc = with_import();
        let flat = Curve { preamp: 0.0, bands: curve(0.0).bands };
        let next = apply_op(
            &doc,
            Op::Create { name: "Flat".into(), curve: flat.clone() },
            &HashMap::new(),
        )
        .unwrap();
        let p = next.selected_preset().unwrap();
        assert_eq!((p.name.as_str(), &p.working, p.imported.is_none()), ("Flat", &flat, true));
        let taken = doc.presets[0].name.clone();
        assert!(apply_op(&doc, Op::Create { name: taken, curve: flat }, &HashMap::new()).is_err());
    }

    #[test]
    fn a_failed_save_puts_the_old_eq_back_and_keeps_the_document() {
        let (mut inner, engine, a) = running();
        let doc = inner.doc.clone();
        let err = edit(&mut inner, &engine, false).unwrap_err();
        assert!(err.contains("disk full") && err.contains("not applied"), "{err}");
        assert_eq!(engine.peq().as_deref(), Some(a.as_str()));
        assert_eq!(inner.applied.as_deref(), Some(a.as_str()));
        assert_eq!(inner.doc, doc);
        assert!(!inner.hold);
    }

    #[test]
    fn a_failed_save_whose_undo_is_refused_says_the_eq_is_off() {
        let (mut inner, engine, _) = running();
        engine.then(&[OK, EQ_OFF]);
        let err = edit(&mut inner, &engine, false).unwrap_err();
        assert!(err.contains("the EQ is off"), "{err}");
        assert_eq!(engine.peq(), None);
        assert_eq!(inner.applied, None);
        assert!(inner.hold && matches!(inner.status, Status::Error { .. }));
    }

    #[test]
    fn a_failed_save_that_cannot_be_undone_says_the_change_is_still_playing() {
        let (mut inner, engine, _) = running();
        engine.then(&[OK, PREVIOUS, PREVIOUS]);
        let err = edit(&mut inner, &engine, false).unwrap_err();
        assert!(err.contains("still playing"), "{err}");
        assert!(inner.applied.as_deref().unwrap().contains("g=5"), "{:?}", inner.applied);
        assert!(inner.hold);
    }

    #[test]
    fn a_failed_save_into_an_unknown_state_says_so() {
        let (mut inner, engine, _) = running();
        engine.then(&[OK, UNKNOWN, UNKNOWN]);
        let err = edit(&mut inner, &engine, false).unwrap_err();
        assert!(err.contains("known state"), "{err}");
        assert!(inner.hold && !engine.peq_known());
    }

    #[test]
    fn a_refused_change_keeps_its_message_across_track_changes() {
        let (mut inner, engine, a) = running();
        engine.then(&[PREVIOUS]);
        edit(&mut inner, &engine, true).unwrap_err();
        let shown = (inner.status.clone(), inner.detail.clone());
        assert!(matches!(shown.0, Status::Error { .. }));
        let calls = engine.calls.borrow().len();
        track_with(&mut inner, &engine);
        assert_eq!((inner.status.clone(), inner.detail.clone()), shown);
        assert_eq!(engine.calls.borrow().len(), calls, "the old EQ is known to be in place");
        assert_eq!(engine.peq().as_deref(), Some(a.as_str()));
    }

    #[test]
    fn an_unknown_state_is_cleared_only_by_a_confirmed_reinstall() {
        let (mut inner, engine, a) = running();
        engine.then(&[UNKNOWN]);
        edit(&mut inner, &engine, true).unwrap_err();
        assert!(inner.hold);
        // The record still says `a`, but the player cannot vouch for it: the next track
        // reinstalls `a` rather than trusting the record.
        engine.then(&[UNKNOWN]);
        track_with(&mut inner, &engine);
        assert_eq!(engine.calls.borrow().last().unwrap().as_deref(), Some(a.as_str()));
        assert!(inner.hold && matches!(inner.status, Status::Error { .. }));
        // This time it goes in, so the error clears and the status comes from the player.
        track_with(&mut inner, &engine);
        assert!(!inner.hold);
        assert!(matches!(inner.status, Status::Active { .. }), "{:?}", inner.status);
        assert_eq!(inner.detail, None);
    }

    #[test]
    fn active_needs_the_player_to_confirm_the_exact_curve() {
        let (mut inner, engine, _) = running();
        engine.heard.set(false);
        track_with(&mut inner, &engine);
        assert!(matches!(inner.status, Status::Pending { .. }), "{:?}", inner.status);
    }
}
