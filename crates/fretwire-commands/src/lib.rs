//! The transport-neutral command surface — thin wrappers over `fretwire_core::Session`, exposing
//! the editor to any frontend transport. `fretwire-tauri` consumes it through one-line
//! `#[tauri::command]` wrappers; a future `fretwire-serve` (HTTP) is the second consumer this
//! crate exists for (see `docs/serve-mode.md`). The live session is held in [`AppState`] behind an
//! `Arc<Mutex<…>>`, so `connect` opens it once and every later command reuses it.
//!
//! **Threading:** all device I/O is blocking USB, so these commands are `async` and run the work on
//! a background thread via `spawn_blocking`. Running them synchronously would block the caller's
//! event loop (Tauri's webview thread, a server's reactor) — freezing the UI and deadlocking the
//! very call that's meant to return. Callers must therefore await these on a tokio runtime;
//! Tauri's `async_runtime` is one.
//!
//! **Events:** the two device-originated flows (the heartbeat, export progress) reach the frontend
//! through the [`events::EventSink`] each transport implements — see [`events`].
//!
//! Mutating commands re-read the preset and return the fresh `PresetDto`, so the frontend always
//! renders authoritative device state.

pub mod dispatch;
pub mod dto;
pub mod events;

use crate::dto::{
    BackupFileDto, BackupInfoDto, BackupSummaryDto, CategoryDto, DataStatusDto, DetectedDeviceDto,
    FavoriteDto, HlxPreviewDto, ImportResultDto, IrFileDto, IrSlotDto, ModelChoiceDto, PresetDto,
    PresetListItem, RestoreReportDto, SettingDto, SplitTypeDto, UpdateStatusDto,
};
use crate::events::{Event, EventSink};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use fretwire_core::backup::Backup;
use fretwire_core::{EditorPreset, Session};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct AppState {
    pub session: Arc<Mutex<Option<Session>>>,
    /// Copy/paste buffer for whole presets: the raw stream as read off the device, plus the name it
    /// had. Kept here rather than handed to the frontend because it is ~7 KB of binary that the UI
    /// has no use for — the JS side only ever sees the name, for the button's label.
    pub clipboard: Arc<Mutex<Option<PresetClip>>>,
    /// Copy/paste buffer for a single block.
    pub block_clipboard: Arc<Mutex<Option<BlockClip>>>,
    /// Set by `cancel_export` to call off an export sweep in flight. It lives outside the session
    /// lock on purpose: the sweep holds that lock for its whole run (forty minutes for a Floor's
    /// eight setlists), so a cancel that needed the lock could never arrive.
    pub cancel_export: Arc<AtomicBool>,
}

/// A copied preset: the raw stream exactly as read off the device, and the name it had.
#[derive(Clone)]
pub struct PresetClip {
    pub raw: Vec<u8>,
    pub name: String,
}

/// A copied block: enough to rebuild it in another slot without touching the preset blob.
#[derive(Clone)]
pub struct BlockClip {
    pub name: String,
    pub model_index: i64,
    /// The paired cab/IR for an amp+cab block; `-1` when there isn't one, matching `swap_model`.
    pub paired_index: i64,
    pub bypassed: bool,
    /// `(param index, value)` for the main model and, separately, the paired sub-model. Captured as
    /// typed values so each one goes back on the wire as the type it came off as.
    pub params: Vec<(i64, fretwire_core::fretwire_data::stream::ParamValue)>,
    pub paired_params: Vec<(i64, fretwire_core::fretwire_data::stream::ParamValue)>,
}

/// Spawn the keepalive heartbeat. While a session is open, this beats every 250 ms — same cadence as
/// the iced GUI — sending an idle frame on each channel and draining the device's queued
/// status-pushes/meters. Without it, those pile up between commands and desync the next read (a model
/// swap then times out and every later command hangs on the lock). Runs for the app's lifetime;
/// no-ops while disconnected.
///
/// Device-originated changes (footswitch bypass, panel snapshot/preset switch) are forwarded to the
/// frontend as a `device-pushes` event so the GUI follows the hardware live.
///
/// If the pedal stops answering, the beat **gives up** rather than retrying forever: a wedged device
/// makes every send burn the full write timeout, and since each beat holds the session lock, the
/// whole GUI hangs behind it. Observed 2026-07-31 — a stalled preset write left the heartbeat
/// failing every 2.25 s for the ~50 s until the user disconnected by hand. After
/// [`LOST_AFTER_BEATS`] consecutive failures the session is dropped and the frontend told via
/// `device-lost`.
pub fn spawn_heartbeat(sink: impl EventSink, session: Arc<Mutex<Option<Session>>>) {
    /// Consecutive failed beats before we declare the device gone. More than one so a single
    /// transient error can't disconnect a healthy session; small because each failure now costs a
    /// two-second timeout, and `Session::device_lost` short-circuits this on the first stall anyway.
    const LOST_AFTER_BEATS: u32 = 3;

    std::thread::spawn(move || {
        let mut failures = 0u32;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            // Poll under the lock, then release it before emitting.
            let mut lost = None;
            let pushes = {
                let Ok(mut guard) = session.lock() else {
                    continue;
                };
                match guard.as_mut() {
                    Some(s) => match s.poll_events() {
                        Ok(pushes) => {
                            failures = 0;
                            // A panel-side preset switch changes the editing context, same as
                            // goto_preset — the history belongs to the old preset. (The frontend's
                            // follow-up read reseeds.)
                            if pushes.iter().any(|p| {
                                matches!(
                                    p,
                                    fretwire_core::fretwire_data::stream::StatusPush::Preset(_)
                                )
                            }) {
                                s.clear_history();
                            }
                            pushes
                        }
                        Err(e) => {
                            failures += 1;
                            tracing::warn!(%e, failures, "keepalive failed");
                            // `device_lost` means the OUT endpoint has stalled, which no amount of
                            // waiting fixes — don't sit through the full failure count for it.
                            if s.device_lost() || failures >= LOST_AFTER_BEATS {
                                tracing::error!(
                                    "device stopped responding — dropping the session; the pedal \
                                     needs a power cycle"
                                );
                                failures = 0;
                                // Drops the `Session`, which closes and releases the interface.
                                *guard = None;
                                lost = Some(
                                    "The pedal stopped responding and the session was closed. \
                                     Power-cycle the HX device, then reconnect.",
                                );
                            }
                            Vec::new()
                        }
                    },
                    None => {
                        failures = 0;
                        continue;
                    }
                }
            };
            if let Some(msg) = lost {
                sink.emit(Event::DeviceLost(msg));
            }
            let dtos = crate::dto::push_dtos(&pushes);
            if !dtos.is_empty() {
                sink.emit(Event::DevicePushes(dtos));
            }
        }
    });
}

/// The command result type: errors cross every transport as plain strings, exactly as Tauri
/// rejects an `invoke` — the frontend renders them with `String(e)` and nothing more.
pub type R<T> = Result<T, String>;

/// Run `f` against the live session on a background thread, mapping errors to strings.
async fn run<T, F>(state: &AppState, f: F) -> R<T>
where
    T: Send + 'static,
    F: FnOnce(&mut Session) -> fretwire_core::Result<T> + Send + 'static,
{
    let sess = state.session.clone();
    tokio::task::spawn_blocking(move || {
        let mut guard = sess
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?;
        let s = guard.as_mut().ok_or("not connected to the HX Stomp")?;
        f(s).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

/// Build the wire DTO, stamping the session's edit-history state (which `From` can't see).
fn dto(s: &Session, p: &EditorPreset) -> PresetDto {
    let mut d = PresetDto::from(p);
    d.device_name = Some(s.device().name.to_string());
    d.device_matches = s.device_matches_preset(p);
    d.undo_depth = s.undo_depth() as i64;
    d.redo_depth = s.redo_depth() as i64;
    d.history = s.history_labels();
    d.history_cursor = s.history_cursor() as i64;
    d.dirty = s.dirty();
    // The star: which blocks are a favorite, by the pedal's rule. `favorite_match` compares against
    // the list read at connect and reads nothing.
    for (dto_block, block) in d.blocks.iter_mut().zip(p.blocks.iter()) {
        dto_block.favorite = s.favorite_match(block).map(|f| f.name.clone());
    }
    d
}

/// The device's favorites, for the picker.
///
/// Served from the list read at connect. It used to re-read, on the idea that the ops were cheap —
/// they are not: the list is one ask plus **one per favorite**, so a pedal with 28 of them paid for
/// 58 round trips at startup because the frontend asks right after connecting (issue #22). Nothing
/// on our side writes the store, so the cache only goes stale if the player saves a favorite on the
/// pedal itself, which arrives as a type-56 push.
pub async fn favorites(state: &AppState) -> R<Vec<FavoriteDto>> {
    run(state, |s| {
        let favs: Vec<fretwire_core::Favorite> = s.favorites()?.to_vec();
        Ok(favs.iter().map(|f| favorite_dto(s, f)).collect())
    })
    .await
}

fn favorite_dto(s: &Session, f: &fretwire_core::Favorite) -> FavoriteDto {
    let cat = s.catalog();
    let choice = cat.choice_by_index(f.model);
    let cab_load = f.paired_cab.and_then(|c| cat.model_load_by_index(c));
    let dsp_load = match (choice.as_ref().and_then(|c| c.dsp_load), cab_load) {
        (Some(a), Some(b)) => Some(a + b),
        (a, None) => a,
        (None, b) => b,
    };
    FavoriteDto {
        index: f.index,
        name: f.name.clone(),
        model_index: f.model,
        model_name: choice
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| s.model_label(f.model)),
        symbolic_id: choice.as_ref().map(|c| c.symbolic_id.clone()),
        category: choice.as_ref().and_then(|c| c.category),
        paired_index: f.paired_cab,
        paired_model_name: f.paired_cab.and_then(|c| cat.model_name_by_index(c)),
        dsp_load,
    }
}

/// Add favorite `index` to the end of the chain: the block with its cab, then its values.
pub async fn add_favorite(state: &AppState, index: i64) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| favorite_label(s, index),
        move |s| s.add_favorite(index, None),
    )
    .await
}

/// Add favorite `index` into a specific empty grid slot.
pub async fn add_favorite_at(state: &AppState, slot: i64, index: i64) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| favorite_label(s, index),
        move |s| s.add_favorite(index, Some(slot)),
    )
    .await
}

fn favorite_label(s: &Session, index: i64) -> String {
    let name = s
        .cached_favorites()
        .iter()
        .find(|f| f.index == index)
        .map(|f| f.name.clone())
        .unwrap_or_else(|| format!("favorite {index}"));
    format!("Add favorite {name}")
}

/// Mutate via `f`, then re-read the preset so the frontend gets fresh, authoritative state.
async fn mutate<F>(state: &AppState, f: F) -> R<PresetDto>
where
    F: FnOnce(&mut Session) -> fretwire_core::Result<()> + Send + 'static,
{
    run(state, move |s| {
        f(s)?;
        let p = s.read_preset()?;
        Ok(dto(s, &p))
    })
    .await
}

/// [`mutate`] for an **undoable edit**: brackets `f` with `edit_begin(label)`/`edit_commit()` so
/// the post-edit state lands on the history timeline under that label. `label` is a builder run
/// against the *pre-edit* session, so it can name blocks/params via `slot_label`/`param_label`
/// (e.g. "Delete Simple Delay", not "Delete block (slot 4)").
async fn mutate_edit<L, F>(state: &AppState, label: L, f: F) -> R<PresetDto>
where
    L: FnOnce(&Session) -> String + Send + 'static,
    F: FnOnce(&mut Session) -> fretwire_core::Result<()> + Send + 'static,
{
    run(state, move |s| {
        let label = label(s);
        s.edit_begin(&label);
        // Close the history entry on the failure path too, or a refused edit leaves it dangling.
        let p = match f(s).and_then(|()| s.read_preset()) {
            Ok(p) => p,
            Err(e) => {
                s.edit_abort();
                return Err(e);
            }
        };
        s.edit_commit();
        Ok(dto(s, &p))
    })
    .await
}

/// Adapt a session method that already re-reads and returns an `EditorPreset`.
async fn returning<F>(state: &AppState, f: F) -> R<PresetDto>
where
    F: FnOnce(&mut Session) -> fretwire_core::Result<EditorPreset> + Send + 'static,
{
    run(state, move |s| {
        let p = f(s)?;
        Ok(dto(s, &p))
    })
    .await
}

/// [`returning`] for an **undoable edit**: brackets `f` (which re-reads internally) with
/// `edit_begin(label)`/`edit_commit()`. `label` builds against the pre-edit session (see
/// [`mutate_edit`]).
async fn returning_edit<L, F>(state: &AppState, label: L, f: F) -> R<PresetDto>
where
    L: FnOnce(&Session) -> String + Send + 'static,
    F: FnOnce(&mut Session) -> fretwire_core::Result<EditorPreset> + Send + 'static,
{
    run(state, move |s| {
        let label = label(s);
        s.edit_begin(&label);
        let p = match f(s) {
            Ok(p) => p,
            Err(e) => {
                s.edit_abort();
                return Err(e);
            }
        };
        s.edit_commit();
        Ok(dto(s, &p))
    })
    .await
}

// ---- reference data (first run) ----

/// Whether the Line 6 reference data has been imported. Cheap (one `stat` plus a dir listing), so
/// the frontend calls it on startup to decide between the editor and the first-run screen.
pub fn data_status() -> DataStatusDto {
    fretwire_core::import::data_status().into()
}

/// Import the reference data from the user's own HX Edit installer or an extracted `res/` folder.
/// Unpacking an installer shells out to `7z` and walks the tree, so it runs off the UI thread.
pub async fn import_data(source: String) -> R<ImportResultDto> {
    tokio::task::spawn_blocking(move || {
        fretwire_core::import::import_from(std::path::Path::new(&source))
            .map(ImportResultDto::from)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

// ---- update check ----

/// What the update check knows, from its file alone: the preference (or that it has not been
/// asked), the last result, and how this binary was installed. No network.
pub fn update_status() -> UpdateStatusDto {
    fretwire_core::update::status().into()
}

/// Run the check. `force` is an explicit "check now" — it probes regardless of the preference and
/// the daily interval and reports a failure. Without it this is the automatic startup check: it
/// only reaches out when the user has opted in and a day has passed, and otherwise answers from
/// the file. The request runs off the caller's thread; the timeout is the module's.
pub async fn update_check(force: bool) -> R<UpdateStatusDto> {
    tokio::task::spawn_blocking(move || {
        fretwire_core::update::check(force)
            .map(UpdateStatusDto::from)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

/// Record the user's answer to "check for new versions once a day?".
pub async fn update_pref(enabled: bool) -> R<UpdateStatusDto> {
    tokio::task::spawn_blocking(move || {
        fretwire_core::update::set_enabled(enabled)
            .map(UpdateStatusDto::from)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

// ---- connection ----

/// USB enumeration only — does not claim the interface, safe to call anytime.
///
/// Returns what is actually plugged in rather than a bare yes/no, so the UI can name the pedal it
/// found. An empty list means nothing was seen.
pub async fn detect() -> R<Vec<DetectedDeviceDto>> {
    tokio::task::spawn_blocking(|| {
        fretwire_core::fretwire_usb::present_devices()
            .map(|found| found.into_iter().map(DetectedDeviceDto::from).collect())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

pub fn is_connected(state: &AppState) -> bool {
    state.session.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Open the session (idempotent) and return the current preset.
pub async fn connect(state: &AppState) -> R<PresetDto> {
    let sess = state.session.clone();
    tokio::task::spawn_blocking(move || -> R<PresetDto> {
        let mut guard = sess
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?;
        if guard.is_none() {
            *guard = Some(Session::connect().map_err(|e| e.to_string())?);
        }
        let s = guard.as_mut().expect("just set");
        let preset = s.read_preset().map_err(|e| e.to_string())?;
        // Favorites, for the star and the picker. Best effort: a device or firmware without the
        // store still connects.
        if let Err(e) = s.refresh_favorites() {
            tracing::warn!(error = %e, "favorites not read at connect");
        }
        Ok(dto(s, &preset))
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

/// Close the session (clean teardown) and drop it. No-op if not connected.
pub async fn disconnect(state: &AppState) -> R<()> {
    let sess = state.session.clone();
    tokio::task::spawn_blocking(move || {
        let taken = sess
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?
            .take();
        if let Some(mut s) = taken {
            s.close().map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

pub async fn read_preset(state: &AppState) -> R<PresetDto> {
    returning(state, |s| s.read_preset()).await
}

pub async fn read_preset_with_identity(state: &AppState) -> R<PresetDto> {
    returning(state, |s| s.read_preset_with_identity()).await
}

// ---- undo / redo ----

/// Restore the pre-edit snapshot (op-21 write of the prior preset blob; edit buffer only).
pub async fn undo(state: &AppState) -> R<PresetDto> {
    returning(state, |s| s.undo()).await
}

pub async fn redo(state: &AppState) -> R<PresetDto> {
    returning(state, |s| s.redo()).await
}

/// Jump the edit buffer to history timeline entry `index` (history-pane click / A-B compare).
pub async fn history_jump(state: &AppState, index: usize) -> R<PresetDto> {
    returning(state, move |s| s.history_jump(index)).await
}

// ---- block edits ----

/// `bypassed = true` engages bypass (block OFF); `false` activates the block.
pub async fn set_bypass(state: &AppState, slot: i64, bypassed: bool) -> R<PresetDto> {
    mutate_edit(
        state,
        move |s| {
            format!(
                "{} {}",
                if bypassed { "Bypass" } else { "Enable" },
                s.slot_label(slot)
            )
        },
        move |s| s.set_enabled(slot, !bypassed),
    )
    .await
}

pub async fn set_param(state: &AppState, slot: i64, param_index: i64, value: f32) -> R<PresetDto> {
    mutate_edit(
        state,
        move |s| format!("Set {}", s.param_label(slot, false, param_index)),
        move |s| s.set_param(slot, param_index, value),
    )
    .await
}

/// Fire-and-forget param write for live audio feedback **while a slider drags** — no history
/// entry, no re-read (fast). The gesture ends with an ordinary `set_param`, which is the
/// authoritative commit. Mirrors HX Edit streaming values during a knob turn.
pub async fn preview_param(state: &AppState, slot: i64, param_index: i64, value: f32) -> R<()> {
    run(state, move |s| s.set_param(slot, param_index, value)).await
}

/// Tell the pedal which block the GUI has selected (op 78), so its View-mode cursor follows the
/// editor as it follows HX Edit (issue #21). Fire-and-forget: no history entry, no re-read — the
/// preset does not change, and this fires on every block click.
pub async fn select_block(state: &AppState, slot: i64) -> R<()> {
    run(state, move |s| s.select_block(slot)).await
}

/// [`preview_param`] for the paired cab/IR params.
pub async fn preview_paired_param(
    state: &AppState,
    slot: i64,
    param_index: i64,
    value: f32,
) -> R<()> {
    run(state, move |s| s.set_paired_param(slot, param_index, value)).await
}

pub async fn set_paired_param(
    state: &AppState,
    slot: i64,
    param_index: i64,
    value: f32,
) -> R<PresetDto> {
    mutate_edit(
        state,
        move |s| format!("Set {}", s.param_label(slot, true, param_index)),
        move |s| s.set_paired_param(slot, param_index, value),
    )
    .await
}

/// Set an integer/enum/bool parameter by option index (sent on the wire as an int, not a float).
/// `paired` targets the block's cab/IR sub-model.
pub async fn set_param_enum(
    state: &AppState,
    slot: i64,
    paired: bool,
    param_index: i64,
    value: i64,
) -> R<PresetDto> {
    mutate_edit(
        state,
        move |s| format!("Set {}", s.param_label(slot, paired, param_index)),
        move |s| s.set_param_enum(slot, paired, param_index, value),
    )
    .await
}

/// Set one of the preset globals the input block shows — Gtr Pad, by the `setting_id` its
/// `ParamDto` carries — with op 25. An edit like any other: on the timeline, and the preset is
/// re-read. Refuses any other id, so this can't become a back door to the global settings.
pub async fn set_preset_setting(state: &AppState, id: i64, value: i64) -> R<PresetDto> {
    use fretwire_core::editor::INPUT_SETTINGS;
    let Some(&(_, _, label)) = INPUT_SETTINGS.iter().find(|(i, _, _)| *i == id) else {
        return Err(format!(
            "setting {id} is not a preset setting fretwire edits"
        ));
    };
    mutate_edit(
        state,
        move |_| format!("Set {label}"),
        move |s| s.set_setting(id, value),
    )
    .await
}

/// Route DSP `dsp`'s input to `index`, a position in
/// [`fretwire_core::editor::STOMP_INPUT_SOURCES`] — the input node's Source dropdown, written with
/// op 42. An edit like any other: on the timeline, and the preset is re-read.
pub async fn set_input_source(state: &AppState, dsp: usize, index: usize) -> R<PresetDto> {
    use fretwire_core::editor::STOMP_INPUT_SOURCES;
    let Some(&(source, label)) = STOMP_INPUT_SOURCES.get(index) else {
        return Err(format!("input source {index} is not one fretwire knows"));
    };
    mutate_edit(
        state,
        move |_| format!("Input → {label}"),
        move |s| s.set_input_source(dsp, source).map(|_| ()),
    )
    .await
}

/// Swap the model at `slot` to `model_index` (a `Helix.sym` index). `paired_index` preserves an
/// amp's cab/IR pairing across the swap; pass `-1` for no pairing.
pub async fn swap_model(
    state: &AppState,
    slot: i64,
    model_index: i64,
    paired_index: i64,
) -> R<PresetDto> {
    // `returning_edit` + `read_preset_settled`, not `mutate_edit`: the device ACKs the swap before it
    // has rewritten the block's params, so a plain read-back can return the new model carrying the
    // old model's values (see `Session::read_preset_settled`).
    returning_edit(
        state,
        move |s| {
            let mut label = format!(
                "{} \u{2192} {}",
                s.slot_label(slot),
                s.model_label(model_index)
            );
            // Name the cab too, so a cab-only change doesn't read as an amp swap.
            if paired_index >= 0 {
                label.push_str(&format!(" + {}", s.model_label(paired_index)));
            }
            label
        },
        move |s| {
            s.swap_model(slot, model_index, paired_index)?;
            s.read_preset_settled(slot)
        },
    )
    .await
}

pub async fn add_block(state: &AppState, model_index: i64, paired_index: i64) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| format!("Add {}", s.model_label(model_index)),
        move |s| s.add_block_append(model_index, paired_index),
    )
    .await
}

/// Add a block into a specific **empty grid slot** (the HX Edit "click an empty cell" flow),
/// rather than appending to the end of the chain.
pub async fn add_block_at(
    state: &AppState,
    slot: i64,
    model_index: i64,
    paired_index: i64,
) -> R<PresetDto> {
    // Settled read-back for the same reason as `swap_model` — op 39 fills the new block's params
    // after it ACKs.
    returning_edit(
        state,
        move |s| format!("Add {}", s.model_label(model_index)),
        move |s| {
            s.add_block_at(slot, model_index, paired_index)?;
            s.read_preset_settled(slot)
        },
    )
    .await
}

pub async fn delete_block(state: &AppState, slot: i64) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| format!("Delete {}", s.slot_label(slot)),
        move |s| s.delete_block(slot),
    )
    .await
}

/// Empty the loaded preset: delete every block and reset every snapshot name to the device's
/// default. Assignments and footswitch bindings go with the blocks that owned them, and a split
/// collapses to serial on its own — both verified on hardware, see `Session::clear_preset`.
///
/// One history entry, and edit-buffer only: an accidental clear is one Ctrl+Z, or a preset reload.
pub async fn clear_preset(state: &AppState) -> R<PresetDto> {
    returning_edit(state, |_| "Clear preset".to_string(), |s| s.clear_preset()).await
}

/// Discard the edit buffer: reload the current preset as last saved (a same-slot `goto` is a real
/// reload — see `Session::revert_preset`). Deliberately an undoable edit rather than a context
/// switch: unlike `goto_preset` this keeps the history, so the pre-revert state is one Undo away
/// — the safety net for the one gesture whose whole job is throwing edits out.
pub async fn revert_preset(state: &AppState) -> R<PresetDto> {
    returning_edit(
        state,
        |_| "Revert to saved".to_string(),
        |s| s.revert_preset(),
    )
    .await
}

/// Reorder a block within the serial chain to order position `gap` (serial presets only).
pub async fn reorder_block(state: &AppState, src_slot: i64, gap: usize) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| format!("Move {}", s.slot_label(src_slot)),
        move |s| s.reorder_block(src_slot, gap),
    )
    .await
}

// ---- routing (split presets) ----

/// Move a block to the parallel (B) row or back to series (A), at insertion index `pos` in the row.
pub async fn move_block_to_row(
    state: &AppState,
    src_slot: i64,
    parallel: bool,
    pos: usize,
) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| format!("Move {}", s.slot_label(src_slot)),
        move |s| s.move_block_to_row(src_slot, parallel, pos),
    )
    .await
}

/// Move a block to the common (pre-split) region.
pub async fn move_before_split(state: &AppState, src_slot: i64) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| format!("Move {}", s.slot_label(src_slot)),
        move |s| s.move_before_split(src_slot),
    )
    .await
}

/// Place a block into an exact grid slot (the routing-grid primitive). `dst_slot` must be empty.
pub async fn place_block(state: &AppState, src_slot: i64, dst_slot: i64) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| format!("Move {}", s.slot_label(src_slot)),
        move |s| s.place_block(src_slot, dst_slot),
    )
    .await
}

/// Insert the dragged block before/after the occupied `dst_slot`, shifting neighbors to make room
/// (bubbled single op-43 moves; HX Edit's insert semantics for a drop onto a block).
pub async fn insert_block(
    state: &AppState,
    src_slot: i64,
    dst_slot: i64,
    before: bool,
) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| {
            format!(
                "Move {} {} {}",
                s.slot_label(src_slot),
                if before { "before" } else { "after" },
                s.slot_label(dst_slot)
            )
        },
        move |s| s.insert_block(src_slot, dst_slot, before),
    )
    .await
}

/// Move the split ("split") or join ("mixer") node to signal-flow column `pos` on the top row —
/// re-classifies blocks between common/path-A/common-after without moving any block. Goes through
/// the op-21 whole-preset write (edit buffer only).
pub async fn set_node_pos(state: &AppState, node: String, pos: i64, dsp: usize) -> R<PresetDto> {
    use fretwire_core::fretwire_data::stream::slot_kind;
    let kind = match node.as_str() {
        "split" => slot_kind::SPLIT,
        "mixer" => slot_kind::MIXER,
        other => {
            return Err(format!(
                "unknown node kind {other:?} (want \"split\" or \"mixer\")"
            ));
        }
    };
    returning_edit(
        state,
        move |_| format!("Move {node} node \u{2192} col {pos}"),
        move |s| s.set_node_pos(dsp, kind, pos),
    )
    .await
}

/// Set the split type by swapping the split node's model (Y / A-B / Crossover / Dynamic).
pub async fn set_split_type(state: &AppState, split_slot: i64, model_index: i64) -> R<PresetDto> {
    returning_edit(
        state,
        move |s| format!("Split type \u{2192} {}", s.model_label(model_index)),
        move |s| s.set_split_type(split_slot, model_index),
    )
    .await
}

// ---- controller assignments ----
//
// Two mechanisms, and the UI keeps them apart because the device does: a block's **bypass** on a
// footswitch is written with ops 56/57 and shows as `BlockDto::footswitch`, while a **parameter**
// under a controller is written with op 37 and shows in `PresetDto::assignments`. See
// `docs/protocol.md`, "Controller assignments — writing them".
//
// All four use `mutate_edit`, i.e. the ordinary immediate re-read, and **not**
// `read_preset_settled`. That was worth checking rather than assuming: a model swap ACKs before the
// device has rewritten the block's param area, which is why `swap_model` has to re-read until the
// decode stops changing. These do not — assigning, removing and unassigning all read back correctly
// on the very next read, three rounds in a row [solid — 2026-08-22].

/// Put the block in `slot`'s bypass on footswitch `switch` (**zero-based**, so 0 is FS1).
///
/// Re-sending it for a different switch **moves** the binding rather than adding a second one
/// [solid — verified live], so the UI's picker needs no unassign-then-assign dance.
pub async fn assign_bypass(state: &AppState, slot: i64, switch: i64) -> R<PresetDto> {
    mutate_edit(
        state,
        move |s| {
            format!(
                "{} \u{2192} {}",
                s.switch_label(switch + 1),
                s.slot_label(slot)
            )
        },
        move |s| s.assign_bypass_to_switch(slot, switch),
    )
    .await
}

/// Take the block in `slot` off footswitch `switch` (zero-based). `switch` must be the one it is
/// actually on — the UI reads that from `BlockDto::footswitch`, which is one-based.
pub async fn unassign_bypass(state: &AppState, slot: i64, switch: i64) -> R<PresetDto> {
    mutate_edit(
        state,
        move |s| format!("{} off {}", s.slot_label(slot), s.switch_label(switch + 1)),
        move |s| s.unassign_bypass_from_switch(slot, switch),
    )
    .await
}

/// Set or clear (`label: None`) the custom label on footswitch `switch` (zero-based). Rides the
/// op-21 whole-preset write — there is no surgical op we know for it — so it is edit-buffer only,
/// like every other edit here.
pub async fn set_switch_label(
    state: &AppState,
    switch: i64,
    label: Option<String>,
) -> R<PresetDto> {
    let undo = match &label {
        Some(l) => format!("FS{} label \u{201c}{l}\u{201d}", switch + 1),
        None => format!("FS{} label cleared", switch + 1),
    };
    returning_edit(
        state,
        move |_| undo,
        move |s| s.set_switch_label(switch as usize, label.as_deref()),
    )
    .await
}

/// Set or clear (`color: None`) the custom LED colour on footswitch `switch` (zero-based). The
/// value is HX Edit's palette index. Same op-21 route as `set_switch_label`.
pub async fn set_switch_color(state: &AppState, switch: i64, color: Option<i64>) -> R<PresetDto> {
    let undo = match color {
        Some(c) => format!("FS{} colour {c}", switch + 1),
        None => format!("FS{} colour cleared", switch + 1),
    };
    returning_edit(
        state,
        move |_| undo,
        move |s| s.set_switch_color(switch as usize, color),
    )
    .await
}

/// Set a footswitch's type: momentary (hold) or latching. Same op-21 route as the label.
pub async fn set_switch_momentary(state: &AppState, switch: i64, momentary: bool) -> R<PresetDto> {
    let undo = format!(
        "FS{} {}",
        switch + 1,
        if momentary { "momentary" } else { "latching" }
    );
    returning_edit(
        state,
        move |_| undo,
        move |s| s.set_switch_momentary(switch as usize, momentary),
    )
    .await
}

/// Put a parameter under controller `source`, or remove it with source 0.
///
/// **The device does not range-check `source`** — an ordinal past the end of the controller table
/// is accepted and silently does nothing. `Session::assign_param` bounds it against the loaded
/// preset's own table, which is ten entries on a Stomp and thirteen on an XL; it used to be bounded
/// here at a flat 9, which refused an XL's FS6 through FS8 (issue #13).
pub async fn assign_param(
    state: &AppState,
    slot: i64,
    param_index: i64,
    source: i64,
    paired: bool,
) -> R<PresetDto> {
    mutate_edit(
        state,
        move |s| {
            let p = s.param_label(slot, paired, param_index);
            if source == 0 {
                format!("Unassign {p}")
            } else {
                format!(
                    "{} \u{2192} {p}",
                    crate::dto::source_name(source, s.assign_sources())
                )
            }
        },
        move |s| s.assign_param(slot, paired, param_index, source),
    )
    .await
}

/// Move one end of an existing assignment's travel: `max = false` is Min, `true` is Max. The value
/// is in the parameter's own units, the same ones `set_param` takes.
pub async fn set_assign_travel(
    state: &AppState,
    slot: i64,
    param_index: i64,
    max: bool,
    value: f32,
    paired: bool,
) -> R<PresetDto> {
    mutate_edit(
        state,
        move |s| {
            format!(
                "{} {} of {}",
                if max { "Max" } else { "Min" },
                value,
                s.param_label(slot, paired, param_index)
            )
        },
        move |s| s.set_assign_travel(slot, paired, param_index, max, value),
    )
    .await
}

// ---- snapshots / preset navigation / persistence ----

pub async fn set_snapshot(state: &AppState, index: i64) -> R<PresetDto> {
    mutate(state, move |s| s.set_snapshot(index)).await
}

pub async fn goto_preset(state: &AppState, bank: i64, preset: i64) -> R<PresetDto> {
    // Switching preset changes the editing context — the history belongs to the old one.
    mutate(state, move |s| {
        s.clear_history();
        s.goto_preset(bank, preset)
    })
    .await
}

/// Save the edit buffer to flash at `bank`/`slot` under `name` (op 71).
pub async fn save_preset(state: &AppState, bank: i64, slot: i64, name: String) -> R<PresetDto> {
    mutate(state, move |s| {
        check_cross_setlist_write(s, bank, "save_preset")?;
        s.save_preset(bank, slot, &name)
    })
    .await
}

/// Rename a preset in flash, name-only (op 6) — does not commit the edit buffer.
pub async fn rename_preset(state: &AppState, bank: i64, slot: i64, name: String) -> R<()> {
    run(state, move |s| {
        check_cross_setlist_write(s, bank, "rename_preset")?;
        s.rename_preset(bank, slot, &name)
    })
    .await
}

/// Rename a snapshot of the current preset (op 89). An ordinary buffer edit — undoable, and
/// unsaved until the preset is saved.
pub async fn rename_snapshot(state: &AppState, index: i64, name: String) -> R<PresetDto> {
    mutate_edit(
        state,
        move |_| format!("Rename snapshot {}", index + 1),
        move |s| s.rename_snapshot(index, &name),
    )
    .await
}

/// List the presets in one **setlist**. `bank` defaults to 0 — the HX Stomp's only list, and
/// Factory 1 on the Helix Floor.
pub async fn list_presets(state: &AppState, bank: Option<i64>) -> R<Vec<PresetListItem>> {
    let bank = bank.unwrap_or(0);
    run(state, move |s| {
        let device = s.device();
        Ok(s.list_presets_in(bank)?
            .into_iter()
            .map(|(index, name)| PresetListItem {
                label: device.preset_label(index as i64),
                index: index as i64,
                name,
                // A live listing is already one setlist's worth; the caller passed the bank.
                bank,
                setlist: None,
            })
            .collect())
    })
    .await
}

/// Reject a flash write aimed at a setlist the device isn't currently in, unless
/// [`session::cross_setlist_write_enabled`](fretwire_core::session::cross_setlist_write_enabled).
///
/// The device's own last-read identity is the reference, not anything the frontend tracks — the
/// point is to be a guard, and a guard that trusts its caller isn't one.
fn check_cross_setlist_write(s: &Session, bank: i64, what: &str) -> fretwire_core::Result<()> {
    s.check_cross_setlist_write(s.last_identity().map(|i| i.bank), bank, what)
}

/// Whether the app may write into a setlist the device isn't in — so the UI can *show* the limit
/// (grey out Save As while browsing elsewhere) instead of letting the write fail at the wire.
pub async fn cross_setlist_write_allowed() -> bool {
    fretwire_core::session::cross_setlist_write_enabled()
}

/// The connected device's setlist names, in bank order — eight on the Helix Floor.
///
/// Browsing between them is **enabled**; only cross-setlist *writes* are gated, see
/// [`fretwire_core::session::cross_setlist_write_enabled`]. The picker renders only for more than one setlist, so a Stomp
/// still shows none.
pub async fn setlists(state: &AppState) -> R<Vec<String>> {
    run(state, |s| {
        Ok(s.device()
            .setlist_names()
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>())
    })
    .await
}

/// Resolve a user-typed backup path: `~/` and bare relative paths land in `$HOME`.
fn backup_path(p: &str) -> std::path::PathBuf {
    use std::path::PathBuf;
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    };
    let p = p.trim();
    if let Some(rest) = p.strip_prefix("~/") {
        return home().join(rest);
    }
    let pb = PathBuf::from(p);
    if pb.is_absolute() {
        pb
    } else {
        home().join(pb)
    }
}

/// Export presets to a JSON file at `path` (relative/`~/` paths land in `$HOME`) — `banks` names
/// the setlists to walk. Reads only: flash is untouched, but the active-preset cursor sweeps every
/// listed setlist and any unsaved edit-buffer changes are reloaded from flash.
///
/// This is a setlist export, not a device backup — presets only, no globals and no IRs.
///
/// Progress streams to the frontend as `backup-progress` events; returns the count written. A
/// `cancel_export` in flight stops the sweep and writes what it has, which is why the count is
/// worth returning rather than assumed. The frontend re-reads the preset afterwards (the sweep
/// cleared the edit history).
pub async fn export_setlists(
    state: &AppState,
    sink: impl EventSink,
    path: String,
    banks: Vec<i64>,
) -> R<i64> {
    let target = backup_path(&path);
    sweep_setlists(state, sink, banks, move |backup, _unpopulated| {
        std::fs::write(&target, backup.to_json()).map_err(|e| {
            fretwire_core::Error::Backup(format!("writing {}: {e}", target.display()))
        })?;
        Ok(backup.presets.len() as i64)
    })
    .await
}

/// [`export_setlists`] with the file handed back instead of written: the JSON text plus the
/// count, for a frontend whose disk is elsewhere (serve mode offers it as a browser download).
/// Same sweep, same progress events, same cancel.
pub async fn export_setlists_inline(
    state: &AppState,
    sink: impl EventSink,
    banks: Vec<i64>,
) -> R<BackupFileDto> {
    sweep_setlists(state, sink, banks, |backup, unpopulated| {
        Ok(BackupFileDto {
            count: backup.presets.len() as i64,
            irs: 0,
            settings: 0,
            favorites: 0,
            user_defaults: 0,
            unpopulated,
            json: backup.to_json(),
        })
    })
    .await
}

// ---- whole-device backup and restore ----
//
// The export above is presets only. These carry the other two parts of what a wiped pedal needs
// back — the user IR store and the global settings — in the same file (format version 3), and
// restore all three. `Session::backup_device` / `Session::restore_device` do the work; the
// commands add the progress events, the cancel flag, and the two file conventions (a path on the
// serving machine, or the text across the seam).

/// Back up the device to `path`: every setlist in `banks`, plus the IRs and settings when asked.
/// **Reads only.** Progress as `backup-progress` events; `cancel_export` stops it, and the file
/// keeps what was read.
#[allow(clippy::too_many_arguments)] // one flag per part of the device; a struct here would be the same list
pub async fn backup_device(
    state: &AppState,
    sink: impl EventSink,
    path: String,
    banks: Vec<i64>,
    irs: bool,
    settings: bool,
    favorites: bool,
    user_defaults: bool,
) -> R<BackupSummaryDto> {
    let target = backup_path(&path);
    sweep_device(
        state,
        sink,
        banks,
        irs,
        settings,
        favorites,
        user_defaults,
        move |backup, unpopulated| {
            std::fs::write(&target, backup.to_json()).map_err(|e| {
                fretwire_core::Error::Backup(format!("writing {}: {e}", target.display()))
            })?;
            Ok(BackupSummaryDto {
                presets: backup.presets.len() as i64,
                irs: backup.irs.len() as i64,
                settings: backup.settings.len() as i64,
                favorites: backup.favorites.len() as i64,
                user_defaults: backup.user_defaults.len() as i64,
                unpopulated,
            })
        },
    )
    .await
}

/// [`backup_device`] with the file handed back as text (serve mode's download).
pub async fn backup_device_inline(
    state: &AppState,
    sink: impl EventSink,
    banks: Vec<i64>,
    irs: bool,
    settings: bool,
    favorites: bool,
    user_defaults: bool,
) -> R<BackupFileDto> {
    sweep_device(
        state,
        sink,
        banks,
        irs,
        settings,
        favorites,
        user_defaults,
        |backup, unpopulated| {
            Ok(BackupFileDto {
                count: backup.presets.len() as i64,
                irs: backup.irs.len() as i64,
                settings: backup.settings.len() as i64,
                favorites: backup.favorites.len() as i64,
                user_defaults: backup.user_defaults.len() as i64,
                unpopulated,
                json: backup.to_json(),
            })
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)] // one flag per part of the device; a struct here would be the same list
async fn sweep_device<T, F>(
    state: &AppState,
    sink: impl EventSink,
    banks: Vec<i64>,
    irs: bool,
    settings: bool,
    favorites: bool,
    user_defaults: bool,
    finish: F,
) -> R<T>
where
    T: Send + 'static,
    F: FnOnce(Backup, i64) -> fretwire_core::Result<T> + Send + 'static,
{
    let cancel = state.cancel_export.clone();
    cancel.store(false, Ordering::Relaxed);
    run(state, move |s| {
        // The file cannot say how many slots were left out of it, so count them off the progress.
        let mut unpopulated = 0i64;
        let backup = s.backup_device(&banks, irs, settings, favorites, user_defaults, |p| {
            if p.stage == "unpopulated" {
                unpopulated += 1;
            }
            sink.emit(progress_event(&p));
            !cancel.load(Ordering::Relaxed)
        })?;
        finish(backup, unpopulated)
    })
    .await
}

fn progress_event(p: &fretwire_core::ExportProgress) -> Event {
    Event::BackupProgress {
        done: p.done,
        total: p.total,
        stage: p.stage,
        bank: p.bank,
        setlist: p.setlist.to_string(),
        name: p.name.to_string(),
    }
}

/// What a backup file holds — device, counts per part — so the restore dialog can say what it is
/// about to write before anything is written. Pure file I/O.
pub async fn backup_info(path: String) -> R<BackupInfoDto> {
    tokio::task::spawn_blocking(move || {
        let target = backup_path(&path);
        let text = std::fs::read_to_string(&target)
            .map_err(|e| format!("reading {}: {e}", target.display()))?;
        let backup = Backup::from_json(&text).map_err(|e| e.to_string())?;
        Ok(BackupInfoDto::from(&backup))
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

/// [`backup_info`] for a file the frontend holds.
pub async fn backup_info_inline(json: String) -> R<BackupInfoDto> {
    tokio::task::spawn_blocking(move || {
        let backup = Backup::from_json(&json).map_err(|e| e.to_string())?;
        Ok(BackupInfoDto::from(&backup))
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

/// Restore a device backup from `path` — **overwrites flash**: every preset in the file into its
/// slot, every IR into its slot, every identified setting — each part only if asked. Items the
/// device already holds are left alone. Refuses a file from a different device model. Progress as
/// `backup-progress` events; `cancel_export` stops it after the current item.
pub async fn restore_device(
    state: &AppState,
    sink: impl EventSink,
    path: String,
    presets: bool,
    irs: bool,
    settings: bool,
) -> R<RestoreReportDto> {
    let target = backup_path(&path);
    let text = tokio::task::spawn_blocking(move || {
        std::fs::read_to_string(&target).map_err(|e| format!("reading {}: {e}", target.display()))
    })
    .await
    .map_err(|e| format!("task error: {e}"))??;
    restore_device_from(state, sink, text, presets, irs, settings).await
}

/// [`restore_device`] from a file the frontend holds.
pub async fn restore_device_inline(
    state: &AppState,
    sink: impl EventSink,
    json: String,
    presets: bool,
    irs: bool,
    settings: bool,
) -> R<RestoreReportDto> {
    restore_device_from(state, sink, json, presets, irs, settings).await
}

async fn restore_device_from(
    state: &AppState,
    sink: impl EventSink,
    json: String,
    presets: bool,
    irs: bool,
    settings: bool,
) -> R<RestoreReportDto> {
    use fretwire_core::backup::RestoreParts;
    let cancel = state.cancel_export.clone();
    cancel.store(false, Ordering::Relaxed);
    run(state, move |s| {
        let backup = Backup::from_json(&json)?;
        let parts = RestoreParts {
            presets,
            irs,
            settings,
        };
        // The GUI has no `force`: a file from another model is refused, and the CLI is where an
        // owner who knows better goes.
        let report = s.restore_device(&backup, parts, false, |p| {
            sink.emit(progress_event(&p));
            !cancel.load(Ordering::Relaxed)
        })?;
        Ok(RestoreReportDto::from(&report))
    })
    .await
}

/// The sweep behind both `export_setlists` variants: read `banks` off the device with progress
/// streamed to `sink`, then hand the [`Backup`] to `finish` — still on the blocking thread and
/// still under the session lock, so the file is complete before any other command can run.
async fn sweep_setlists<T, F>(
    state: &AppState,
    sink: impl EventSink,
    banks: Vec<i64>,
    finish: F,
) -> R<T>
where
    T: Send + 'static,
    F: FnOnce(Backup, i64) -> fretwire_core::Result<T> + Send + 'static,
{
    let cancel = state.cancel_export.clone();
    cancel.store(false, Ordering::Relaxed);
    run(state, move |s| {
        let mut unpopulated = 0i64;
        let backup = s.export_setlists(&banks, |p| {
            if p.stage == "unpopulated" {
                unpopulated += 1;
            }
            sink.emit(Event::BackupProgress {
                done: p.done,
                total: p.total,
                stage: p.stage,
                bank: p.bank,
                setlist: p.setlist.to_string(),
                name: p.name.to_string(),
            });
            !cancel.load(Ordering::Relaxed)
        })?;
        finish(backup, unpopulated)
    })
    .await
}

/// Call off an export sweep in flight. Takes effect at the next preset boundary; the file is still
/// written, holding everything read up to that point.
pub async fn cancel_export(state: &AppState) -> R<()> {
    state.cancel_export.store(true, Ordering::Relaxed);
    Ok(())
}

/// List a backup file's contents (indices + names) so the restore dialog can offer a picker.
/// Pure file I/O — works without a device.
pub async fn backup_show(path: String) -> R<Vec<PresetListItem>> {
    tokio::task::spawn_blocking(move || {
        let target = backup_path(&path);
        let text = std::fs::read_to_string(&target)
            .map_err(|e| format!("reading {}: {e}", target.display()))?;
        let backup = Backup::from_json(&text).map_err(|e| e.to_string())?;
        Ok(backup_entries(backup))
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

/// [`backup_show`] for a file the frontend already holds — `json` is the file's text. Parsing a
/// multi-megabyte export is real work, so it stays off the caller's thread like the file read.
pub async fn backup_show_inline(json: String) -> R<Vec<PresetListItem>> {
    tokio::task::spawn_blocking(move || {
        let backup = Backup::from_json(&json).map_err(|e| e.to_string())?;
        Ok(backup_entries(backup))
    })
    .await
    .map_err(|e| format!("task error: {e}"))?
}

fn backup_entries(backup: Backup) -> Vec<PresetListItem> {
    backup
        .presets
        .into_iter()
        .map(|p| PresetListItem {
            // An export file records no device banking, and the file may be from another unit,
            // so its entries stay on slot numbers.
            label: None,
            index: p.index,
            bank: p.bank,
            setlist: backup
                .setlists
                .iter()
                .find(|(b, _)| *b == p.bank)
                .map(|(_, n)| n.clone()),
            name: p.name,
        })
        .collect()
}

/// Restore one preset from a backup file into setlist `slot` — **overwrites the slot in flash**
/// (op-21 edit-buffer write + op-71 save). Clears the edit history (new editing context) and
/// returns the re-read preset.
///
/// `bank` and `index` pick the entry *in the file*; `to_bank` is the setlist it is written into,
/// and defaults to `bank`. They are separate because a single-setlist export restored while
/// browsing another setlist would otherwise land in the file's setlist, not the one picked
/// (issue #33).
pub async fn restore_preset(
    state: &AppState,
    path: String,
    index: i64,
    slot: i64,
    bank: i64,
    to_bank: Option<i64>,
) -> R<PresetDto> {
    let target = backup_path(&path);
    run(state, move |s| {
        let text = std::fs::read_to_string(&target).map_err(|e| {
            fretwire_core::Error::Backup(format!("reading {}: {e}", target.display()))
        })?;
        restore_from(s, &Backup::from_json(&text)?, index, slot, bank, to_bank)
    })
    .await
}

/// [`restore_preset`] from a file the frontend holds — `json` is the export file's text, sent
/// along with the choice (the daemon keeps no per-page file state).
pub async fn restore_preset_inline(
    state: &AppState,
    json: String,
    index: i64,
    slot: i64,
    bank: i64,
    to_bank: Option<i64>,
) -> R<PresetDto> {
    run(state, move |s| {
        restore_from(s, &Backup::from_json(&json)?, index, slot, bank, to_bank)
    })
    .await
}

/// Inspect conversion before the destination is chosen. Envelope and placement errors fail
/// before USB I/O; model and parameter validation happens before any device writes.
pub async fn hlx_preview(state: &AppState, json: String) -> R<HlxPreviewDto> {
    let source = fretwire_core::hlx::HlxPreset::parse(&json).map_err(|e| e.to_string())?;
    run(state, move |s| {
        let (preview_id, prepared) = s.preview_hlx(&source)?;
        Ok(HlxPreviewDto {
            preview_id,
            name: prepared.name.clone(),
            blocks: prepared.report.blocks,
            snapshots: prepared.report.snapshots,
            footswitches: prepared.report.footswitches,
            controllers: prepared.report.controllers,
            not_carried: prepared.report.not_carried.clone(),
        })
    })
    .await
}

/// Restore the previewed .hlx conversion into an explicitly chosen slot.
pub async fn restore_hlx(
    state: &AppState,
    preview_id: u32,
    bank: i64,
    slot: i64,
    allow_partial: bool,
) -> R<PresetDto> {
    fretwire_core::hlx::validate_destination(bank, slot).map_err(|e| e.to_string())?;
    run(state, move |s| {
        let p = s.restore_hlx_preview(preview_id, bank, slot, allow_partial)?;
        Ok(dto(s, &p))
    })
    .await
}

fn restore_from(
    s: &mut Session,
    backup: &Backup,
    index: i64,
    slot: i64,
    bank: i64,
    to_bank: Option<i64>,
) -> fretwire_core::Result<PresetDto> {
    let entry = backup.preset(bank, index).ok_or_else(|| {
        fretwire_core::Error::Backup(format!(
            "export file has no preset at bank {bank} slot {index}"
        ))
    })?;
    let to_bank = to_bank.unwrap_or(bank);
    check_cross_setlist_write(s, to_bank, "restore_preset")?;
    let p = s.restore_preset(&entry.raw, to_bank, slot, &entry.name)?;
    Ok(dto(s, &p))
}

/// Copy the currently-loaded preset into the app's paste buffer. Reads only. Returns the name, so
/// the UI can say what is on the clipboard.
pub async fn copy_preset(state: &AppState) -> R<String> {
    let clipboard = state.clipboard.clone();
    run(state, move |s| {
        let raw = s.read_preset_raw()?;
        let name = s
            .last_identity()
            .map(|i| i.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "preset".to_string());
        if let Ok(mut c) = clipboard.lock() {
            *c = Some(PresetClip {
                raw,
                name: name.clone(),
            });
        }
        Ok(name)
    })
    .await
}

/// Paste the copied preset over the currently-loaded one — **into the edit buffer, not flash**, the
/// same as every other structural edit. The user saves when they mean to, and undo steps back out
/// of it. Mirrors HX Edit's copy-preset / paste-onto-a-slot, which is otherwise a manual rebuild.
pub async fn paste_preset(state: &AppState) -> R<PresetDto> {
    let Some(PresetClip { raw, name }) = state.clipboard.lock().ok().and_then(|c| c.clone()) else {
        return Err("nothing copied yet — use Copy on a preset first".into());
    };
    mutate_edit(
        state,
        move |_| format!("Paste {name}"),
        move |s| {
            let ps = fretwire_core::fretwire_data::stream::PresetStream::parse(&raw)?;
            // A Floor preset carries two DSPs' worth of slots and a Stomp preset one, so pasting
            // across device models would write a shape the pedal cannot hold. Catch it here rather
            // than let op 21 find out.
            if let Ok(p) = s.catalog().load_preset(&raw)
                && s.device_matches_preset(&p) == Some(false)
            {
                return Err(fretwire_core::Error::Rejected(format!(
                    "that preset came from a {} — this is a {}",
                    p.device_model.as_deref().unwrap_or("different device"),
                    s.device().name,
                )));
            }
            s.write_preset(ps.to_blob())
        },
    )
    .await
}

/// Whether anything is on the paste buffer, and what it is called — so the UI can label/enable the
/// Paste button. No device needed.
pub fn clipboard_preset(state: &AppState) -> Option<String> {
    state
        .clipboard
        .lock()
        .ok()
        .and_then(|c| c.as_ref().map(|p| p.name.clone()))
}

/// Copy one block — its model, paired cab, bypass state and every parameter value. Reads only.
pub async fn copy_block(state: &AppState, slot: i64) -> R<String> {
    let clip = state.block_clipboard.clone();
    run(state, move |s| {
        let preset = s.read_preset()?;
        let b = preset.block(slot).ok_or_else(|| {
            fretwire_core::Error::Rejected(format!("slot {slot} has no block to copy"))
        })?;
        let model_index = b.model_index.ok_or_else(|| {
            fretwire_core::Error::Rejected(format!(
                "{} has no model reference to copy (it is a routing node, not a block)",
                b.model_name
            ))
        })?;
        let clipped = BlockClip {
            name: b.user_label.clone().unwrap_or_else(|| b.model_name.clone()),
            model_index,
            paired_index: b.paired_index.unwrap_or(-1),
            bypassed: b.bypassed.unwrap_or(false),
            params: b.params.iter().map(|p| (p.index as i64, p.value)).collect(),
            paired_params: b
                .paired_params
                .iter()
                .map(|p| (p.index as i64, p.value))
                .collect(),
        };
        let name = clipped.name.clone();
        if let Ok(mut c) = clip.lock() {
            *c = Some(clipped);
        }
        Ok(name)
    })
    .await
}

/// Paste the copied block into `slot`, replacing whatever is there.
///
/// Built from the **surgical** ops — one `swap_model` then one `set_value` per parameter — rather
/// than splicing the blob and doing an op-21 whole-preset write. Slower on the wire (a couple of
/// hundred ms) and worth it: op 21 is the operation every device lockup on record has come from,
/// and a convenience feature has no business going near it while that is unexplained.
pub async fn paste_block(state: &AppState, slot: i64) -> R<PresetDto> {
    let Some(clip) = state.block_clipboard.lock().ok().and_then(|c| c.clone()) else {
        return Err("no block copied yet — use Copy on a block first".into());
    };
    let label = clip.name.clone();
    mutate_edit(
        state,
        move |_| format!("Paste {label}"),
        move |s| {
            // The swap resets the block to the new model's defaults, so every value has to be
            // replayed afterwards — that ordering is not optional.
            s.swap_model(slot, clip.model_index, clip.paired_index)?;
            // …and the re-read is not optional either. `set_param` clamps to the param's declared
            // range, which it looks up in the *cached* preset, and the swap leaves that cache
            // describing the model that was there before. Without this, pasting a cab clamped its
            // Mic index 11 to 1 and its High Cut 20100 Hz to 1.0 — against the old block's ranges.
            s.read_preset()?;
            for (index, value) in clip.params {
                s.set_param_value(slot, false, index, value)?;
            }
            for (index, value) in clip.paired_params {
                s.set_param_value(slot, true, index, value)?;
            }
            s.set_enabled(slot, !clip.bypassed)
        },
    )
    .await
}

/// What is on the block paste buffer, if anything. No device needed.
pub fn clipboard_block(state: &AppState) -> Option<String> {
    state
        .block_clipboard
        .lock()
        .ok()
        .and_then(|c| c.as_ref().map(|b| b.name.clone()))
}

/// The split types available for the split node (Y / A-B / Crossover / Dynamic). Static catalog
/// data — no device needed.
pub fn split_types() -> Vec<SplitTypeDto> {
    fretwire_core::editor::SPLIT_TYPES
        .iter()
        .map(|(index, sym, label)| SplitTypeDto {
            index: *index,
            symbolic_id: sym.to_string(),
            label: label.to_string(),
        })
        .collect()
}

// ---- model picker (catalog, no device mutation) ----

pub async fn categories(state: &AppState) -> R<Vec<CategoryDto>> {
    // The colour is resolved inside the session closure because it needs the catalog; formatting it
    // as CSS hex is the UI's dialect, so that happens here rather than in `fretwire-core`.
    run(state, |s| {
        Ok(s.catalog()
            .categories()
            .into_iter()
            .map(|(id, name)| {
                (
                    id,
                    name.to_string(),
                    s.catalog().category_color(id).map(|c| format!("#{c:06x}")),
                )
            })
            .collect::<Vec<_>>())
    })
    .await
    .map(|v| {
        v.into_iter()
            .map(|(id, name, color)| CategoryDto { id, name, color })
            .collect()
    })
}

pub async fn models_in_category(
    state: &AppState,
    category: i64,
    variant: Option<String>,
) -> R<Vec<ModelChoiceDto>> {
    run(state, move |s| {
        Ok(s.catalog().models_in_category(category, variant.as_deref()))
    })
    .await
    .map(|v| v.iter().map(ModelChoiceDto::from).collect())
}

/// Which preset-numbering form the pedal's own screen is set to — `"flat"` (`000`-`127`) or
/// `"banked"` (`01A`-`32D`). **Reads only.**
///
/// Setting id 27, measured on a physical HX Stomp (see `docs/protocol.md`). `None` when the device
/// doesn't answer that id, which is the honest answer for any device we haven't checked: the UI
/// keeps its own preference rather than adopting a guess.
pub async fn device_numbering(state: &AppState) -> R<Option<String>> {
    run(state, |s| {
        Ok(s.read_setting(SETTING_PRESET_NUMBERING)?
            .and_then(|v| v.as_bool())
            .map(|flat| numbering_word(flat).to_string()))
    })
    .await
}

/// Setting id for the preset-numbering form. See `docs/protocol.md`.
const SETTING_PRESET_NUMBERING: i64 = 27;

/// The two words [`device_numbering`] can return. The UI matches on these exactly and ignores
/// anything else, so a typo here would silently do nothing rather than fail — hence the test.
fn numbering_word(flat: bool) -> &'static str {
    if flat { "flat" } else { "banked" }
}

// ---- device settings (globals) ----
//
// These are **not** preset edits: they change the pedal itself, take effect immediately and have no
// edit-buffer stage, so none of them go on the undo timeline and none return a `PresetDto`. The
// same shape as the IR commands, for the same reason.

/// The device's global settings. **Reads only.**
///
/// `all = false` reads just the identified ids — 27 reads, instant. `all = true` sweeps the whole
/// answering space (nothing above 226 responds on an HX Stomp) and includes the unidentified ids as
/// `kind: "raw"`, which is what makes the panel usable for mapping the rest.
pub async fn settings_read(state: &AppState, all: bool) -> R<Vec<SettingDto>> {
    use fretwire_core::fretwire_protocol::settings;
    run(state, move |s| {
        // The connected pedal's table: the same id means different things on a Floor and a Stomp.
        let table = settings::table_for(s.device().pid);
        let found = if all {
            s.scan_settings(0..=settings::SCAN_MAX_ID)
        } else {
            // Ask for exactly the ids we can name, rather than sweeping and filtering: an
            // unimplemented id on some other device is then simply absent, not an error.
            s.scan_settings(table.settings.iter().map(|d| d.id))
        };
        let mut rows: Vec<SettingDto> = found
            .iter()
            .map(|(id, v)| SettingDto::new_in(table, *id, v).for_device(s.device()))
            .collect();
        // The panel renders each group in the order the rows arrive, so this is where the pedal's
        // own menu order gets applied — sections first, then position within the section.
        // `settings::SETTINGS` stays in id order for the sake of reading it; an id nobody has
        // placed in a menu keeps its numeric position, after the placed ones, and an unidentified
        // one lands after every named section.
        rows.sort_by_key(|r| (table.group_rank(&r.group), table.menu_rank(r.id), r.id));
        Ok(rows)
    })
    .await
}

/// Write one global setting and return it as the device reports it back.
///
/// Refuses any id we have not identified — see `settings::is_writable`. The value is sent in
/// whatever type the device already holds (`Session::set_setting_num` reads it first), because a
/// type mismatch is refused with `-3`.
pub async fn settings_write(state: &AppState, id: i64, value: f64) -> R<SettingDto> {
    use fretwire_core::fretwire_protocol::settings;
    if !settings::STOMP.is_writable(id) && !settings::FLOOR.is_writable(id) {
        // Not a device error — a deliberate refusal, so it reads as one.
        return Err(format!(
            "setting {id} is not one fretwire has identified, so it will not be written. \
             Change it on the pedal and use `fretwire settings-diff` to name it first."
        ));
    }
    run(state, move |s| {
        // Identified for *this* pedal: an id named only on another family means something else
        // here, or nothing.
        let table = settings::table_for(s.device().pid);
        if !table.is_writable(id) {
            return Err(fretwire_core::Error::from(
                fretwire_core::fretwire_data::Error::Stream(format!(
                    "setting {id} is not one fretwire has identified on a {}, so it will not be \
                     written",
                    s.device().name
                )),
            ));
        }
        let after = s.set_setting_num(id, value)?.ok_or_else(|| {
            fretwire_core::Error::from(fretwire_core::fretwire_data::Error::Stream(format!(
                "setting {id} accepted the write but reports no value back"
            )))
        })?;
        Ok(SettingDto::new_in(table, id, &after).for_device(s.device()))
    })
    .await
}

// ---- user IR slots ----
//
// These do not touch the preset, so unlike every other mutating command here they return an IR
// listing rather than a `PresetDto`, and none of them go on the undo timeline: an IR write is a
// flash write with no edit-buffer stage to roll back.

/// The device's IR directory — the populated slots, in one request. **Reads only.**
pub async fn ir_list(state: &AppState) -> R<Vec<IrSlotDto>> {
    run(state, |s| {
        Ok(s.ir_directory()?.iter().map(IrSlotDto::from).collect())
    })
    .await
}

/// Every slot including the empty ones, one select each. Slower; for the "show empty slots" view.
pub async fn ir_scan(state: &AppState) -> R<Vec<IrSlotDto>> {
    run(state, |s| {
        Ok(s.ir_scan()?.iter().map(IrSlotDto::from).collect())
    })
    .await
}

/// Write slot `slot` out to `path` as a 32-bit float, 48 kHz mono WAV. **Reads the device only.**
pub async fn ir_export(state: &AppState, slot: i64, path: String) -> R<String> {
    run(state, move |s| {
        let (name, wav) = ir_wav(s, slot)?;
        std::fs::write(&path, wav).map_err(fretwire_core::fretwire_data::Error::Io)?;
        Ok(name)
    })
    .await
}

/// [`ir_export`] with the WAV handed back (base64) instead of written — an IR is a few KB, so the
/// file travels comfortably inside the reply for a frontend that will save it itself.
pub async fn ir_export_inline(state: &AppState, slot: i64) -> R<IrFileDto> {
    run(state, move |s| {
        let (name, wav) = ir_wav(s, slot)?;
        Ok(IrFileDto {
            name,
            wav_base64: BASE64.encode(wav),
        })
    })
    .await
}

/// Read slot `slot` and render it as a WAV file: `(stored name, file bytes)`.
fn ir_wav(s: &mut Session, slot: i64) -> fretwire_core::Result<(String, Vec<u8>)> {
    let Some((info, blob)) = s.ir_export(slot)? else {
        return Err(fretwire_core::fretwire_data::Error::Stream(format!(
            "IR slot {slot} is empty"
        ))
        .into());
    };
    Ok((info.name, fretwire_core::fretwire_data::ir::to_wav(&blob)))
}

/// Upload the WAV at `path` into slot `slot`. **Writes device flash.**
///
/// The sample rate is not converted, so a file that is not 48 kHz is refused unless `force` — it
/// would play short and bright. The frontend confirms an occupied slot before setting `overwrite`.
pub async fn ir_upload(
    state: &AppState,
    slot: i64,
    path: String,
    name: Option<String>,
    overwrite: bool,
    force: bool,
) -> R<Vec<IrSlotDto>> {
    run(state, move |s| {
        let bytes = std::fs::read(&path).map_err(fretwire_core::fretwire_data::Error::Io)?;
        let name = name.unwrap_or_else(|| {
            std::path::Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        ir_write(s, slot, &bytes, &path, &name, overwrite, force)
    })
    .await
}

/// [`ir_upload`] with the WAV's bytes inline (base64) instead of a path. `name` is required: with
/// no path there is nothing to derive one from, and the device stores a name with every slot.
pub async fn ir_upload_inline(
    state: &AppState,
    slot: i64,
    wav_base64: String,
    name: String,
    overwrite: bool,
    force: bool,
) -> R<Vec<IrSlotDto>> {
    // Decoded before touching the session, so a garbled payload fails without a device.
    let bytes = BASE64
        .decode(wav_base64)
        .map_err(|e| format!("wav_base64: {e}"))?;
    run(state, move |s| {
        ir_write(s, slot, &bytes, &name, &name, overwrite, force)
    })
    .await
}

/// Parse a WAV, check its rate, write it to `slot`, and return the fresh directory. `label` names
/// the file in errors (its path, or its name when there is no path).
fn ir_write(
    s: &mut Session,
    slot: i64,
    bytes: &[u8],
    label: &str,
    name: &str,
    overwrite: bool,
    force: bool,
) -> fretwire_core::Result<Vec<IrSlotDto>> {
    let (blob, rate) = fretwire_core::fretwire_data::ir::from_wav(bytes)
        .map_err(|e| fretwire_core::fretwire_data::Error::Stream(format!("{label}: {e}")))?;
    if rate != fretwire_core::fretwire_data::ir::IR_SAMPLE_RATE && !force {
        return Err(fretwire_core::fretwire_data::Error::Stream(format!(
            "that file is {rate} Hz and the device runs at {} Hz. Nothing here resamples, so \
             it would play short and bright — convert it first",
            fretwire_core::fretwire_data::ir::IR_SAMPLE_RATE
        ))
        .into());
    }
    s.ir_upload(slot, name, &blob, overwrite)?;
    Ok(s.ir_directory()?.iter().map(IrSlotDto::from).collect())
}

/// Empty a slot. **Writes device flash**, and there is no undo.
pub async fn ir_delete(state: &AppState, slot: i64) -> R<Vec<IrSlotDto>> {
    run(state, move |s| {
        s.ir_delete(slot)?;
        Ok(s.ir_directory()?.iter().map(IrSlotDto::from).collect())
    })
    .await
}

/// Rename the IR in a slot. **Writes device flash** — the name only.
pub async fn ir_rename(state: &AppState, slot: i64, name: String) -> R<Vec<IrSlotDto>> {
    run(state, move |s| {
        s.ir_rename(slot, &name)?;
        Ok(s.ir_directory()?.iter().map(IrSlotDto::from).collect())
    })
    .await
}

#[cfg(test)]
mod numbering_tests {
    use super::numbering_word;

    /// Pinned against `ui/src/lib/numbering.svelte.js`, which compares against these two literals,
    /// and against the mock backend's `device_numbering` (checked in `ui/tests/ir-mock.mjs`).
    #[test]
    fn the_words_the_ui_matches_on() {
        assert_eq!(numbering_word(true), "flat");
        assert_eq!(numbering_word(false), "banked");
    }
}
