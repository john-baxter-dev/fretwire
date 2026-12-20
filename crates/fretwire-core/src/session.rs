//! Live device session over [`fretwire_usb::Transport`].
//!
//! Composes the transport (`fretwire-usb`), the wire types (`fretwire-protocol`), and the editor model
//! ([`crate::editor`]) into a connect → read-preset → edit loop.
//!
//! **Maturity:** the transport and frame building are solid and tested offline; the exact *live
//! sequence* (which channels to open, the per-channel `arg` stream offset, whether the device
//! ACKs each edit) is reconstructed from captures and **needs first-contact tuning on Linux** —
//! those spots are marked `LIVE:`. The design keeps raw frame access ([`Session::request`]) so the
//! sequence can be probed interactively before the convenience methods are trusted.
//!
//! **Per-DSP routing.** The grid/routing methods here (`add_block_at`, `place_block`,
//! `insert_block`, `reorder_block`, `set_node_pos`, …) plan moves within **one** DSP's 20-slot
//! array. They work in **global wire-slot space** (`dsp * 20 + index`, see
//! [`fretwire_data::stream::DSP_SLOT_STRIDE`]): each derives the target DSP from its slot argument,
//! reads that DSP's blocks/grid (`dsp_blocks(dsp)` / `dsp_grid(dsp)` via `Block::wire_slot()`), and
//! the `plan_*` helpers below operate on those wire slots directly. A move that spans two DSPs is
//! rejected — the UI can't express one, and the device's surgical ops address a single grid. Reading
//! and per-block edits were already DSP-agnostic; this makes the planning layer so too.

use crate::editor::{Catalog, EditorBlock, EditorPreset};
use crate::hlx::{PreparedHlx, Recovery};
use fretwire_data::stream::{ParamValue, PresetListEntry};
use fretwire_protocol::{EditValue, Frame, Tlv, channel, cmd, edit, op};
use fretwire_usb::Transport;
use std::collections::HashMap;

/// A connected device session.
pub struct Session {
    transport: Transport,
    catalog: Catalog,
    /// The latest .hlx conversion preview, scoped to this connection.
    pub(crate) hlx_preview: Option<(u32, PreparedHlx)>,
    /// Recovery keeps its address until a strict read confirms it, even if other reads run first.
    pub(crate) hlx_recovery: Option<Recovery>,
    /// Next sequence counter per host channel id (frames on a channel increment it).
    seq: HashMap<u16, u8>,
    /// Running stream byte-offset (frame `arg`) per host channel id.
    arg: HashMap<u16, u32>,
    /// Running edit transaction counter (envelope key 102).
    txn: u16,
    /// Set once the channels have been closed, so [`Drop`] doesn't double-close.
    closed: bool,
    /// Latched when a heartbeat send times out — the device has stopped draining its OUT endpoint
    /// and will not resume without a power cycle. See [`Session::device_lost`].
    device_lost: bool,
    /// The last reassembled preset read-stream — every read refreshes it, so edit-history snapshots
    /// cost no extra USB round-trip.
    last_raw: Option<Vec<u8>>,
    /// Edit history: a timeline of labeled preset-blob states, oldest first. Entry 0 is the loaded
    /// state; each later entry is the state *after* the edit its label names.
    history: Vec<HistoryEntry>,
    /// Index into `history` of the state currently in the edit buffer. Undo/redo move it; jumping
    /// to any entry writes that blob back (op 21). An edit truncates everything after the cursor.
    cursor: usize,
    /// Label of an edit in flight (set by [`Self::edit_begin`], consumed by [`Self::edit_commit`]).
    pending: Option<String>,
    /// History cursor whose state matches what's saved in flash — `Some(0)` on load (the buffer IS
    /// the flash copy), moved by [`Self::save_preset`], `None` when the saved state fell off the
    /// timeline (truncated redo branch / history cap). Drives [`Self::dirty`].
    saved_cursor: Option<usize>,
    /// The device's own identity as of the last [`Self::read_preset`] — see [`Self::last_identity`].
    last_info: Option<fretwire_data::stream::PresetInfo>,
    /// `(bank, index)` we last asked the device to load via [`Self::goto_preset`], pending
    /// confirmation. Consumed by the next [`Self::read_preset`], which re-reads until the identity
    /// catches up to it. See `read_preset_inner`'s staleness check for why asking twice isn't enough.
    expect_identity: Option<(i64, i64)>,
    /// Set while deliberately probing an id space, where a refusal is the *answer* rather than a
    /// fault. It only lowers the rejection log from `warn` to `debug` — the caller still gets the
    /// same `Err`. Without it a settings sweep emits 95 warnings on an HX Stomp for working exactly
    /// as intended, which trains the reader to ignore the line that matters.
    probing: bool,
    /// The device's favorites, once read (`refresh_favorites`); `None` until then. Read at
    /// connect by the command layer, so the chain's star and the picker's Favorites category
    /// have them without a round trip per preset.
    favorites: Option<Vec<Favorite>>,
    /// Set while a device backup holds one op-255 transfer session open around everything it
    /// reads, as HX Edit's does — see [`Self::in_transfer_session`]. The readers that open their
    /// own session or browse prologue run inside it instead, since their op 254 would close it.
    in_transfer: bool,
}

/// One state on the edit-history timeline: the op-21-writable preset blob plus the label of the
/// edit that produced it.
struct HistoryEntry {
    label: String,
    blob: Vec<u8>,
}

/// Edit-history length cap — blobs are ~3 KB, so this bounds history at ~150 KB.
const MAX_HISTORY: usize = 50;

/// Wall-clock ceiling on one preset read (see `read_preset_inner`).
///
/// A healthy read of a full Helix Floor preset takes ~20 ms end to end. This is three orders of
/// magnitude of headroom, so it can only fire on a device that has genuinely stopped answering —
/// which is the point: without it, a wedged-but-still-enumerated pedal costs ~36 chunks × the
/// bulk-IN timeout before we notice, and `read_preset` retries three times on top of that.
const READ_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

/// Read the op (key 100) and transaction (key 102) back out of an edit body we're about to send, so
/// a log line can say which command a reply belongs to. `None` for either field when the body isn't
/// one of the `edit::` builders' maps — the caller degrades to a less specific message.
fn edit_op_txn(body: &[u8]) -> (Option<i64>, Option<u16>) {
    use fretwire_data::stream::{locate_root_where, map_get};
    let Some(root) = locate_root_where(body, 4, |v| map_get(v, edit::K_TXN).is_some()) else {
        return (None, None);
    };
    (
        map_get(&root.value, edit::K_OP).and_then(|v| v.as_i64()),
        map_get(&root.value, edit::K_TXN)
            .and_then(|v| v.as_u64())
            .map(|t| t as u16),
    )
}

/// Render an edit body's **target map** (key 101) as a compact `{98:4, 24:390}` line, for the log
/// entry that reports a refusal.
///
/// A refusal that says only the op number and the device's code cannot be diagnosed at all. A Floor
/// log on 2026-08-02 caught op 40 refused with `-306` and there was no way to learn what it had been
/// asked to swap to — three plausible reconstructions all completed fine on a Stomp. What was sent
/// has to be in the same line as what came back.
fn edit_target_str(body: &[u8]) -> String {
    use fretwire_data::rmpv::Value;
    use fretwire_data::stream::{locate_root_where, map_get};
    fn render(v: &Value) -> String {
        match v {
            Value::Map(m) => {
                let inner: Vec<String> = m
                    .iter()
                    .map(|(k, val)| format!("{k}:{}", render(val)))
                    .collect();
                format!("{{{}}}", inner.join(", "))
            }
            other => format!("{other}"),
        }
    }
    locate_root_where(body, 4, |v| map_get(v, edit::K_TXN).is_some())
        .and_then(|root| map_get(&root.value, edit::K_TARGET).map(render))
        .unwrap_or_else(|| "?".to_string())
}

/// Human name for an edit op id, for error messages the GUI shows verbatim. Unknown ids get a bare
/// "edit" — the numeric op rides alongside it at the call site.
fn op_name(op: i64) -> &'static str {
    match op {
        edit::OP_SET_VALUE => "parameter change",
        edit::OP_BYPASS => "bypass toggle",
        edit::OP_SELECT => "preset change",
        edit::OP_SAVE_PRESET => "save",
        edit::OP_RENAME_PRESET => "rename",
        edit::OP_RENAME_SNAPSHOT => "snapshot rename",
        edit::OP_SWITCH_SNAPSHOT => "snapshot change",
        edit::OP_SWAP_MODEL => "model swap",
        edit::OP_ADD_BLOCK => "block add",
        edit::OP_DELETE_BLOCK => "block delete",
        edit::OP_MOVE_BLOCK => "block move",
        edit::OP_WRITE_PRESET => "preset write",
        edit::OP_SETTING => "setting change",
        _ => "edit",
    }
}

/// A plain-language gloss for the refusal codes we have pinned down, appended in parentheses after
/// the raw number (which stays, so a log still identifies the case).
///
/// `-306` on op 40 is **not enough DSP** [solid — 2026-08-02, HX Stomp]. The same swap (slot 7 →
/// `HD2_DelayCosmosEchoStereo`) is refused with the preset at 71.8 raw and accepted at 58.8,
/// nothing else changed; a ladder of targets brackets the ceiling to [74.9, 75.3) raw. Those are
/// raw block-sum figures — what the editor *shows* is scaled so that ceiling reads 100%
/// (`editor::dsp_percent`), which is why the gloss names no number at all. See `docs/protocol.md`.
///
/// The code itself stays in the message even though it means nothing to a user: it is what the
/// device actually replied, and it is the string that makes a pasted log searchable. The GUI's own
/// affordances (the greyed picker entry and its tooltip) explain the situation without it.
///
/// `-3` is the parameter write the block would not take — see the wire-type and key-29 addressing
/// sections of the same doc.
fn reject_hint(op: Option<i64>, code: i64) -> String {
    let hint = match (op, code) {
        (Some(edit::OP_SWAP_MODEL), -306) => Some(
            "not enough DSP for that model — remove or simplify a block on the same DSP to make \
             room",
        ),
        (_, -3) => Some(
            "the block would not take that write — wrong value type for the parameter, or no \
             parameter at that index",
        ),
        _ => None,
    };
    hint.map_or_else(String::new, |h| format!(" ({h})"))
}

/// A setlist's name from the device table, falling back to the generic label for a bank the table
/// doesn't name — a device whose setlists we haven't confirmed (the XL) reports one unnamed list.
/// Whether two raw preset streams hold the same document — what an op-21 write would send —
/// ignoring the envelope around it. See `Session::restore_device`.
fn same_document(a: &[u8], b: &[u8]) -> bool {
    use fretwire_data::stream::PresetStream;
    match (PresetStream::parse(a), PresetStream::parse(b)) {
        (Ok(a), Ok(b)) => a.to_blob() == b.to_blob(),
        _ => false,
    }
}

fn setlist_name(names: &'static [&'static str], bank: i64) -> &'static str {
    usize::try_from(bank)
        .ok()
        .and_then(|b| names.get(b))
        .copied()
        .unwrap_or("Presets")
}

/// A favorite as the device lists it (op 112) with its record decoded (op 113): the block's
/// values in `Helix.sym` order — the first `sym_values` of them address parameters by index, any
/// after that are switches the sym list omits — and the paired cab's, when there is one.
#[derive(Debug, Clone, PartialEq)]
pub struct Favorite {
    pub index: i64,
    pub name: String,
    /// `Helix.sym` index of the block's model.
    pub model: i64,
    /// `Helix.sym` index of the paired cab, for an amp favorite.
    pub paired_cab: Option<i64>,
    pub values: Vec<ParamValue>,
    /// How many of `values` the sym list names (the record's `3`); the rest are not addressable
    /// by op 30 and are not compared.
    pub sym_values: usize,
    pub paired_values: Vec<ParamValue>,
}

/// The value list under a favorite record's `20.<key>` (`11` the block, `12` the paired cab):
/// `{2: count, 3: sym-listed count, 4: [values]}` → the values and the sym-listed count.
fn favorite_values(
    record: &fretwire_data::rmpv::Value,
    key: i64,
) -> Option<(Vec<ParamValue>, usize)> {
    use fretwire_data::rmpv::Value;
    use fretwire_data::stream::map_get;
    let list = map_get(map_get(record, 20)?, key)?;
    let sym = map_get(list, 3).and_then(Value::as_u64).unwrap_or(0) as usize;
    let Some(Value::Array(vals)) = map_get(list, 4) else {
        return None;
    };
    let values = vals
        .iter()
        .map(|v| match v {
            Value::Boolean(b) => ParamValue::Bool(*b),
            Value::Integer(n) => ParamValue::Int(n.as_i64().unwrap_or(0)),
            Value::F32(f) => ParamValue::Float(*f),
            Value::F64(f) => ParamValue::Float(*f as f32),
            _ => ParamValue::Float(0.0),
        })
        .collect();
    Some((values, sym))
}

fn param_as_f32(v: &ParamValue) -> f32 {
    match v {
        ParamValue::Float(f) => *f,
        ParamValue::Int(n) => *n as f32,
        ParamValue::Bool(b) => f32::from(u8::from(*b)),
    }
}

/// Whether the block's parameters hold `want`, value for value by index. A parameter the block
/// does not list is not a mismatch; a listed one that differs is.
fn values_match(want: &[ParamValue], have: &[crate::EditorParam]) -> bool {
    want.iter().enumerate().all(|(i, w)| {
        have.iter()
            .find(|p| p.index == i)
            .is_none_or(|p| (param_as_f32(&p.value) - param_as_f32(w)).abs() <= 1e-4)
    })
}

/// One setlist's listing — `(bank, [(slot, name)])` — as `Session::list_setlists` reads them.
type SetlistListing = (i64, Vec<(u16, String)>);

/// One step of an [`Session::export_setlists`] sweep, as the caller sees it.
///
/// A struct rather than positional arguments because the sweep can now span setlists: `done`/`total`
/// count the **whole job**, and `bank`/`setlist` say which list this preset came from, so a progress
/// bar reads continuously across all eight of a Floor's rather than restarting eight times.
#[derive(Debug, Clone, Copy)]
pub struct ExportProgress<'a> {
    /// Items read (or written) so far, including this one.
    pub done: usize,
    /// Items in the whole job — every preset across every setlist requested, plus each IR and
    /// one tick for the settings when the sweep covers those.
    pub total: usize,
    /// Which part of the device this item belongs to: `"presets"`, `"irs"`, `"settings"`,
    /// `"favorites"` or `"user_defaults"` — or `"unpopulated"`, a preset slot the device holds
    /// nothing in, counted in `done` and left out of the file (see [`Session::export_listed`]).
    pub stage: &'static str,
    /// The setlist this preset came from.
    pub bank: i64,
    /// That setlist's name, as the device reports it (`"Presets"` when the device has just one).
    pub setlist: &'a str,
    /// This preset's name.
    pub name: &'a str,
}

/// Does the identity the device reported (`got`) confirm the one we asked [`Session::goto_preset`]
/// for (`want`)?
///
/// `want == None` means nothing is pending — any identity is fine, including none. Otherwise the
/// bank **and** the index must both match: after a preset change the device can serve the new
/// preset's stream while still reporting the old identity, and either field alone can be the one
/// that lags. See the call site in [`Session::read_preset`] for the log this came from.
fn identity_confirms(
    want: Option<(i64, i64)>,
    got: Option<&fretwire_data::stream::PresetInfo>,
) -> bool {
    match want {
        None => true,
        Some((bank, index)) => got.is_some_and(|g| (g.bank, g.index) == (bank, index)),
    }
}

/// What to tell a user whose preset write stalled. Kept beside the IR one so the two read as a
/// pair — the important difference is that a stalled preset write is recoverable by reloading,
/// because it never reached flash.
const RECOVER_PRESET: &str = "Reload the preset — the edit buffer holds a half-written one. \
                              Nothing was saved to flash.";

/// What to tell a user whose IR upload stalled. Unlike a preset write this one *is* a flash write,
/// so the slot itself may be half-written; re-uploading is what fixes it.
const RECOVER_IR: &str = "The IR slot may be half-written — upload it again once the pedal is \
                          responding. No other slot is affected.";

impl Session {
    /// Open the device, claim the interface, and run the session handshake.
    ///
    /// A previous session can leave stale state on the device so the first handshake reply never
    /// comes; releasing the interface resets it. So we retry: on a handshake failure we drop the
    /// transport (releasing the interface) and re-open, which clears the stale state.
    pub fn connect() -> crate::Result<Session> {
        const ATTEMPTS: u32 = 3;
        let mut last_err = None;
        for attempt in 1..=ATTEMPTS {
            let transport = Transport::open()?;
            // Which reference data to read the device's presets against. A block's model is an
            // index into *its own* device symbol table, so a POD Go decoded against HX data comes
            // out as the wrong model in every slot. The connected device's PID already names its
            // family, so ask it rather than defaulting to HX. [issue #15]
            let catalog = match transport.device().model_code {
                Some(code) => Catalog::load_for_model(code)?,
                None => Catalog::load()?,
            };
            let mut s = Session {
                transport,
                catalog,
                hlx_preview: None,
                hlx_recovery: None,
                seq: HashMap::new(),
                arg: HashMap::new(),
                txn: 0,
                closed: false,
                probing: false,
                favorites: None,
                in_transfer: false,
                device_lost: false,
                last_raw: None,
                history: Vec::new(),
                cursor: 0,
                pending: None,
                saved_cursor: Some(0),
                last_info: None,
                expect_identity: None,
            };
            // Clear any frames a previous session left on the wire so the handshake starts aligned.
            s.transport
                .drain_wire(std::time::Duration::from_millis(120), 64);
            match s.handshake() {
                Ok(()) => return Ok(s),
                // A *write* timeout means the pedal never took the bytes. Releasing and retrying
                // cannot fix a stalled OUT endpoint — it only spends another ~6 s of the user's time
                // per attempt — so stop and say what actually clears it.
                Err(crate::Error::Usb(fretwire_usb::Error::WriteTimeout)) => {
                    tracing::error!(
                        attempt,
                        "the pedal is not accepting data — it needs a power cycle"
                    );
                    drop(s);
                    return Err(fretwire_usb::Error::WriteTimeout.into());
                }
                Err(e) => {
                    tracing::warn!(
                        attempt,
                        "handshake failed ({e}); releasing interface and retrying"
                    );
                    last_err = Some(e);
                    drop(s); // release the interface — resets the device's stale session state
                }
            }
        }
        Err(last_err.expect("loop runs at least once"))
    }

    /// The catalog (model table + device param orders) used to interpret presets.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The connected device — its DSP and snapshot counts, model code and support status. Note
    /// this is what the *USB PID* says; a preset's own `device_model` is the device's own claim,
    /// and [`Self::device_matches_preset`] compares the two.
    pub fn device(&self) -> &'static fretwire_protocol::Device {
        self.transport.device()
    }

    /// Whether the connected device's model code matches the one stamped into `preset`. `None`
    /// when either side is unknown (an untested device, or a preset with no model code) — that is
    /// not a mismatch, just an unanswerable question.
    pub fn device_matches_preset(&self, preset: &EditorPreset) -> Option<bool> {
        let expected = self.device().model_code?;
        let actual = preset.device_model.as_deref()?;
        Some(expected == actual)
    }

    fn next_seq(&mut self, src: u16) -> u8 {
        let e = self.seq.entry(src).or_insert(0);
        let v = *e;
        *e = e.wrapping_add(1);
        v
    }

    /// The current stream offset (`arg`) to stamp on the next frame for channel `src`.
    fn cur_arg(&mut self, src: u16) -> u32 {
        *self.arg.entry(src).or_insert(0)
    }

    /// Advance a channel's stream offset by `delta` bytes (post-chunk, by the payload received).
    fn advance_arg(&mut self, src: u16, delta: u32) {
        let e = self.arg.entry(src).or_insert(0);
        *e = e.wrapping_add(delta);
    }

    fn bump_txn(&mut self) -> u16 {
        self.txn = self.txn.wrapping_add(1);
        self.txn
    }

    /// Send one frame on `chan` and return its matched reply, maintaining the channel's running
    /// `arg` offset: the frame is stamped with the current offset, then the offset is advanced by
    /// the reply's body length (the rule observed across the connect capture).
    fn channel_request(
        &mut self,
        chan: (u16, u16),
        cmd: u8,
        body: Vec<u8>,
    ) -> crate::Result<Frame> {
        let (src, dst) = chan;
        let seq = self.next_seq(src);
        let arg = self.cur_arg(src);
        let reply = self
            .transport
            .request(&Frame::new(src, dst, seq, cmd, arg, body))?;
        self.advance_arg(src, reply.body.len() as u32);
        Ok(reply)
    }

    /// Same as [`Self::channel_request`] on the edit channel.
    fn edit_request(&mut self, cmd: u8, body: Vec<u8>) -> crate::Result<Frame> {
        self.channel_request(channel::EDIT, cmd, body)
    }

    /// An edit-channel request whose reply is correlated by the **transaction id** echoed in the
    /// reply body (msgpack key 102), not just "next non-keepalive frame on the channel". The device
    /// interleaves state-push/keepalive frames; without this a stray frame can be mistaken for the
    /// reply — e.g. as a preset stream's chunk #0, yielding a stream with no envelope (key 104).
    /// `txn` is the counter embedded in `body`. Maintains the channel's `arg` offset like
    /// [`Self::channel_request`].
    fn edit_request_txn(&mut self, cmd: u8, body: Vec<u8>, txn: u16) -> crate::Result<Frame> {
        self.channel_request_txn(channel::EDIT, cmd, body, txn)
    }

    /// Like [`Self::edit_request_txn`] but on an arbitrary channel — correlates the reply by the
    /// transaction id (msgpack key 102) echoed in the reply body, skipping interleaved
    /// keepalive/state-push frames. Used for the primary-channel rename.
    fn channel_request_txn(
        &mut self,
        chan: (u16, u16),
        cmd: u8,
        body: Vec<u8>,
        txn: u16,
    ) -> crate::Result<Frame> {
        let (src, dst) = chan;
        let seq = self.next_seq(src);
        let arg = self.cur_arg(src);
        let frame = Frame::new(src, dst, seq, cmd, arg, body);
        let reply =
            self.transport
                .request_matching(&frame, std::time::Duration::from_secs(3), |f| {
                    reply_txn(&f.body) == Some(txn)
                })?;
        self.advance_arg(src, reply.body.len() as u32);
        Ok(reply)
    }

    /// Run the device handshake reconstructed byte-exact from `startup.pcapng`: it brings up all
    /// three channels (primary/edit/status), and the identity replies carry the model string.
    /// Returns the device model code (e.g. `"P33"`) if seen in a reply.
    ///
    /// LIVE: the capture grouped vs interleaved channels and repeated some opens; if a reply stalls,
    /// compare the `RUST_LOG=trace` frames against `tools/dump-control.ps1 startup.pcapng`.
    /// `fretwire_protocol::session::primary_handshake()` (the HX Stomp XL sequence) is an alternative.
    pub fn handshake(&mut self) -> crate::Result<()> {
        let mut model: Option<String> = None;
        // The identity reply embeds the connected device's model code as ASCII (e.g. "P33"/"P33Main"
        // on the Stomp, "P21…" on the Floor). Key off the code we opened the device with rather than
        // a hard-coded "P33", or every non-Stomp connect logs a spurious "no model string seen".
        let want = self.device().model_code;
        for (i, f) in fretwire_protocol::session::device_handshake()
            .into_iter()
            .enumerate()
        {
            let reply = self.transport.request(&f)?;
            if model.is_none()
                && let Some(s) = ascii_run(&reply.body)
            {
                let hit = match want {
                    Some(code) => s.starts_with(code),
                    // Untested device with no known code: accept any "P##"-style identity.
                    None => {
                        s.starts_with('P')
                            && s.len() >= 3
                            && s[1..3].bytes().all(|b| b.is_ascii_digit())
                    }
                };
                if hit {
                    model = Some(s);
                }
            }
            tracing::debug!(
                packet = i + 1,
                src = f.src,
                cmd = reply.cmd,
                body = reply.body.len(),
                bytes = format_args!("{:02x?}", reply.body),
                "handshake reply"
            );
        }
        // After bring-up, continue each channel's seq counter past the handshake frames.
        self.seq.insert(channel::PRIMARY.0, 5);
        self.seq.insert(channel::EDIT.0, 4);
        self.seq.insert(channel::STATUS.0, 4);
        // Seed each channel's running `arg` offset to where the handshake left it — the channel's
        // last sent arg (its `device_handshake` chunk_arg), which the next frame continues from.
        // (The edit read-open and the primary browse-open both ride these.) LIVE: re-tune if the
        // trace shows the device rejecting a base.
        self.arg.insert(channel::PRIMARY.0, 0x1020);
        self.arg.insert(channel::EDIT.0, 0x1009);
        self.arg.insert(channel::STATUS.0, 0x1009);
        match model {
            Some(m) => tracing::info!("handshake OK — device reports {m:?}"),
            None => tracing::warn!("handshake completed but no model string seen — verify replies"),
        }
        Ok(())
    }

    /// Send one raw frame and read one reply — the escape hatch for probing the live sequence.
    pub fn request(&mut self, frame: &Frame) -> crate::Result<Frame> {
        Ok(self.transport.request(frame)?)
    }

    /// Service the open session: send an idle keepalive on each channel and consume the frames the
    /// device has queued. HX Edit sends this heartbeat continuously; without it the device stops
    /// responding on the edit channel after a few seconds idle (and its own keepalives pile up
    /// unread behind the next edit). Call on a timer (~4×/s) while a session is held open between
    /// edits. Fire-and-forget sends; a short drain clears the device's queued frames.
    pub fn keepalive(&mut self) -> crate::Result<()> {
        for (src, dst) in [channel::STATUS, channel::EDIT, channel::PRIMARY] {
            let seq = self.next_seq(src);
            let arg = self.cur_arg(src);
            self.beat_channel(src, dst, seq, arg)?;
        }
        // Drain the device's queued keepalives/meters so they don't sit in front of the next edit's
        // reply. Short per-frame quiet window; bounded so a chatty device can't stall the tick.
        self.transport
            .drain_wire(std::time::Duration::from_millis(15), 64);
        Ok(())
    }

    /// Send one channel's idle beat, latching [`Self::device_lost`] if the endpoint has stalled.
    ///
    /// A heartbeat send that times out is not a hiccup: the OUT endpoint only stops draining when the
    /// device has stopped reading, and it will not start again without a power cycle. Recording that
    /// lets `close()` skip a teardown handshake nobody is listening to, and lets the caller stop
    /// beating instead of retrying every 250 ms forever.
    fn beat_channel(&mut self, src: u16, dst: u16, seq: u8, arg: u32) -> crate::Result<()> {
        let frame = Frame::new(src, dst, seq, cmd::IDLE, arg, Vec::new());
        match self.transport.send_frame(&frame) {
            Ok(()) => Ok(()),
            Err(e) => {
                // Only a *write* timeout means the pedal stopped taking bytes. A read timeout on a
                // heartbeat is ordinary — the device owes us no reply to an idle frame.
                if matches!(e, fretwire_usb::Error::WriteTimeout) {
                    self.device_lost = true;
                }
                Err(e.into())
            }
        }
    }

    /// Whether the device has stopped accepting frames — latched by a heartbeat send that timed out.
    /// Once true it stays true: only a power cycle clears it, so the caller should tear the session
    /// down rather than keep polling.
    pub fn device_lost(&self) -> bool {
        self.device_lost
    }

    /// Heartbeat **and** collect the device's unsolicited state-pushes (footswitch bypass, panel
    /// snapshot/preset changes) so the editor can live-follow the hardware. Same idle-on-each-channel
    /// beat as [`Self::keepalive`], but the drained status-channel `{105,106}` frames are parsed into
    /// [`StatusPush`] events instead of discarded. Call on the same timer the GUI uses for keepalive.
    pub fn poll_events(&mut self) -> crate::Result<Vec<fretwire_data::stream::StatusPush>> {
        for (src, dst) in [channel::STATUS, channel::EDIT, channel::PRIMARY] {
            let seq = self.next_seq(src);
            let arg = self.cur_arg(src);
            self.beat_channel(src, dst, seq, arg)?;
        }
        let frames = self
            .transport
            .drain_collect(std::time::Duration::from_millis(15), 96);
        // Diagnostic: `FRETWIRE_TRACE_STATUS=1` logs every drained frame body, parsed or not. Off
        // by default because the status channel also carries meters and idles, which would bury a
        // log. On, because we cannot decode a push we never wrote down — the tester has asked twice
        // why turning a knob on the pedal doesn't move the UI, and the answer is that the push for
        // it (if there is one) has never been captured. Turn this on, touch the hardware, and the
        // bytes are in the log.
        let trace = std::env::var_os("FRETWIRE_TRACE_STATUS").is_some();
        let mut pushes = Vec::new();
        for f in &frames {
            let push = fretwire_data::stream::parse_status_push(&f.body);
            if trace {
                tracing::debug!(src = f.src, cmd = f.cmd, arg = f.arg, body = ?f.body, ?push, "status frame");
            } else if let Some(fretwire_data::stream::StatusPush::Other(typ)) = push {
                // A `{105,106}` state mirror whose shape we don't decode yet — rare, and the only
                // thing we would ever want the bytes of. Always worth a line.
                tracing::debug!(typ, body = ?f.body, "undecoded status push");
            }
            if let Some(p) = push {
                pushes.push(p);
            }
        }
        self.reopen_push_window(&frames)?;
        Ok(pushes)
    }

    /// Acknowledge the pushes we just drained, so the device keeps sending them.
    ///
    /// **Without this the status channel goes dead partway into every session.** The device mirrors
    /// panel activity only until ~4 KiB of it is outstanding and then stops: 4075 bytes in three
    /// captures and 4040 in a fourth, from frame counts of 179/191/195/386 — a byte ceiling, not a
    /// timeout (4075 + 21 = 4096, the body of the next frame it declined to send). After that the
    /// channel carries only empty keepalives, and the pedal's footswitches, knobs and preset changes
    /// stop reaching the host entirely until the session is reopened. An *idle* session never
    /// reaches the ceiling, which is why this hid for so long — it only bites a session someone is
    /// actually using, and it is the real reason the editor "stops following the hardware".
    ///
    /// The fix is the same page request the chunked read uses to pull its next window: a `cmd 0x08`
    /// carrying the channel's advanced offset. The device's own `arg` on these frames stays pinned
    /// (at 521), exactly as it does during a paged read, which is what suggested it.
    ///
    /// Status channel only. That is where every measurement was taken and where the pushes live,
    /// and it keeps this off the edit channel — the one that wedges Helix Floors mid-write. In the
    /// verifying capture all 501 requests went to the status channel anyway: the other two never
    /// delivered bytes here, because their reads consume and acknowledge their own frames.
    ///
    /// [solid — 2026-08-02, HX Stomp: 300 s, 1117 mirror frames, **23457 bytes**, pushes still
    /// arriving at 299.9 s against a ceiling of 4075 without it. Refuted on the way: advancing the
    /// idle beat's `arg` without the page request, which changed nothing (4075 → 4040).]
    fn reopen_push_window(&mut self, frames: &[Frame]) -> crate::Result<()> {
        let (src, dst) = channel::STATUS;
        let bytes: u32 = frames
            .iter()
            .filter(|f| f.src == dst)
            .map(|f| f.body.len() as u32)
            .sum();
        if bytes == 0 {
            return Ok(());
        }
        self.advance_arg(src, bytes);
        let seq = self.next_seq(src);
        let arg = self.cur_arg(src);
        self.transport
            .send_frame(&Frame::new(src, dst, seq, cmd::CHUNK, arg, Vec::new()))?;
        Ok(())
    }

    /// Send an edit-command body on the edit channel and wait for the device's ACK, then issue the
    /// `cmd 0x08` follow-up HX Edit sends after each discrete edit (both via [`Self::edit_request`],
    /// so the channel's `arg` offset stays correct). The edit itself rides `cmd 0x04`.
    fn send_edit(&mut self, body: Vec<u8>) -> crate::Result<Frame> {
        // Clear any frames buffered since the last heartbeat so the edit's reply is the next one we
        // read (the device interleaves keepalives/meters on a held session).
        self.transport.drain();
        // Pull the op and transaction back out of the body we're about to send. Every `edit::`
        // builder puts them at keys 100/102, and a log that says only what came *back* is what made
        // the 2026-07-30 rejection take frame-size archaeology to identify.
        let (sent_op, sent_txn) = edit_op_txn(&body);
        // Kept for the rejection log below. These bodies are tens of bytes — the whole-preset write
        // goes through `write_preset`, not here — so the copy costs nothing.
        let edit_body = body.clone();
        let tlv = Tlv::command(op::PARAM_SET, body);
        // Correlate the ACK by the transaction id it echoes, not by "next non-keepalive frame on the
        // channel". The device interleaves empty `cmd 0x08` credit frames and other channels' traffic
        // on the edit channel, and the loose match happily takes one of those as the verdict: across
        // the field logs 86 "ACKs" had an empty body and 50 more echoed a *previous* transaction —
        // op 43 (move-block) never once correlated. Each miss both invents a success the pedal never
        // reported and shifts every later reply by one, so a refusal lands on the wrong command and
        // the mismatch silently suppresses the rejection check below.
        let ack = match sent_txn {
            Some(txn) => self.edit_request_txn(cmd::OPEN, tlv.to_bytes(), txn)?,
            None => self.edit_request(cmd::OPEN, tlv.to_bytes())?,
        };
        // Log the target on success too, not just on refusal. Working out what a tester actually
        // did in a session used to mean hand-decoding the MessagePack the device echoes back — three
        // model swaps in `somehinged3var5.log` had to be recovered that way to match them to "I tried
        // three different filters". One field on the line he already sends makes a log replayable.
        tracing::debug!(
            op = ?sent_op,
            txn = ?sent_txn,
            target = %edit_target_str(&edit_body),
            reply = ?ack.body,
            "edit ACK"
        );
        // The ACK is not always an ack. Key 103 is the reply's kind, and `255` means the device
        // threw the command away — it applies nothing, reports nothing else, and the next read comes
        // back unchanged. We used to log this line and `Ok(())` on top of it, so the GUI cheerfully
        // announced edits the pedal had refused. Only trust the verdict when it is answering the
        // transaction we just sent.
        if let Some((txn, code)) = fretwire_data::stream::parse_edit_rejection(&ack.body)
            && sent_txn.is_none_or(|s| s == txn)
        {
            let what = sent_op.map_or_else(
                || "command".to_string(),
                |o| format!("{} (op {o})", op_name(o)),
            );
            if self.probing {
                tracing::debug!(
                    op = ?sent_op,
                    txn,
                    code,
                    target = %edit_target_str(&edit_body),
                    "probe refused — expected while mapping an id space"
                );
            } else {
                tracing::warn!(
                    op = ?sent_op,
                    txn,
                    code,
                    target = %edit_target_str(&edit_body),
                    "the pedal rejected the edit"
                );
            }
            return Err(crate::Error::Rejected(format!(
                "{what} — device code {code}{}",
                reject_hint(sent_op, code)
            )));
        }
        // Flush HX Edit sends after each edit — fire-and-forget: the edit is already ACKed/applied,
        // and it gets no distinct reply of its own (only keepalives follow), so don't wait on one.
        let (src, dst) = channel::EDIT;
        let seq = self.next_seq(src);
        let arg = self.cur_arg(src);
        let _ = self
            .transport
            .send_frame(&Frame::new(src, dst, seq, cmd::CHUNK, arg, Vec::new()));
        Ok(ack)
    }

    /// Set a block's enabled state: `enabled = true` activates the block, `false` bypasses it.
    /// Slot = preset slot index.
    pub fn set_enabled(&mut self, slot: i64, enabled: bool) -> crate::Result<()> {
        let txn = self.bump_txn();
        let body = edit::bypass(slot, enabled, txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Reject a `(bank, slot)` pair the device cannot address, **before** it reaches the wire.
    ///
    /// This exists because a real incident: the preset-list browse numbers presets globally
    /// (`bank * setlist_size + slot`) while these commands take the bank-relative slot, and the GUI
    /// passed the global number straight through. Selecting a TEMPLATES preset therefore sent
    /// `goto_preset(bank = 7, preset = 906)` — far past the end of a 128-slot setlist — and **locked
    /// the device up hard enough to need a reboot**. An out-of-range slot must never be sent again:
    /// there is no reason to believe the firmware handles one gracefully, and `save_preset` with a
    /// bogus slot would be a persistent write to who-knows-where.
    /// The device's own reported identity as of the last [`Self::read_preset`] — bank, slot and
    /// name, straight from the op-23 reply. `None` before the first read.
    ///
    /// This is the authority on *which setlist the pedal is actually in*, which a caller needs to
    /// tell an in-place overwrite from a write into a different setlist. Note it is only as fresh
    /// as the last read, and that the op-23 identity lags a preset change by one read (see
    /// `docs/protocol.md`) — `read_preset` resolves that lag before this is set, but a caller
    /// making a **destructive** decision on it should still be reading first.
    pub fn last_identity(&self) -> Option<&fretwire_data::stream::PresetInfo> {
        self.last_info.as_ref()
    }

    fn check_preset_addr(&self, bank: i64, slot: i64, what: &str) -> crate::Result<()> {
        let d = self.device();
        let banks = d.setlist_names().len() as i64;
        let stride = d.setlist_stride();
        if bank < 0 || bank >= banks {
            return Err(fretwire_data::Error::Stream(format!(
                "{what}: bank {bank} out of range (device has {banks} setlist(s))"
            ))
            .into());
        }
        if slot < 0 || slot >= stride {
            return Err(fretwire_data::Error::Stream(format!(
                "{what}: preset slot {slot} out of range 0..{stride} for bank {bank} — this looks \
                 like a global preset number ({}) rather than a slot within the setlist",
                bank * stride + slot
            ))
            .into());
        }
        Ok(())
    }

    /// Navigate the device to `preset` in `bank` (op 20 SELECT). **Changes the active preset** —
    /// this is the destructive counterpart to `read_preset`. Rides the edit channel like an edit.
    ///
    /// **Returns once the device is actually there**, not once the frame is on the wire: the select
    /// is fire-and-forget, so this then waits for op-23 to report the address we asked for (see
    /// [`Self::settle_after_goto`], typically ~185 ms). Every caller wants that — each one either
    /// reads the preset next or hands control back to a user who expects the switch to have
    /// happened — and the ones that didn't wait were all paying more for it than the wait costs:
    ///
    /// - a **read** issued into the lag gets the new preset's blob under the *old* preset's
    ///   identity, is rejected by its own identity check, and costs a full stream, a backoff and a
    ///   re-read. Across a 126-preset sweep that was 251 stream reads and 51 s; waiting made it 127
    ///   and 33 s, with the rejection path no longer firing at all. The same saving applies to a
    ///   single preset click in the GUI, which is the same two calls.
    /// - a **write** issued into the lag ([`Self::restore_preset`] does `goto` → op-21 → save)
    ///   targets a device still mid-switch. Nothing has been observed going wrong there, but the
    ///   wait removes the race rather than relying on it staying benign.
    ///
    /// It is a wait, never a failure: if the device never reports the address, this returns anyway
    /// and the caller's own checks (which are unchanged) still catch it.
    pub fn goto_preset(&mut self, bank: i64, preset: i64) -> crate::Result<()> {
        self.check_preset_addr(bank, preset, "goto_preset")?;
        let txn = self.bump_txn();
        let body = edit::select_preset(bank, preset, txn);
        self.send_edit(body)?;
        // Remember what we asked for: the identity the device reports after a switch can lag its own
        // edit buffer by longer than a read takes, and we can only tell because we know the answer.
        // Kept even though the settle below usually discharges it — the read that follows re-checks,
        // and a user turning the pedal by hand in between is exactly what it is there to catch.
        self.expect_identity = Some((bank, preset));
        self.settle_after_goto(bank, preset);
        Ok(())
    }

    pub(crate) fn confirm_next_preset_address(&mut self, bank: i64, slot: i64) {
        self.expect_identity = Some((bank, slot));
    }

    /// Refuse a flash write into `bank` when the device is in a different setlist, `here`, unless
    /// [`cross_setlist_write_enabled`]. `None` for `here` means nothing to compare against, and
    /// passes: [`Self::check_preset_addr`] still bounds the address.
    ///
    /// `here` is a parameter rather than [`Self::last_identity`] so a caller with a fresh session
    /// — the CLI, which has read nothing — can pass [`Self::read_identity`]'s answer instead of
    /// a `None` that would wave every write through.
    pub fn check_cross_setlist_write(
        &self,
        here: Option<i64>,
        bank: i64,
        what: &str,
    ) -> crate::Result<()> {
        cross_setlist_refusal(
            self.device(),
            cross_setlist_write_enabled(),
            here,
            bank,
            what,
        )
        .map_or(Ok(()), |e| Err(fretwire_data::Error::Stream(e).into()))
    }

    /// Save the current edit buffer to a preset slot (op 71). **Persistent write — overwrites
    /// `slot` in device flash.** `bank` is normally 0; `slot` is the flat preset index (as `goto`
    /// and `list_presets` use). `name` is stored NUL-terminated. Rides the edit channel like an edit.
    pub fn save_preset(&mut self, bank: i64, slot: i64, name: &str) -> crate::Result<()> {
        if self.hlx_recovery.is_some() {
            return Err(crate::Error::Invalid(
                "refresh the current preset after .hlx import before saving".into(),
            ));
        }
        self.check_preset_addr(bank, slot, "save_preset")?;
        let txn = self.bump_txn();
        let body = edit::save_preset(bank, slot, name, txn);
        self.send_edit(body)?;
        // The buffer's current state is now in flash — this history position is the clean one.
        self.saved_cursor = Some(self.cursor);
        Ok(())
    }

    /// Rename the preset in `slot` (bank normally 0) to `name`, **without committing the edit
    /// buffer** (name-only rename, op 6). Any live edits stay in the buffer, unsaved — only the
    /// stored name changes. Non-destructive to the signal chain. The device ACKs with `{103:1}`; the
    /// name is stored NUL-terminated.
    ///
    /// HX Edit sends this on the **primary** channel, but our reconstructed handshake doesn't leave
    /// primary command-ready (a PRI send times out with no reply); the **edit** channel serves the
    /// same command dispatch and is what we use — the same substitution `list_presets` makes for the
    /// browse ops. Correlated by transaction id so an interleaved keepalive isn't mistaken for the ACK.
    pub fn rename_preset(&mut self, bank: i64, slot: i64, name: &str) -> crate::Result<()> {
        self.check_preset_addr(bank, slot, "rename_preset")?;
        let txn = self.bump_txn();
        let tlv =
            Tlv::command(op::SESSION_OPEN, edit::rename_preset(bank, slot, name, txn)).to_bytes();
        self.transport.drain();
        let reply = self.edit_request_txn(cmd::OPEN, tlv, txn)?;
        tracing::debug!(reply = ?reply.body, "rename ACK");
        Ok(())
    }

    /// Switch the active snapshot (op 88). `index` is the snapshot's position (0-based) — the order
    /// `read_preset` reports in `snapshot_names`. Changes device state; rides the edit channel.
    pub fn set_snapshot(&mut self, index: i64) -> crate::Result<()> {
        let txn = self.bump_txn();
        let body = edit::switch_snapshot(index, txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Swap the model of the block in `slot` to `model_index` (its `Helix.sym` index), with
    /// `paired_index` for a paired cab/IR (`-1` = none). The device resets the block's params to the
    /// new model's defaults (confirmed by on-device diff). Op 40; rides the edit channel.
    ///
    /// On a **POD Go** the wah and volume blocks refuse to become anything else: the pedal rejects
    /// the op (`code=-19`) and then **wedges** — preset switching stops working until a reboot
    /// (issue #15, owner-reported on fw 2.01, 2026-08-31; earlier firmware states accepted the
    /// same swap). A rejection that corrupts device state is not a safe probe, so the swap is
    /// refused here instead, before anything is sent.
    pub fn swap_model(
        &mut self,
        slot: i64,
        model_index: i64,
        paired_index: i64,
    ) -> crate::Result<()> {
        self.guard_pod_go_swap(slot, model_index, paired_index)?;
        // A dual cab is never half a pair — the pedal refuses one with `26: -1` — so a dual model
        // named alone gets itself as the second cab, as the picker's Cab (Dual) list does.
        let paired_index =
            if paired_index < 0 && self.catalog.dual_cab_single(model_index).is_some() {
                model_index
            } else {
                paired_index
            };
        let txn = self.bump_txn();
        let body = edit::swap_model(slot, model_index, paired_index, txn);
        self.send_edit(body)
            .map_err(|e| self.explain_cab_limit(e, slot, &[model_index, paired_index]))?;
        Ok(())
    }

    /// Re-word a `-306` refusal that the device's Mic+IR cab limit explains
    /// ([`fretwire_protocol::Device::mic_ir_cabs`]): the pedal answers with the same code it uses for
    /// "out of DSP", so the default gloss sends the user hunting for DSP they already have. The
    /// count is [`Catalog::mic_ir_cabs_after`] on the last-read preset, read now if there is none
    /// (the CLI's add and swap go straight to the edit). Anything else passes through untouched —
    /// so does every refusal on a device whose limit we have not measured.
    fn explain_cab_limit(
        &mut self,
        err: crate::Error,
        slot: i64,
        incoming: &[i64],
    ) -> crate::Error {
        let crate::Error::Rejected(msg) = &err else {
            return err;
        };
        let (Some(limit), Some((head, _))) = (
            self.device().mic_ir_cabs,
            msg.split_once(" — device code -306"),
        ) else {
            return err;
        };
        let head = head.to_string();
        if self.last_raw.is_none() {
            let _ = self.read_preset_raw();
        }
        let Some(count) = self
            .last_raw
            .as_deref()
            .and_then(|raw| self.catalog.mic_ir_cabs_after(raw, slot, incoming))
        else {
            return err;
        };
        if count <= limit {
            return err;
        }
        crate::Error::Rejected(format!(
            "{head} — device code -306 (the {} holds at most {limit} Mic+IR cabs in a preset, \
             counting both halves of a dual cab and an amp's paired cab, and this would make \
             {count} — remove one, or use a legacy cab, which does not count)",
            self.device().name
        ))
    }

    /// The [`Self::swap_model`] guard for the POD Go's mandated wah/volume blocks (see there).
    /// Consults the last-read stream — every swap flow we ship reads first — and stays out of the
    /// way when the slot's occupant is unknown: this protects against a known wedge, it does not
    /// second-guess ops we haven't seen fail.
    fn guard_pod_go_swap(
        &mut self,
        slot: i64,
        model_index: i64,
        paired_index: i64,
    ) -> crate::Result<()> {
        if !self.device().is_pod_go() {
            return Ok(());
        }
        // No amp+cab block on a POD Go: the amp and the cab/IR are two slots of the fixed chain,
        // and the pedal pairs them itself when its Link Amp/Cab setting is on. A paired op 40 is
        // refused with `-3` (owner, 2026-09-16, `{98:6, 100:{23:true, 25:600, 26:537}}`). The
        // picker no longer offers the Amp+Cab list on a POD Go; this catches the CLI and the MCP.
        if paired_index >= 0 {
            return Err(fretwire_data::Error::Stream(format!(
                "the POD Go has no amp+cab block — slot {slot} takes an amp on its own, and the \
                 pedal picks the cab itself when its Link Amp/Cab setting is on (a paired swap is \
                 refused with device code -3). Choose the amp from the Amp category"
            ))
            .into());
        }
        let Some(ps) = self
            .last_raw
            .as_deref()
            .and_then(|raw| fretwire_data::stream::PresetStream::parse(raw).ok())
        else {
            return Ok(());
        };
        let current = ps
            .loaded_blocks()
            .into_iter()
            .find(|b| b.slot == slot)
            .and_then(|b| b.model_index);
        let sym = |i: i64| {
            self.catalog
                .symbols
                .by_index(i as usize)
                .map(|(s, _)| s)
                .unwrap_or("")
        };
        let family = |s: &str| ["HD2_Wah", "HD2_VolPan"].iter().find(|p| s.starts_with(*p));
        let Some(kept) = current.and_then(|i| family(sym(i))) else {
            return Ok(());
        };
        if family(sym(model_index)) == Some(kept) {
            return Ok(());
        }
        Err(fretwire_data::Error::Stream(format!(
            "slot {slot} holds the POD Go's {} block, which the pedal will not swap to another \
             type — it rejects the op and then stops switching presets until rebooted \
             (fw 2.01). Pick another {} model, or edit a different slot",
            if *kept == "HD2_Wah" { "wah" } else { "volume" },
            if *kept == "HD2_Wah" {
                "wah"
            } else {
                "volume/pan"
            },
        ))
        .into())
    }

    /// Move the block in `src` slot to `dst` slot (op 43). The destination slot encodes the row, so a
    /// parallel-path slot index moves the block to row B. The caller should re-read afterward (HX Edit
    /// does), as positions shift. Rides the edit channel.
    ///
    /// On a **POD Go** there is no op-43 move: POD Go Edit rearranges by rewriting the whole
    /// preset document (op 78 on the source slot, then the rewritten preset as an op 21 write —
    /// measured, issue #15's move capture, 2026-08-28), so that is the path taken here — see
    /// [`PresetStream::move_block_single_row`] for the document rewrite itself. Edit buffer only;
    /// flash is untouched until a `save_preset`.
    pub fn move_block(&mut self, src: i64, dst: i64) -> crate::Result<()> {
        if self.device().is_pod_go() {
            let raw = self.read_preset_raw()?;
            let mut ps = fretwire_data::stream::PresetStream::parse(&raw)?;
            if !ps.move_block_single_row(src as usize, dst as usize) {
                return Err(fretwire_data::Error::Stream(format!(
                    "cannot move slot {src} to {dst}: both must be chain slots \
                     (1..=10 on a POD Go), and distinct"
                ))
                .into());
            }
            let txn = self.bump_txn();
            self.send_edit(edit::begin_structural(src, txn))?;
            self.write_preset(ps.to_blob())?;
            return Ok(());
        }
        let txn = self.bump_txn();
        let body = edit::move_block(src, dst, txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Add a block at `slot` with model `model_index` (its `Helix.sym` index) and `paired_index`
    /// (`-1` = no paired cab/IR), enabled (op 39). The device fills the new block's params with the
    /// model's defaults; re-read to see them. Rides the edit channel.
    ///
    /// **A paired add is two commands, not one.** Op 39 carrying a cab is refused outright by the
    /// device (`{103:255, 104:{111:-21}}`), so the pair is realized the way HX Edit does it: add the
    /// amp bare, then op-40 the cab onto it — and op 40 with a paired index is the byte-exact path
    /// the capture tests cover. [solid — 2026-07-30 Floor log: two paired adds refused, nothing
    /// applied; the tester fell back to adding the amp and a cab as separate blocks. Verified on
    /// hardware 2026-07-31: the two-command form lands both blocks, paired.]
    pub fn add_block(
        &mut self,
        slot: i64,
        model_index: i64,
        paired_index: i64,
    ) -> crate::Result<()> {
        if self.device().is_pod_go() {
            // POD Go Edit has no add of its own — its chain is ten fixed slots, and an emptied one
            // is re-filled by picking a model — but op 39 is how the owner fills empty slots from
            // fretwire, and any of the ten takes it (issue #15, 2026-09-03: "9 and 10 are valid
            // targets"; a `-306` on slot 9 came from a chain with none of the mandated blocks in
            // it, and the crash of 2026-08-26 was an add into slot **11**, past the chain). So the
            // guard is the chain's edge, not a slot inside it; occupancy — including the wah,
            // volume, amp and cab slots — is `add_block_at`'s check, and the pedal's own refusals
            // surface as errors and are recoverable (a same-slot goto reloads from flash). It is
            // also the native path: POD Go Edit's own fill of an empty slot is op 39 with this
            // block spec, one value apart in key 9 (captured 2026-09-04) — see docs/pod-go.md.
            if !(1..=10).contains(&slot) {
                return Err(fretwire_data::Error::Stream(format!(
                    "the POD Go's chain is slots 1 to 10; adding into slot {slot} is past its \
                     end, and the one time that was sent the pedal crashed at the next preset \
                     change (owner-measured, 2026-08-26)"
                ))
                .into());
            }
        }
        // A dual cab is added the same two-step way, but even its bare first step cannot name the
        // dual model — op 39 refuses a `*WithPan` cab on its own — so the block starts as the
        // plain single cab and the swap turns it into the pair. [solid — 2026-10-22, HX Stomp]
        let dual_single = self.catalog.dual_cab_single(model_index);
        let txn = self.bump_txn();
        let body = edit::add_block(slot, dual_single.unwrap_or(model_index), -1, txn);
        self.send_edit(body)
            .map_err(|e| self.explain_cab_limit(e, slot, &[model_index, paired_index]))?;
        if paired_index >= 0 || dual_single.is_some() {
            let paired = self.swap_model(slot, model_index, paired_index);
            // A refused amp+cab still leaves a usable amp, but a refused dual would leave a single
            // cab nobody asked for — and that cab counts against the Mic+IR limit that most likely
            // refused the pair, so the next try would fail too. Take it back out — but only on a
            // refusal: after a timeout the pedal may well have made the dual, and deleting it then
            // would throw away exactly what was asked for.
            if matches!(paired, Err(crate::Error::Rejected(_))) && dual_single.is_some() {
                let _ = self.delete_block(slot);
            }
            paired?;
        }
        Ok(())
    }

    /// [`add_block`] with an occupancy guard: `slot` must be an **empty** grid slot (op 39 into an
    /// occupied slot would clobber the block there). The primitive behind the grid's
    /// click-an-empty-cell add flow.
    pub fn add_block_at(
        &mut self,
        slot: i64,
        model_index: i64,
        paired_index: i64,
    ) -> crate::Result<()> {
        use fretwire_data::stream::{PresetStream, slot_kind, split_wire_slot};
        let raw = self.read_preset_raw()?;
        let ps = PresetStream::parse(&raw)?;
        let (dsp, _) = split_wire_slot(slot);
        let empty = ps
            .dsp_blocks(dsp)
            .iter()
            .any(|b| b.wire_slot() == slot && b.kind == slot_kind::EMPTY);
        if !empty {
            return Err(fretwire_data::Error::Stream(format!(
                "slot {slot} is not an empty grid slot (refusing add — it would overwrite)"
            ))
            .into());
        }
        self.add_block(slot, model_index, paired_index)
    }

    /// Whether the chunked-write slow-credit guard applies to this device — `Some(())` where its
    /// threshold was measured (the Helix family, whose Floor is the pedal that wedges), `None` on
    /// the POD Go, whose ordinary credits are slower than that threshold. See `SLOW_CREDIT` in
    /// [`Self::send_chunked_tlv`] for the measurements. [solid — 2026-09-02, issue #15]
    fn slow_credit(&self) -> Option<()> {
        (!self.device().is_pod_go()).then_some(())
    }

    /// Write a whole preset blob to the device's **edit buffer** (op 21) — the general structural
    /// edit, used when surgical ops can't express the change (delete, dense reorder, parallel). The
    /// blob comes from [`fretwire_data::stream::PresetStream::to_blob`] after mutating the tree. **This
    /// writes the edit buffer, not flash** — recoverable by reloading the preset; persist with
    /// `save_preset` only when intended.
    ///
    /// Transport: the large edit TLV is sent across `cmd 0x04` frames on the edit channel (the device
    /// reassembles by the TLV's declared length), then a terminating `cmd 0x08`, mirroring the
    /// chunked-read in reverse. The device answers each **512-byte unit** with an empty `cmd 0x08`
    /// frame — **a flow-control credit.** We wait a real timeout for each one, because outrunning the
    /// device is what wedged it back when we fired all fourteen chunks with a 5 ms glance between
    /// them. A unit is two frames, 496 + 16, so that it ends on a short USB packet; see the loop.
    ///
    /// **One unanswered chunk means the pedal is gone, and this was tested.** For half a day the
    /// guard was removed on the theory that it might be aborting writes that would otherwise have
    /// finished — `fretwire24.log` had shown the same Floor complete a 14-chunk write of the same
    /// preset, so the credit stall looked like something a transfer might recover from.
    /// `fretwire26.log` is that experiment: with nothing stopping it, the write pushed on past the
    /// quiet chunks and the very next send timed out — the device had stopped draining its endpoint
    /// entirely. It does not recover. Aborting is not what wedges the pedal, and it is already
    /// wedged by the time we notice.
    ///
    /// So the guard is back, purely as a faster and more legible failure: it reports
    /// `sent`/`total`/`credits` in ~0.25 s instead of surfacing a bare USB write timeout after 2 s
    /// (then a second one, then the keepalive dropping the session — four seconds of nothing).
    /// It never fires on a healthy transfer: across **51 recorded writes, not one of the 29 that
    /// completed ever left a single chunk uncredited** — `silent` never reached 1 — while **all 22
    /// that wedged did.** An HX Stomp credits every chunk too (1,2,4,5,6 on a 5-chunk write,
    /// unchanged across 90 reads of channel history). `CREDIT_WAIT` is 250 ms against a ~7 ms
    /// healthy round-trip, so a chunk going unanswered is not slowness; it is the endpoint dying.
    ///
    /// **A doomed write is doomed by chunk three.** Over all 51 recorded writes the credit count is
    /// the whole story at the end: the 22 that wedged received **1 to 3 credits and not one more**,
    /// while the 29 that completed were credited at every chunk, climbing to 14–19. Not one write
    /// on either side of that gap.
    ///
    /// **But it does not stop dead — it slows down first, and we can see it.** The chunk-*two*
    /// credit separates the outcomes across 39 writes with per-chunk timings, and the instrumented
    /// build made the separation exact. Over the 20 writes in `fretwire55`/`56`/`zadtheinhaler57`/
    /// `58`: **1–3 ms on all 17 that completed, 28 / 32 / 94 ms on all 3 that wedged**, nothing in
    /// between. The device does degrade before it dies, one whole chunk before the silence.
    ///
    /// This corrects, rather than overturns, the earlier reading. That analysis had the right
    /// signal and called it "the first chunk's credit latency", measuring it as the gap between the
    /// first two chunk log lines — which is chunk **two**'s credit wait, not chunk one's. The
    /// `first_credit_ms` field was then added to record it and, measuring what its name says,
    /// measures the wrong chunk: it is 0–5 ms on wedged and completed writes alike and separates
    /// nothing. `worst_credit_ms` and the per-chunk `credit_ms` now record the real one.
    ///
    /// **Backing off does not rescue it — refuted on the hardware.** The obvious reading of the
    /// slow credit was congestion: the device has stopped keeping up, so stop feeding it for a
    /// moment and it recovers. Shipped as a 120 ms stand-off, it failed 3 for 3. In every case the
    /// pedal went from one slow credit straight to total silence on the very next chunk, and not a
    /// single credit arrived during the pause (`credits` is unchanged across it in all three).
    /// Whatever the slow credit signals, it is not a queue we can drain by waiting.
    /// [solid — 2026-08-05, `fretwire55`/`56`/`zadtheinhaler57`/`58`.]
    ///
    /// So the loop no longer pauses; it **stops at the first slow mid-transfer credit, without
    /// sending the chunk it was about to send.** The write is lost either way — no write with a
    /// slow chunk-2 credit has ever completed — so the only thing that changes is that we stop
    /// pushing 512 more bytes into an endpoint that has demonstrably stopped draining. Today every
    /// wedge ends with the pedal needing a power cycle; whether withholding that last chunk spares
    /// it is the one variable never tested, and it is the difference between "reload the preset"
    /// and "reach behind the pedal".
    /// [hypothesis — 2026-08-05. The detection is solid; only the power-cycle outcome is open.]
    ///
    /// **Ending each unit on a short packet (`80ee812`) is the single biggest win so far, and it is
    /// not a cure.** The tester rebuilt mid-session, which splits the logs cleanly: 21 of 31 writes
    /// wedged before it (68%), 3 of 26 after (12%). Same pedal, same presets, same evening. The
    /// residual 12% still shows the identical signature — credits stop at 1–3, endpoint dies — so
    /// whatever the remaining trigger is, starving the device of short packets was only part of it.
    /// [solid — 2026-08-03, `fretwire22b`–`51`.]
    ///
    /// Nothing about the blob explains which writes wedge. The same paste of the same 6883 bytes
    /// wedged the pedal and then, after a power cycle, completed 43 seconds later in the same GUI
    /// session (`fretwire35`); `fretwire24` wedged, recovered across a power cycle, completed, and
    /// wedged again 56 s later on the same preset. Preset size doesn't separate the groups either.
    /// Whatever the state is, it is on the device and invisible from here — settling it needs the
    /// bytes of a stalling write and a succeeding one side by side, which `FRETWIRE_DUMP_WRITES`
    /// collects.
    ///
    /// [solid — 2026-08-05, `fretwire12`–`zadtheinhaler58`: 79 writes, 25 wedged; 59 of them carry
    /// per-chunk timings. The rate has sat at 15% (3 of 20) since the short-packet fix and did not
    /// move when the stand-off shipped. **Open:** what device state stops it consuming — an HX
    /// Stomp has never wedged, so only a Floor can answer that. Refuted along the way: that the
    /// abort causes it (`fretwire26`), that the edit channel's `arg` offset drives it (see
    /// `write_preset`'s body), that short packets alone explain it (`80ee812` cut the rate to a
    /// fifth and left 15% standing), that the device never degrades before dying (the chunk-2
    /// credit says it does), and that the degradation is congestion that backing off can clear.]
    ///
    /// LIVE: the exact chunk size and `arg` cadence are reconstructed from `move_EQ_right_two_slots`.
    /// The device's `{103:1}` apply-ACK is best-effort (logged, not required); the caller confirms by
    /// re-reading.
    /// Send one already-built TLV to the device as a paced, flow-controlled bulk transfer.
    ///
    /// The op-21 whole-preset write and the op-9 IR upload are the only two commands too big for a
    /// single frame, and on the wire they are the same transfer: 512 payload bytes per credit, each
    /// unit split 496 + 16. Both of the captures this pacing was derived from are one of each
    /// (`move_EQ_right_two_slots` and `import_ir`), so there is one implementation rather than two.
    ///
    /// `what` names the transfer in the log and in the message a user reads if it stalls;
    /// `recovery` is the sentence telling them what to do about *this* kind of transfer.
    ///
    /// Returns whether the device echoed `txn` in its apply-ACK — best effort, and never a
    /// substitute for the caller re-reading.
    fn send_chunked_tlv(
        &mut self,
        tlv: Vec<u8>,
        txn: u16,
        what: &str,
        recovery: &str,
    ) -> crate::Result<bool> {
        /// Payload bytes per flow-control credit — HX Edit's unit, and it is **512, not 496**.
        const UNIT: usize = 512;
        /// Biggest body that still fits one 512-byte bulk packet once the 16-byte frame header is
        /// added. A `UNIT` therefore goes out as two frames, 496 + 16.
        const FRAME_BODY: usize = 496;
        /// How long to wait for a chunk's flow-control credit before counting it missing. Generous
        /// next to the ~7 ms a healthy chunk round-trips in: the point is to let a busy device catch
        /// up, since outrunning it is what wedges it.
        const CREDIT_WAIT: std::time::Duration = std::time::Duration::from_millis(250);
        /// Wall-clock ceiling on the whole transfer. A pure backstop against looping forever — each
        /// individual send is already bounded by `fretwire_usb::WRITE_TIMEOUT`, so this only fires
        /// if the device keeps taking bytes but never finishes. Generous: 14 chunks that each wait
        /// out `CREDIT_WAIT` is ~3.5 s, so 30 s cannot be reached by mere slowness.
        const WRITE_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);
        /// Consecutive unanswered chunks before we call the device wedged and stop. **One.** A
        /// healthy transfer has never left a chunk uncredited in 29 recorded completions, and every
        /// one of the 22 that wedged went quiet and stayed quiet; waiting for a second and third
        /// silent chunk only buys the dying endpoint two more `CREDIT_WAIT`s and, in the newest
        /// logs, hands the fatal blocking `send_frame` the chance to time out first — which is how
        /// `fretwire48`/`51` failed with a bare USB error instead of this guard's message.
        const MAX_SILENT_CHUNKS: usize = 1;
        /// A mid-transfer credit slower than this means the device is falling behind — **the
        /// earliest signal there is that a write is going to wedge**, and it arrives a whole chunk
        /// before the silence does.
        ///
        /// The Floor logs carrying per-chunk timings settle both the signal and the threshold. Over
        /// the 20 writes in `fretwire55`/`56`/`zadtheinhaler57`/`58`, the **chunk-2** credit
        /// separates the outcomes with no overlap at all: **1–3 ms on all 17 that completed, 28 /
        /// 32 / 94 ms on all 3 that wedged.** Chunk *one* separates nothing (`first_credit_ms` is
        /// 0–5 ms in both groups) — we spent a while measuring the wrong chunk.
        ///
        /// The threshold has to clear one more bar: the worst *non-final* credit on a write that
        /// went on to complete is **16 ms** (`fretwire56`, chunk 7 of 14 — a blip the device came
        /// straight back from). 22 ms sits in the empty gap between that and the slowest wedge, so
        /// no recorded healthy write trips it.
        ///
        /// Only non-final chunks count. A slow credit on the **last** chunk is normal and means
        /// nothing — it is the device committing the preset, and it runs 2–195 ms on writes that
        /// complete perfectly. The `n + 1 < chunks` guard at the call site is what keeps that out.
        ///
        /// **Helix-family only.** The number is the Floor's, and the POD Go's healthy credits sit
        /// on the wrong side of it: its first live `fretwire move` (issue #15, 2026-09-02 usbmon
        /// capture) drew credits at **19.6 ms and 26.1 ms** for chunks 1 and 2 of 7, the second of
        /// which tripped this guard and aborted a write the pedal was keeping up with fine — the
        /// same session's stream-start chunk #0 and op-78 ack took 25.4 and 25.6 ms (its metadata
        /// ops answer in 1–2 ms), so ~20–26 ms is simply that pedal's turnaround for anything that
        /// touches the preset document. The owner's
        /// `fretwire restore`, the same chunked write, completed on a chunk-2 credit that happened
        /// to land under 22 ms. No POD Go has ever wedged; until one does there is no slow-credit
        /// signature to calibrate against, so [`Self::slow_credit`] turns this guard off there and
        /// leaves the silence guard, which needs no threshold, as the backstop.
        const SLOW_CREDIT: std::time::Duration = std::time::Duration::from_millis(22);

        let (src, dst) = channel::EDIT;
        let slow_credit = self.slow_credit().map(|_| SLOW_CREDIT);
        self.transport.drain();
        // arg stays at the channel cursor for the whole transfer (the capture barely advances it,
        // and small edits via `send_edit` don't advance per frame). LIVE: advance per chunk if the
        // device rejects a stalled offset.
        //
        // This field was the leading suspect for the Floor lockup and it is **not the cause**. The
        // cursor counts bytes received on the channel, so it climbs ~7 KB per preset read, and
        // across the first six recorded writes it separated the outcomes perfectly (completed low,
        // wedged high). A `FRETWIRE_WRITE_ARG` override pinned it to 0 and then 1 for eight more
        // writes: three completed and five wedged anyway, and one of the wedged ones started at a
        // *lower* cursor (29397) than a write that completed (50635). The split was session age
        // wearing the cursor as a costume. [solid — 2026-08-01, `fretwire30`/`32`/`33`/`35`]
        let arg = self.cur_arg(src);
        let total = tlv.len();
        let chunks = tlv.len().div_ceil(UNIT);
        let started = std::time::Instant::now();
        let mut sent = 0usize;
        let mut credits = 0usize;
        let mut silent = 0usize;
        // Consecutive slow credits, and the worst one seen — both go in the closing log line so a
        // field log says how close a completed write came, not just that it finished.
        let mut slow = 0usize;
        let mut worst_credit_ms = 0u128;
        // Real `cmd 0x08` credits on the edit channel, and everything else that got counted as one.
        // Diagnostic for now — see the classification in the loop.
        let mut real_credits = 0usize;
        let mut stray_frames = 0usize;
        // Non-credit frames pulled out of the credit waits — mostly the status channel's panel
        // mirror. Held until the transfer is done and then put back, so a footswitch pressed during
        // a save still reaches the UI. Not restored on the failure paths: those end with the
        // session being dropped, and a wedged pedal's backlog is not worth replaying.
        let mut set_aside: Vec<Frame> = Vec::new();
        // How long the *first* chunk's credit took. On this device that single number predicts the
        // whole transfer (see the doc comment), so every write reports it whether it succeeds or
        // not — it is the one field a bug report needs and the cheapest one to collect.
        let mut first_credit_ms = 0u128;
        for (n, unit) in tlv.chunks(UNIT).enumerate() {
            // **Two frames per unit, and the second one is what makes this work.** A 496-byte body
            // plus the 16-byte header is exactly 512 bytes — the bulk endpoint's `wMaxPacketSize`.
            // Sending only 496-byte bodies, as we did, means every packet is a maximum-size packet
            // and the device never sees the short packet that ends a USB bulk transfer. HX Edit
            // never does that: in both captures that carry a bulk upload it splits each 512-byte
            // unit into 496 + 16, so every unit ends on a 32-byte packet, and only then does the
            // credit come back — `move_EQ_right_two_slots` (op 21: 496,16,496,16,496,16,8,496,8,8,
            // 496,16,423 for a 2991-byte TLV) and `import_ir` (fifteen 496+16 pairs). Same 512
            // payload bytes per credit either way; the difference is purely how they are packetised.
            //
            // That is the shape of the Floor lockup: it takes two or three units and then stops
            // draining its endpoint, which is what a device does when its receive path is waiting
            // for a transfer that never terminates. It also explains why the blob never mattered
            // and why session age looked like a predictor — how much slack the endpoint had left.
            // [hypothesis — 2026-08-02. Mechanism and captures agree; a Floor confirms it.]
            for part in unit.chunks(FRAME_BODY) {
                let seq = self.next_seq(src);
                self.transport.send_frame(&Frame::new(
                    src,
                    dst,
                    seq,
                    cmd::OPEN,
                    arg,
                    part.to_vec(),
                ))?;
                sent += part.len();
            }
            // **Wait for an actual credit — an empty `cmd 0x08` back on the edit channel — and not
            // merely for a frame.** `drain_collect` filters nothing, so until 2026-08-05 a
            // keepalive or a status-channel push ended this wait just as well as a credit, and the
            // loop pushed the next 512 bytes on the strength of it. That is the number gating how
            // fast we feed an endpoint that wedges when it is outrun.
            //
            // Measured on an HX Stomp, `write-roundtrip` at `ccfd3d2`: **5 chunks, 5 real credits,
            // 3 strays** — one credit per 512-byte unit exactly, and three frames that were being
            // counted as credits and are not:
            //
            //     0x03f0 cmd 4 body 21   a status-channel panel push
            //     0x03ed cmd 4 body 17   the edit apply-ACK, {102: txn, 103: 1}
            //     0x03f0 cmd 8 body 0    the status channel's own page frame
            //
            // Note the last one: `cmd 0x08` but on the *status* channel, so the src check is doing
            // real work and matching on opcode alone would still be wrong. This also kills the
            // competing reading — that the device credits each of the two frames a unit ships as
            // (496 + 16), which would have made the surplus correct and the pacing fine.
            //
            // Strays are set aside rather than dropped, and go back on the queue once the transfer
            // is done. Two of the three above are status-channel frames, so the write path had been
            // swallowing the panel mirror for the duration of every save — the same data
            // `request_matching` was throwing away, arriving by a different route.
            let waited = std::time::Instant::now();
            let deadline = waited + CREDIT_WAIT;
            let mut real = 0usize;
            let mut other = 0usize;
            let mut got = 0usize;
            loop {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                let batch = self.transport.drain_collect(left, 1);
                if batch.is_empty() {
                    break; // device went quiet
                }
                for f in batch {
                    got += 1;
                    if f.src == dst && f.cmd == cmd::CHUNK {
                        real += 1;
                    } else {
                        tracing::debug!(
                            stray_src = format_args!("{:#06x}", f.src),
                            stray_cmd = f.cmd,
                            stray_body = f.body.len(),
                            "set aside a non-credit frame during a write"
                        );
                        other += 1;
                        set_aside.push(f);
                    }
                }
                if real > 0 {
                    break;
                }
            }
            // How long this chunk's credit took. Measured before the mop-up sweep, which is a fixed
            // 2 ms and would otherwise smear the number that matters.
            let credit_ms = waited.elapsed();
            for f in self
                .transport
                .drain_collect(std::time::Duration::from_millis(2), 8)
            {
                got += 1;
                if f.src == dst && f.cmd == cmd::CHUNK {
                    real += 1;
                } else {
                    other += 1;
                    set_aside.push(f);
                }
            }
            real_credits += real;
            stray_frames += other;
            if n == 0 {
                first_credit_ms = credit_ms.as_millis();
            }
            worst_credit_ms = worst_credit_ms.max(credit_ms.as_millis());
            credits += got;
            // Both guards run off `real`, not `got`. A chunk answered only by a status push has not
            // been consumed by anything, and treating that as progress is what let the host get
            // ahead of the device in the first place.
            //
            // A credit that arrived, but late. The device is still answering and has not gone
            // quiet, so this is not the silence guard's case — it is the window in which the
            // device can still be rescued, if it can be rescued at all.
            slow = if real > 0 && slow_credit.is_some_and(|limit| credit_ms > limit) {
                slow + 1
            } else {
                0
            };
            // Count *consecutive* uncredited chunks, not the running total. The device batches its
            // credits — a healthy transfer can be several behind and catch up in one sweep — so a
            // cumulative deficit says "busy" as often as it says "dead". Going quiet and staying
            // quiet is the signature that actually distinguishes them.
            silent = if real == 0 { silent + 1 } else { 0 };
            tracing::debug!(
                arg,
                len = unit.len(),
                sent,
                total,
                credits,
                real,
                other,
                silent,
                credit_ms = credit_ms.as_millis(),
                slow,
                what,
                "chunked-write chunk"
            );
            // The device is answering but lagging, and on this hardware that is terminal: stop
            // here, with the next chunk still in hand. See `SLOW_CREDIT` for why this cannot fire
            // on a healthy write, and the doc comment for why standing off does not rescue one.
            if slow > 0 && n + 1 < chunks {
                tracing::error!(
                    sent,
                    total,
                    credits,
                    first_credit_ms,
                    credit_ms = credit_ms.as_millis(),
                    chunks = n + 1,
                    what,
                    "device is falling behind mid-write — stopping before we push more at it"
                );
                return Err(crate::Error::WriteStalled(format!(
                    "the pedal started falling behind {sent} of {total} bytes into {what}, so we \
                     stopped rather than push more data at it. {recovery} If the pedal has also \
                     stopped responding, power-cycle it"
                )));
            }
            // Only worth stopping while there is still data to withhold: past the last chunk the
            // blob is already in the device and quitting would just deny it the terminator.
            if silent >= MAX_SILENT_CHUNKS && n + 1 < chunks {
                tracing::error!(
                    sent,
                    total,
                    credits,
                    first_credit_ms,
                    chunks = n + 1,
                    what,
                    "device stopped acknowledging mid-write — abandoning the transfer"
                );
                return Err(crate::Error::WriteStalled(format!(
                    "the pedal stopped taking data {sent} of {total} bytes into {what}. Every \
                     write that has done this needed a power cycle to come back, so do that first. \
                     {recovery} This is a known Helix Floor fault we are still chasing; the log \
                     line above it is the useful part of a bug report"
                )));
            }
            if started.elapsed() > WRITE_BUDGET {
                tracing::error!(
                    sent,
                    total,
                    credits,
                    first_credit_ms,
                    chunks = n + 1,
                    what,
                    "transfer exceeded its wall-clock budget — abandoning it"
                );
                return Err(crate::Error::WriteStalled(format!(
                    "{what} ran past {WRITE_BUDGET:?} with {sent} of {total} bytes sent. \
                     {recovery} Power-cycle the pedal if it is unresponsive"
                )));
            }
        }
        // Terminate the transfer (empty cmd 0x08), as HX Edit does after the last data frame.
        let seq = self.next_seq(src);
        self.transport
            .send_frame(&Frame::new(src, dst, seq, cmd::CHUNK, arg, Vec::new()))?;

        // Best-effort: note whether the device echoed our txn in its apply-ACK (key 103). Not gated
        // on — a re-read by the caller is the real confirmation.
        let acks = self
            .transport
            .drain_collect(std::time::Duration::from_millis(80), 32);
        // Look in both places. The apply-ACK is `0x03ed cmd 4` — not a credit — so when it lands
        // mid-transfer the credit wait now sets it aside, and a sweep of `acks` alone would miss it
        // and report `acked=false` on a write the device plainly took.
        let acked: bool = acks
            .iter()
            .chain(set_aside.iter())
            .any(|f| reply_txn(&f.body) == Some(txn));
        // The 80 ms ack sweep catches panel pushes too — same channel, same window. Keep those.
        set_aside.extend(acks.into_iter().filter(|f| f.src == channel::STATUS.1));
        // Hand the panel mirror back now the transfer is over, in the order the device sent it.
        if !set_aside.is_empty() {
            tracing::debug!(
                frames = set_aside.len(),
                "returning status frames set aside during the write"
            );
            self.transport.requeue(set_aside);
        }
        // `worst_credit_ms` is the number to read in a field log: a completed write should show a
        // single-digit figure, and anything near SLOW_CREDIT means that write nearly died.
        tracing::info!(
            bytes = total,
            acked,
            first_credit_ms,
            worst_credit_ms,
            chunks,
            real_credits,
            stray_frames,
            what,
            "chunked write sent"
        );
        Ok(acked)
    }

    /// Write a whole preset document into the **edit buffer** (op 21). Flash is untouched until a
    /// `save_preset`.
    pub fn write_preset(&mut self, blob: Vec<u8>) -> crate::Result<()> {
        let txn = self.bump_txn();
        let tlv = Tlv::command(op::PARAM_SET, edit::write_preset(&blob, txn)).to_bytes();

        // Diagnostic: `FRETWIRE_DUMP_WRITES=<dir>` saves the exact blob we are about to send before
        // the first byte goes out, so a write that wedges the pedal can be reproduced offline from
        // the bytes that did it. Off unless the variable is set; failures here never block the write.
        if let Some(dir) = std::env::var_os("FRETWIRE_DUMP_WRITES") {
            let dir = std::path::PathBuf::from(dir);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let path = dir.join(format!("write-{stamp}-txn{txn}.bin"));
            match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &blob)) {
                Ok(()) => tracing::info!(path = %path.display(), bytes = blob.len(),
                    "dumped the op-21 blob before sending"),
                Err(e) => tracing::warn!("could not dump the op-21 blob: {e}"),
            }
        }

        // Every abort path leaves a partial preset in the edit buffer, so the read cache no longer
        // describes the device. Drop it: the next read has to come off the wire.
        match self.send_chunked_tlv(tlv, txn, "a preset write", RECOVER_PRESET) {
            Ok(_) => Ok(()),
            Err(e) => {
                self.last_raw = None;
                Err(e)
            }
        }
    }

    // ---- edit history (undo / redo / timeline jump) ------------------------------------------
    //
    // History is uniform across every edit type: a timeline of **preset blob snapshots**, any of
    // which can be restored with the op-21 whole-preset write (edit buffer only — flash untouched).
    // No per-op inverse logic. Entry 0 is the loaded state; each later entry is the state *after*
    // one edit, labeled. The cursor is the state currently in the buffer: undo/redo step it, a
    // timeline jump sets it anywhere, and a fresh edit truncates everything after it. The caller
    // (the GUI command layer) brackets each undoable edit with `edit_begin(label)`/`edit_commit()`;
    // the blobs come from `last_raw` — refreshed by every read — so snapshots cost no USB traffic.

    /// The raw preset stream from the last read, if any. Cached by every read, so this costs no
    /// USB traffic — for callers that need the undecoded bytes (diagnostics, `PresetStream`
    /// fields the editor view doesn't surface) after a `read_preset`.
    pub fn last_raw(&self) -> Option<&[u8]> {
        self.last_raw.as_deref()
    }

    /// The current edit buffer as an op-21-writable blob, from the read cache (or a fresh read).
    fn current_blob(&mut self) -> Option<Vec<u8>> {
        let raw = match &self.last_raw {
            Some(r) => r.clone(),
            None => self.read_preset_raw().ok()?,
        };
        fretwire_data::stream::PresetStream::parse(&raw)
            .ok()
            .map(|ps| ps.to_blob())
    }

    /// How many footswitch positions the loaded preset's layout has — the device's own number, and
    /// what sizes the controller ordinal space (see [`fretwire_protocol::edit::source`]).
    ///
    /// `0` when nothing is cached, which callers must read as "unknown", not as "none": it is the
    /// state before the first preset read, not a device with no switches.
    pub fn footswitch_count(&self) -> usize {
        self.last_raw
            .as_ref()
            .and_then(|raw| self.catalog.load_preset(raw).ok())
            .map_or(0, |p| p.footswitch_count)
    }

    /// The cached preset's controller-table shape — what op 37's ordinals index. See
    /// [`crate::editor::EditorPreset::assign_sources`]; differs from the footswitch layout on a
    /// POD Go. Empty (no switches) with nothing cached.
    pub fn assign_sources(&self) -> edit::source::Layout {
        self.last_raw
            .as_ref()
            .and_then(|raw| self.catalog.load_preset(raw).ok())
            .map_or_else(Default::default, |p| p.assign_sources)
    }

    /// Human name for the block at `slot` — the user label if set, else the model name — resolved
    /// from the cached pre-edit preset. Falls back to `"slot N"` when nothing is cached (or the
    /// slot is empty/structural). For history-entry labels.
    pub fn slot_label(&self, slot: i64) -> String {
        self.last_raw
            .as_ref()
            .and_then(|raw| self.catalog.load_preset(raw).ok())
            .and_then(|p| {
                p.block(slot)
                    .map(|b| b.user_label.clone().unwrap_or_else(|| b.model_name.clone()))
            })
            .unwrap_or_else(|| format!("slot {slot}"))
    }

    /// How the loaded preset names bypass footswitch `n` (one-based): `"EXP Pedal Toe"` (or the POD
    /// Go's `"EXP Toe"`) for the
    /// expression pedal's toe switch, `"FS{n}"` otherwise. See [`EditorPreset::switch_label`].
    pub fn switch_label(&self, n: i64) -> String {
        self.last_raw
            .as_ref()
            .and_then(|raw| self.catalog.load_preset(raw).ok())
            .map(|p| p.switch_label(n))
            .unwrap_or_else(|| format!("FS{n}"))
    }

    /// `"<param> — <block>"` for history labels (e.g. `"Drive — US Princess"`); falls back through
    /// progressively less specific forms when the metadata isn't resolvable.
    pub fn param_label(&self, slot: i64, paired: bool, param_index: i64) -> String {
        let block_name = self.slot_label(slot);
        let param_name = self
            .last_raw
            .as_ref()
            .and_then(|raw| self.catalog.load_preset(raw).ok())
            .and_then(|p| {
                p.block(slot).and_then(|b| {
                    let params = if paired { &b.paired_params } else { &b.params };
                    params
                        .iter()
                        .find(|q| q.index as i64 == param_index)
                        .map(|q| q.name.clone())
                })
            });
        match param_name {
            Some(n) => format!("{n} — {block_name}"),
            None => block_name,
        }
    }

    /// A model's display name by `Helix.sym` index, for labeling adds/swaps.
    pub fn model_label(&self, model_index: i64) -> String {
        self.catalog
            .model_name_by_index(model_index)
            .unwrap_or_else(|| "block".into())
    }

    /// Start an undoable edit: seed the timeline with the loaded state if empty, drop any redo
    /// branch after the cursor, and remember `label` for [`Self::edit_commit`]. Best-effort — the
    /// edit itself must never be blocked by history bookkeeping.
    pub fn edit_begin(&mut self, label: &str) {
        if self.history.is_empty() {
            match self.current_blob() {
                Some(blob) => {
                    self.history.push(HistoryEntry {
                        label: "Loaded".into(),
                        blob,
                    });
                    self.cursor = 0;
                }
                None => {
                    tracing::warn!("edit history: no preset state to seed; skipping this entry");
                    self.pending = None;
                    return;
                }
            }
        }
        self.pending = Some(label.to_string());
    }

    /// Abandon the edit [`Self::edit_begin`] opened, leaving the timeline exactly as it was. Call
    /// this when the edit failed — a refusal from the pedal, or a read that wouldn't settle.
    ///
    /// This matters more than it used to: until edit ACKs were correlated by transaction id, a
    /// refused edit usually arrived as some other frame and was reported as success, so the failure
    /// path here was rarely taken. Now that refusals actually surface, every one of them would
    /// otherwise leave a stale `pending` label behind.
    pub fn edit_abort(&mut self) {
        self.pending = None;
    }

    /// Finish an undoable edit: snapshot the (re-read) post-edit state as a new timeline entry and
    /// move the cursor to it. No-op if [`Self::edit_begin`] didn't run or the edit failed first.
    pub fn edit_commit(&mut self) {
        let Some(label) = self.pending.take() else {
            return;
        };
        let Some(blob) = self.current_blob() else {
            tracing::warn!("edit history: no post-edit state to snapshot");
            return;
        };
        // Discard the redo branch here rather than in `edit_begin`, so an edit that fails between
        // the two leaves the timeline untouched instead of eating the user's redo stack.
        self.history.truncate(self.cursor + 1);
        // If the flash-saved state lived in the discarded redo branch, no cursor matches it now.
        if self.saved_cursor.is_some_and(|i| i > self.cursor) {
            self.saved_cursor = None;
        }
        self.history.push(HistoryEntry { label, blob });
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
            // Timeline indices shifted down by one; the saved marker moves with them (or falls off).
            self.saved_cursor = match self.saved_cursor {
                Some(i) if i > 0 => Some(i - 1),
                _ => None,
            };
        }
        self.cursor = self.history.len() - 1;
    }

    /// Steps available behind the cursor (enables the Undo button).
    pub fn undo_depth(&self) -> usize {
        self.cursor
    }

    /// Steps available ahead of the cursor (enables the Redo button).
    pub fn redo_depth(&self) -> usize {
        self.history.len().saturating_sub(self.cursor + 1)
    }

    /// The timeline's labels, oldest first, and the cursor — for the GUI's history pane.
    pub fn history_labels(&self) -> Vec<String> {
        self.history.iter().map(|e| e.label.clone()).collect()
    }

    pub fn history_cursor(&self) -> usize {
        self.cursor
    }

    /// Drop all history — call when the editing context changes (e.g. switching preset).
    pub fn clear_history(&mut self) {
        self.history.clear();
        self.cursor = 0;
        self.pending = None;
        // A fresh context means the buffer was just (re)loaded from flash — clean.
        self.saved_cursor = Some(0);
    }

    /// `true` when the edit buffer differs from what's saved in flash — i.e. the history cursor
    /// has moved off the last saved state. Tracks **history-bracketed** edits (everything the GUI
    /// does); direct un-bracketed sends (CLI probes) and device-panel edits don't register.
    pub fn dirty(&self) -> bool {
        self.saved_cursor != Some(self.cursor)
    }

    /// Jump the edit buffer to timeline entry `index` (op-21 write of that snapshot) — the primitive
    /// behind undo, redo, history-pane clicks, and A/B compare. Pure navigation: no entry is added
    /// or removed, so jumping around is free of side effects until the next edit truncates the
    /// future. Errors (cursor unmoved) on a bad index or write failure. Re-reads and returns.
    pub fn history_jump(&mut self, index: usize) -> crate::Result<EditorPreset> {
        if index >= self.history.len() {
            return Err(fretwire_data::Error::Stream(format!(
                "no history entry {index} (have {})",
                self.history.len()
            ))
            .into());
        }
        if index == self.cursor {
            return self.read_preset();
        }
        self.write_preset(self.history[index].blob.clone())?;
        self.cursor = index;
        self.read_preset()
    }

    /// Step back one timeline entry.
    pub fn undo(&mut self) -> crate::Result<EditorPreset> {
        if self.cursor == 0 {
            return Err(fretwire_data::Error::Stream("nothing to undo".into()).into());
        }
        self.history_jump(self.cursor - 1)
    }

    /// Step forward one timeline entry.
    pub fn redo(&mut self) -> crate::Result<EditorPreset> {
        if self.cursor + 1 >= self.history.len() {
            return Err(fretwire_data::Error::Stream("nothing to redo".into()).into());
        }
        self.history_jump(self.cursor + 1)
    }

    /// Change the parallel **split node** at `split_slot` to a different split type (`model_index`
    /// from [`crate::editor::SPLIT_TYPES`]) via swap-model (op 40) — surgical/FS-safe. The device
    /// resets the node's params to the new type's defaults, as with any model swap. Re-reads and
    /// returns the new preset.
    pub fn set_split_type(
        &mut self,
        split_slot: i64,
        model_index: i64,
    ) -> crate::Result<EditorPreset> {
        self.swap_model(split_slot, model_index, -1)?;
        self.read_preset()
    }

    /// Move the block at `src_slot` to the other signal-path row at insertion index `pos` among that
    /// row's blocks: into the **parallel/bottom (B)** row when `parallel` is true, or back to the
    /// **series/top (A)** row otherwise. `pos` is how many of the target row's blocks precede the drop
    /// point (`0` = front of the row, `n` = end) — so the block lands where it was dropped, not at the
    /// first free slot. The **column it lands in decides the split/mixer positions**: the device
    /// recomputes them (verified — a low column pulls the split earlier, a high column leaves it put),
    /// so targeting the dropped position gives the routing the user drew. `move_block` (op 43) is
    /// surgical (footswitch-safe); the device activates/retires the split as needed. Re-reads and
    /// returns the preset.
    pub fn move_block_to_row(
        &mut self,
        src_slot: i64,
        parallel: bool,
        pos: usize,
    ) -> crate::Result<EditorPreset> {
        use fretwire_data::stream::{PresetStream, slot_kind, split_wire_slot};
        let raw = self.read_preset_raw()?;
        let ps = PresetStream::parse(&raw)?;
        // Plan in wire space (`dsp * 20 + index`) against the source block's own DSP, so this works
        // on either DSP of a Floor rather than silently planning against DSP 0.
        let (dsp, _) = split_wire_slot(src_slot);
        let blocks = ps.dsp_blocks(dsp);
        let base = blocks.first().map(|b| b.wire_slot()).unwrap_or(0);
        let split_slot = blocks
            .iter()
            .find(|b| b.kind == slot_kind::SPLIT)
            .map(|b| b.wire_slot() as usize)
            .ok_or_else(|| {
                fretwire_data::Error::Stream("no split node in the preset grid".into())
            })?;
        let mixer_slot = blocks
            .iter()
            .find(|b| b.kind == slot_kind::MIXER)
            .map(|b| b.wire_slot() as usize)
            .unwrap_or(base as usize + blocks.len());
        // The target row's slot window (exclusive of the structural nodes): bottom = between split and
        // mixer; top = before the split node.
        let (lo, hi) = if parallel {
            (split_slot, mixer_slot)
        } else {
            (base as usize, split_slot)
        };
        // Blocks already in that window, and its empty slots — both in slot order.
        let occ: Vec<usize> = blocks
            .iter()
            .filter(|b| {
                let s = b.wire_slot() as usize;
                b.kind == slot_kind::EFFECT && s > lo && s < hi && b.wire_slot() != src_slot
            })
            .map(|b| b.wire_slot() as usize)
            .collect();
        let free: Vec<usize> = blocks
            .iter()
            .filter(|b| {
                let s = b.wire_slot() as usize;
                b.kind == slot_kind::EMPTY && s > lo && s < hi
            })
            .map(|b| b.wire_slot() as usize)
            .collect();
        let no_slot = || {
            let row = if parallel { "parallel" } else { "series" };
            fretwire_data::Error::Stream(format!("no free slot in the {row} row"))
        };
        let (moves, target) = if parallel {
            // Parallel (B) row: bubble the suffix right so a front insert anchors the section's left
            // edge — the device then leaves the split (and common-before blocks) where they are.
            plan_row_insert(&occ, &free, pos).ok_or_else(no_slot)?
        } else {
            // Top (A/common) row: drop into the free slot **between** the neighboring blocks, so the
            // block lands in the region it was dropped in and no block is bubbled across the split or
            // mixer boundary (which would silently re-classify it A ↔ common). `usize::MAX` = end.
            let pos = pos.min(occ.len());
            let lower = if pos == 0 { lo } else { occ[pos - 1] };
            let upper = if pos < occ.len() { occ[pos] } else { hi };
            let target = free
                .iter()
                .copied()
                .find(|&s| s > lower && s < upper)
                .or_else(|| free.iter().copied().find(|&s| s > lower))
                .or_else(|| free.first().copied())
                .ok_or_else(no_slot)?;
            (Vec::new(), target)
        };
        let occupied: std::collections::BTreeSet<usize> = blocks
            .iter()
            .filter(|b| b.kind != slot_kind::EMPTY)
            .map(|b| b.wire_slot() as usize)
            .collect();
        self.apply_row_moves(moves, src_slot, target as i64, occupied)?;
        self.read_preset()
    }

    /// Move `src_slot` into the **common (pre-split) section, just before the split** on a split
    /// preset. Places it at the rightmost common-before slot, shifting the existing common blocks
    /// **left** (`plan_insert_right_end`) so the split's column — and thus the whole parallel section
    /// — stays anchored. Re-reads and returns the preset.
    pub fn move_before_split(&mut self, src_slot: i64) -> crate::Result<EditorPreset> {
        use fretwire_data::stream::{PresetStream, slot_kind, split_wire_slot};
        let raw = self.read_preset_raw()?;
        let ps = PresetStream::parse(&raw)?;
        // Wire space, against the source block's own DSP (see `move_block_to_row`).
        let (dsp, _) = split_wire_slot(src_slot);
        let blocks = ps.dsp_blocks(dsp);
        let base = blocks.first().map(|b| b.wire_slot()).unwrap_or(0) as usize;
        // The split's signal-flow *column*; on the top row column == local index, so the wire slot
        // that column corresponds to is `base + split_pos`.
        let split_pos = ps
            .dsp_structural_node_pos(dsp, slot_kind::SPLIT)
            .ok_or_else(|| fretwire_data::Error::Stream("preset is not split".into()))?
            as usize;
        let split_wire = base + split_pos;
        // Common-before window = top slots below the split column.
        let occ: Vec<usize> = blocks
            .iter()
            .filter(|b| {
                let s = b.wire_slot() as usize;
                b.kind == slot_kind::EFFECT && s < split_wire && b.wire_slot() != src_slot
            })
            .map(|b| b.wire_slot() as usize)
            .collect();
        let free: Vec<usize> = blocks
            .iter()
            .filter(|b| {
                let s = b.wire_slot() as usize;
                b.kind == slot_kind::EMPTY && s > base && s < split_wire
            })
            .map(|b| b.wire_slot() as usize)
            .collect();
        let (moves, target) = plan_insert_right_end(&occ, &free, split_wire)
            .ok_or_else(|| fretwire_data::Error::Stream("no free slot before the split".into()))?;
        let occupied: std::collections::BTreeSet<usize> = blocks
            .iter()
            .filter(|b| b.kind != slot_kind::EMPTY)
            .map(|b| b.wire_slot() as usize)
            .collect();
        self.apply_row_moves(moves, src_slot, target as i64, occupied)?;
        self.read_preset()
    }

    /// Place the block at `src_slot` into the exact grid slot `dst_slot` — one op-43 move (the device
    /// recomputes the split/mixer columns from where blocks land). `dst_slot` must be empty:
    /// [`Self::apply_row_moves`]' guard refuses moving onto an occupied slot (op 43 would overwrite
    /// the block there). This is the primitive behind the routing grid — every cell is one exact
    /// slot, so a drop is a single move. Re-reads and returns the preset.
    pub fn place_block(&mut self, src_slot: i64, dst_slot: i64) -> crate::Result<EditorPreset> {
        use fretwire_data::stream::{PresetStream, slot_kind, split_wire_slot};
        if src_slot == dst_slot {
            return self.read_preset();
        }
        let (dsp, _) = split_wire_slot(src_slot);
        if split_wire_slot(dst_slot).0 != dsp {
            return Err(
                fretwire_data::Error::Stream("can't move a block between DSPs".into()).into(),
            );
        }
        let raw = self.read_preset_raw()?;
        let ps = PresetStream::parse(&raw)?;
        // Everything that isn't an empty slot is "occupied" — incl. the split/mixer nodes, so a drop
        // can never land on a structural node either. Wire slots, so the guard matches the ops.
        let occupied: std::collections::BTreeSet<usize> = ps
            .dsp_blocks(dsp)
            .iter()
            .filter(|b| b.kind != slot_kind::EMPTY)
            .map(|b| b.wire_slot() as usize)
            .collect();
        self.apply_row_moves(Vec::new(), src_slot, dst_slot, occupied)?;
        self.read_preset()
    }

    /// Insert the block at `src_slot` **before or after** the occupied `dst_slot` (a drop on a
    /// block's left/right half in the grid), shifting neighbors to make room — the occupied-drop
    /// counterpart of [`place_block`], with HX Edit's insert semantics rather than swap/overwrite.
    ///
    /// Within the same row this is a [`plan_reorder`] bubble (park src in a scratch empty slot,
    /// shift the between-blocks one step, drop src into the freed slot — the row's occupied slot
    /// *set* is unchanged). Across rows it's a [`plan_row_insert`] into the destination row (shift
    /// the suffix right into free slots), then the cross-row move. All single guarded op-43s.
    /// Re-reads once and returns the preset.
    pub fn insert_block(
        &mut self,
        src_slot: i64,
        dst_slot: i64,
        before: bool,
    ) -> crate::Result<EditorPreset> {
        use fretwire_data::stream::{DSP_SLOT_STRIDE, PresetStream, slot_kind, split_wire_slot};
        if src_slot == dst_slot {
            return self.read_preset();
        }
        let (dsp, _) = split_wire_slot(src_slot);
        if split_wire_slot(dst_slot).0 != dsp {
            return Err(
                fretwire_data::Error::Stream("can't move a block between DSPs".into()).into(),
            );
        }
        let base = dsp as i64 * DSP_SLOT_STRIDE;
        let raw = self.read_preset_raw()?;
        let ps = PresetStream::parse(&raw)?;
        let blocks = ps.dsp_blocks(dsp);
        for s in [src_slot, dst_slot] {
            if !blocks
                .iter()
                .any(|b| b.wire_slot() == s && b.kind == slot_kind::EFFECT)
            {
                return Err(fretwire_data::Error::Stream(format!("slot {s} has no block")).into());
            }
        }
        // The fixed topology's row windows, in wire slots: top row base+1..=base+8, row B
        // base+11..=base+18 (the nodes at base+0/9/10/19 bound them).
        let row_of = |s: i64| {
            let local = s - base;
            if (11..=18).contains(&local) {
                (base + 11, base + 18)
            } else {
                (base + 1, base + 8)
            }
        };
        let (lo, hi) = row_of(dst_slot);
        let same_row = row_of(src_slot) == (lo, hi);
        // The destination row's blocks and empties, in slot order (src excluded from `occ` so
        // insertion positions are counted among the blocks that will surround it).
        let occ: Vec<usize> = blocks
            .iter()
            .filter(|b| {
                b.kind == slot_kind::EFFECT
                    && (lo..=hi).contains(&b.wire_slot())
                    && b.wire_slot() != src_slot
            })
            .map(|b| b.wire_slot() as usize)
            .collect();
        // `row_of` encodes the HX family's fixed windows. A device whose chain lays its blocks out
        // differently — the POD Go puts all ten in one row, so slots 9/10 hold blocks where the HX
        // has bounding nodes — lands a real block outside every window, and this used to panic.
        // Refuse it instead: the destination row is not one whose insert semantics we've measured.
        // [issue #15]
        let Some(dst_pos) = occ.iter().position(|&s| s as i64 == dst_slot) else {
            return Err(fretwire_data::Error::Stream(format!(
                "slot {dst_slot} is outside this device's known row layout —                  insert is only mapped for the HX chain"
            ))
            .into());
        };
        let pos = if before { dst_pos } else { dst_pos + 1 };

        if same_row {
            // Order-position reorder through a scratch slot (prefer one in this row so the split
            // topology never transiently changes; any empty slot works).
            let with_src: Vec<usize> = blocks
                .iter()
                .filter(|b| b.kind == slot_kind::EFFECT && (lo..=hi).contains(&b.wire_slot()))
                .map(|b| b.wire_slot() as usize)
                .collect();
            let Some(from_pos) = with_src.iter().position(|&s| s as i64 == src_slot) else {
                return Err(fretwire_data::Error::Stream(format!(
                    "slot {src_slot} is outside this device's known row layout —                      insert is only mapped for the HX chain"
                ))
                .into());
            };
            let scratch = blocks
                .iter()
                .filter(|b| b.kind == slot_kind::EMPTY)
                .map(|b| b.wire_slot() as usize)
                .min_by_key(|&s| {
                    if (lo..=hi).contains(&(s as i64)) {
                        0
                    } else {
                        1
                    }
                })
                .ok_or_else(|| {
                    fretwire_data::Error::Stream("no empty slot to reorder through".into())
                })?;
            // `pos` is the insertion index among the *other* blocks (src excluded from `occ`), which
            // is exactly src's final order index — plan_reorder's `to`. (No −1 adjustment here:
            // that applies only when the drop gap is counted over the src-included list, as in
            // `reorder_block`.)
            let to_pos = pos.min(with_src.len().saturating_sub(1));
            for (a, b) in plan_reorder(&with_src, scratch, from_pos, to_pos) {
                let t1 = self.bump_txn();
                self.send_edit(edit::begin_structural(a as i64, t1))?;
                let t2 = self.bump_txn();
                self.send_edit(edit::move_block(a as i64, b as i64, t2))?;
            }
        } else {
            let free: Vec<usize> = blocks
                .iter()
                .filter(|b| b.kind == slot_kind::EMPTY && (lo..=hi).contains(&b.wire_slot()))
                .map(|b| b.wire_slot() as usize)
                .collect();
            let (moves, target) = plan_row_insert(&occ, &free, pos).ok_or_else(|| {
                fretwire_data::Error::Stream("no free slot in the destination row".into())
            })?;
            let occupied: std::collections::BTreeSet<usize> = blocks
                .iter()
                .filter(|b| b.kind != slot_kind::EMPTY)
                .map(|b| b.wire_slot() as usize)
                .collect();
            self.apply_row_moves(moves, src_slot, target as i64, occupied)?;
        }
        self.read_preset()
    }

    /// Run a planned sequence of op-43 moves (each preceded by op-78), then move `src_slot` into
    /// `target`. **Refuses any move onto an occupied slot** (op 43 would overwrite/destroy the block
    /// there), aborting instead — a backstop so a planner bug can never delete a block. `occupied` is
    /// the live occupancy at the start; it's updated as moves apply.
    fn apply_row_moves(
        &mut self,
        moves: Vec<(usize, usize)>,
        src_slot: i64,
        target: i64,
        mut occupied: std::collections::BTreeSet<usize>,
    ) -> crate::Result<()> {
        let guard =
            |occupied: &std::collections::BTreeSet<usize>, dst: usize| -> crate::Result<()> {
                if occupied.contains(&dst) {
                    Err(fretwire_data::Error::Stream(format!(
                        "refusing move onto occupied slot {dst} (would delete a block)"
                    ))
                    .into())
                } else {
                    Ok(())
                }
            };
        for (from, to) in moves {
            guard(&occupied, to)?;
            occupied.remove(&from);
            occupied.insert(to);
            let t1 = self.bump_txn();
            self.send_edit(edit::begin_structural(from as i64, t1))?;
            let t2 = self.bump_txn();
            self.send_edit(edit::move_block(from as i64, to as i64, t2))?;
        }
        guard(&occupied, target as usize)?;
        let t1 = self.bump_txn();
        self.send_edit(edit::begin_structural(src_slot, t1))?;
        let t2 = self.bump_txn();
        self.send_edit(edit::move_block(src_slot, target, t2))?;
        Ok(())
    }

    /// Append a block to the end of the serial chain: add `model_index` (with `paired_index`, `-1`
    /// for none) at the first empty slot **after** the last occupied block, via the surgical op 39
    /// (the device fills the new block's default params, and footswitch bindings are preserved).
    /// Re-reads and returns the new preset. The user can then drag it into position. Returns an error
    /// if the chain has no free slot.
    pub fn add_block_append(
        &mut self,
        model_index: i64,
        paired_index: i64,
    ) -> crate::Result<EditorPreset> {
        use fretwire_data::stream::{PresetStream, slot_kind};
        let raw = self.read_preset_raw()?;
        let ps = PresetStream::parse(&raw)?;
        let blocks = ps.dsp_blocks(0);
        // On a split preset, "append" means the end of the **series (row A)** row — the slots before
        // the split node. Prefer the first empty row-A slot after the last row-A block; fall back to
        // any empty row-A slot, then any empty slot at all (row B), so it never fails when A is full.
        let split_idx = blocks
            .iter()
            .find(|b| b.kind == slot_kind::SPLIT)
            .map(|b| b.index);
        let in_row_a = |idx: usize| split_idx.is_none_or(|s| idx < s);
        let series_last = blocks
            .iter()
            .filter(|b| b.kind == slot_kind::EFFECT && in_row_a(b.index))
            .map(|b| b.index)
            .max()
            .unwrap_or(0);
        let target = blocks
            .iter()
            .find(|b| b.kind == slot_kind::EMPTY && in_row_a(b.index) && b.index > series_last)
            .or_else(|| {
                blocks
                    .iter()
                    .find(|b| b.kind == slot_kind::EMPTY && in_row_a(b.index))
            })
            .or_else(|| blocks.iter().find(|b| b.kind == slot_kind::EMPTY))
            .map(|b| b.index as i64)
            .ok_or_else(|| fretwire_data::Error::Stream("no free slot to add a block".into()))?;
        self.add_block(target, model_index, paired_index)?;
        self.read_preset_settled(target)
    }

    /// Move a structural node's signal-flow **column position** along the top row — `kind` 2 = split,
    /// 3 = mixer (`slot_kind::{SPLIT, MIXER}`). Repositioning the split/join points is what
    /// re-classifies top-row blocks between common-before (`col < split_pos`), path A
    /// (`split_pos ≤ col < mixer_pos`) and common-after (`col ≥ mixer_pos`) without moving any block.
    ///
    /// There is no surgical op for this — the position is the node holder's key 13 in the preset
    /// data — so it goes through the **op-21 whole-preset write** (edit buffer only, like every op-21;
    /// persist with `save_preset`). Guards keep the topology coherent before writing: the bracket
    /// must still enclose every occupied row-B column, and split < mixer. The device honors a
    /// written position verbatim — verified live 2026-07-06 (drag ⋔/⋉ in the GUI; the re-read and
    /// the pedal's own routing display both follow). [solid]
    pub fn set_node_pos(&mut self, dsp: usize, kind: i64, pos: i64) -> crate::Result<EditorPreset> {
        use fretwire_data::stream::{PresetStream, slot_kind};
        if kind != slot_kind::SPLIT && kind != slot_kind::MIXER {
            return Err(
                fretwire_data::Error::Stream(format!("not a movable node kind: {kind}")).into(),
            );
        }
        let raw = self.read_preset_raw()?;
        let mut ps = PresetStream::parse(&raw)?;
        if !ps.dsp_is_split(dsp) {
            return Err(fretwire_data::Error::Stream(format!("DSP {dsp} is not split")).into());
        }
        let other_kind = if kind == slot_kind::SPLIT {
            slot_kind::MIXER
        } else {
            slot_kind::SPLIT
        };
        let other = ps
            .dsp_structural_node_pos(dsp, other_kind)
            .ok_or_else(|| fretwire_data::Error::Stream("missing peer node position".into()))?;
        // Occupied row-B columns (grid row 1) — the bracket must keep enclosing them.
        let b_cols: Vec<i64> = ps
            .dsp_grid(dsp)
            .iter()
            .filter(|c| c.row == 1 && c.occupied)
            .map(|c| c.column)
            .collect();
        // Structural range only: the split stays left of the mixer, the mixer right of the split,
        // and both within the 8-wide grid (column 9 — just past the last — is the mixer's far
        // right). Enclosing the occupied B row is **not** enforced.
        //
        // It used to be, and that guard was ours, not the device's. Op 43 will move a loop block
        // clean out past the mixer column, and the pedal saves it and plays it —
        // `somehinged3_var1.bin` is a Floor preset with the mixer before column 3 and both loop
        // blocks at columns 3 and 4. Refusing to move a node into the same arrangement the device
        // reaches by another route blocked the tester three times in one evening (the mixer between
        // blocks 1 and 2, twice; the split after block 3). Warn and send it. [2026-08-02]
        let (lo, hi) = if kind == slot_kind::SPLIT {
            (1, other - 1)
        } else {
            (other + 1, 9)
        };
        if pos < lo || pos > hi {
            return Err(fretwire_data::Error::Stream(format!(
                "node position {pos} out of range {lo}..={hi} (the split stays left of the mixer)"
            ))
            .into());
        }
        let strays: Vec<i64> = b_cols
            .iter()
            .copied()
            .filter(|&c| {
                let (sp, mp) = if kind == slot_kind::SPLIT {
                    (pos, other)
                } else {
                    (other, pos)
                };
                c < sp || c >= mp
            })
            .collect();
        if !strays.is_empty() {
            tracing::warn!(
                ?strays,
                pos,
                kind,
                "moving this node leaves row-B blocks outside the bracket — the device accepts \
                 that, but say so in case it turns out to matter"
            );
        }
        if !ps.set_dsp_node_pos(dsp, kind, pos) {
            return Err(
                fretwire_data::Error::Stream("node holder not found in preset".into()).into(),
            );
        }
        self.write_preset(ps.to_blob())?;
        self.read_preset()
    }

    /// Set or clear a footswitch's **custom label** (zero-based switch, wire numbering — the same
    /// number `assign_bypass_to_switch` takes). `None` clears. There is no known surgical op for
    /// this — HX Edit's ops 58-62 are undecoded and probing them wedges the device — but the label
    /// is just layout-entry key `14` behind gate `13`, so it goes through the **op-21 whole-preset
    /// write** (edit buffer only; persist with `save_preset`). Op 33 confirms a landed write
    /// without a re-read. [solid — live HX Stomp 2026-08-27]
    ///
    /// Errors when the switch has no bindings: the label rides the binding entries, so an unbound
    /// switch has nowhere to carry one.
    pub fn set_switch_label(
        &mut self,
        switch: usize,
        label: Option<&str>,
    ) -> crate::Result<EditorPreset> {
        self.edit_switch(switch, |ps| ps.set_switch_label(switch, label))
    }

    /// Set or clear a footswitch's **custom LED colour** (layout-entry key `16` behind gate `15`;
    /// op 33's top-level `66`). The value is the palette index the tones call `@fs_customcolor`,
    /// not `0xRRGGBB`. Same route and constraints as [`Self::set_switch_label`].
    pub fn set_switch_color(
        &mut self,
        switch: usize,
        color: Option<i64>,
    ) -> crate::Result<EditorPreset> {
        self.edit_switch(switch, |ps| ps.set_switch_color(switch, color))
    }

    /// Set a footswitch's **type**: momentary (the bypass follows the switch while it is held)
    /// or latching. Layout-entry key `12`, the tones' `@fs_momentary`; op 33 mirrors it as `65`.
    /// Same route and constraints as [`Self::set_switch_label`].
    pub fn set_switch_momentary(
        &mut self,
        switch: usize,
        momentary: bool,
    ) -> crate::Result<EditorPreset> {
        self.edit_switch(switch, |ps| ps.set_switch_momentary(switch, momentary))
    }

    fn edit_switch(
        &mut self,
        switch: usize,
        edit: impl FnOnce(&mut fretwire_data::stream::PresetStream) -> bool,
    ) -> crate::Result<EditorPreset> {
        let raw = self.read_preset_raw()?;
        let mut ps = fretwire_data::stream::PresetStream::parse(&raw)?;
        if !edit(&mut ps) {
            return Err(fretwire_data::Error::Stream(format!(
                "switch {switch} has no bindings — bind a block first, the label/colour ride the bindings"
            ))
            .into());
        }
        self.write_preset(ps.to_blob())?;
        self.read_preset()
    }

    /// **Probe:** read the current preset and write it straight back **unchanged** via op 21, then
    /// re-read. Exercises the serializer + chunked write end-to-end without altering anything — the
    /// safe first hardware test of the op-21 path. If the re-read matches, the foundation works
    /// (incl. the device tolerating our re-encoded blob's now-stale header).
    pub fn rewrite_preset_unchanged(&mut self) -> crate::Result<EditorPreset> {
        let raw = self.read_preset_raw()?;
        let ps = fretwire_data::stream::PresetStream::parse(&raw)?;
        self.write_preset(ps.to_blob())?;
        self.read_preset()
    }

    /// Tell the pedal which block the editor has selected (op 78 on `slot`), so the panel's
    /// View-mode cursor follows the GUI the way it follows HX Edit.
    ///
    /// Op 78 is the begin-structural marker we already send ahead of a move/add/delete, and HX Edit
    /// also sends it **bare** when a block is selected — with no operation behind it, it is purely
    /// that: the device moves its cursor and answers `{103: 0, 104: nil}`. Nothing is written.
    /// [solid — live on an HX Stomp 2026-09-13, issue #21: op 78 on slots 2, 5, 7 walked the panel
    /// to Bucket Brigade, US Princess, Dynamic Hall in turn.]
    ///
    /// Does **not** re-read — the preset is unchanged, and selection happens on every click.
    pub fn select_block(&mut self, slot: i64) -> crate::Result<()> {
        let txn = self.bump_txn();
        self.send_edit(edit::begin_structural(slot, txn))?;
        Ok(())
    }

    /// Delete the block at `slot` (op 28 — **surgical**). HX Edit precedes the delete with a
    /// begin-structural marker (op 78), which we mirror; both ride the edit channel. Unlike the old
    /// whole-preset-write approach (op 21), this **preserves the footswitch layout** of the remaining
    /// blocks — the device drops only the deleted block's own binding, exactly as HX Edit does.
    /// Re-reads and returns the new preset.
    pub fn delete_block(&mut self, slot: i64) -> crate::Result<EditorPreset> {
        let t1 = self.bump_txn();
        self.send_edit(edit::begin_structural(slot, t1))?;
        let t2 = self.bump_txn();
        self.send_edit(edit::delete_block(slot, t2))?;
        self.read_preset()
    }

    /// Wipe the loaded preset back to empty: every block deleted, every snapshot name back to the
    /// device's default. **Edit buffer only** — the stored preset is untouched until a
    /// `save_preset`, so an accidental clear costs a preset reload.
    ///
    /// Built from the **surgical** ops (op 78 + op 28 per block, op 89 per snapshot) rather than an
    /// op-21 write of a blank document, and it turns out nothing else is needed. Both measured on
    /// an HX Stomp, 2026-08-26:
    ///
    /// * Deleting a block takes its assignments with it — the key-`4` parameter controller entry
    ///   *and* the key `3 → 8` footswitch binding both read back `nil` afterwards — so there is
    ///   nothing left for an explicit unassign pass to do.
    /// * A split preset **collapses to serial on its own** when its last row-B block goes, so the
    ///   split/mixer nodes need no handling either.
    ///
    /// Snapshot names are the one thing that survives an empty chain — per-preset text no block
    /// owns — so they are renamed back explicitly.
    ///
    /// What this deliberately does **not** touch: the preset's tempo, its input/output node
    /// settings (gate, level, pan) and the rest of key `5`. Two factory-blank slots read off the
    /// same pedal disagree on those, so there is no single "cleared" value to restore them to.
    ///
    /// Discard the edit buffer: reload the current preset as last saved.
    ///
    /// **A `goto` to the slot the device is already on is a real reload, not a no-op** [solid —
    /// live HX Stomp, 2026-08-27: make an edit, re-select the same slot, and the re-read buffer
    /// is byte-identical to the flash copy]. So this is the pedal's own switch-away-and-back
    /// gesture without visiting another preset — nothing else ever enters the signal path.
    pub fn revert_preset(&mut self) -> crate::Result<EditorPreset> {
        let info = self.read_identity()?.ok_or_else(|| {
            fretwire_data::Error::Stream("the device did not report a current preset".into())
        })?;
        self.goto_preset(info.bank, info.index)?;
        self.read_preset()
    }

    /// One read at the end rather than one per delete. Returns the emptied preset.
    pub fn clear_preset(&mut self) -> crate::Result<EditorPreset> {
        use fretwire_data::stream::{PresetStream, slot_kind};
        let raw = self.read_preset_raw()?;
        let ps = PresetStream::parse(&raw)?;

        let occupied: Vec<i64> = ps
            .blocks()
            .iter()
            .filter(|b| matches!(b.kind, slot_kind::EFFECT | slot_kind::LOOPER))
            .map(|b| b.wire_slot())
            .collect();
        tracing::info!(blocks = occupied.len(), "clearing the preset");
        for slot in occupied {
            let t1 = self.bump_txn();
            self.send_edit(edit::begin_structural(slot, t1))?;
            let t2 = self.bump_txn();
            self.send_edit(edit::delete_block(slot, t2))?;
        }

        let (_, names) = ps.snapshots();
        for (index, name) in names.iter().enumerate() {
            let default = crate::editor::default_snapshot_name(index);
            if *name != default {
                self.rename_snapshot(index as i64, &default)?;
            }
        }

        self.read_preset()
    }

    /// Reorder a block within the serial chain: move the block at `src_slot` so it lands at order
    /// position `gap` among the serial blocks (`gap` = how many blocks precede the drop point;
    /// `0` = front, `n` = end), shifting the others to make room. Since op 43 only relocates a block
    /// into an **empty** slot, this is realized as a sequence of single moves bubbling through a
    /// spare empty slot — each preceded by op 78 — exactly as HX Edit does. Re-reads once at the end
    /// and returns the new preset. Serial presets only for now (errors on a split preset).
    pub fn reorder_block(&mut self, src_slot: i64, gap: usize) -> crate::Result<EditorPreset> {
        use fretwire_data::stream::{PresetStream, slot_kind, split_wire_slot};
        let (dsp, _) = split_wire_slot(src_slot);
        let raw = self.read_preset_raw()?;
        let ps = PresetStream::parse(&raw)?;
        if ps.dsp_is_split(dsp) {
            return Err(fretwire_data::Error::Stream(
                "reordering on split (parallel) presets isn't supported yet".into(),
            )
            .into());
        }
        let blocks = ps.dsp_blocks(dsp); // this DSP's 20 slots, in index order
        let occupied: Vec<usize> = blocks
            .iter()
            .filter(|b| b.kind == slot_kind::EFFECT)
            .map(|b| b.wire_slot() as usize)
            .collect();
        let from_pos = occupied
            .iter()
            .position(|&s| s as i64 == src_slot)
            .ok_or_else(|| {
                fretwire_data::Error::Stream("source slot is not an effect block".into())
            })?;
        let scratch = blocks
            .iter()
            .find(|b| b.kind == slot_kind::EMPTY)
            .map(|b| b.wire_slot() as usize)
            .ok_or_else(|| {
                fretwire_data::Error::Stream("no empty slot to reorder through".into())
            })?;

        let n = occupied.len();
        // The drop gap (blocks-before-drop) maps to a final order position. Removing the dragged
        // block shifts later positions down by one, so a gap past it lands one slot earlier.
        let to_pos = if gap > from_pos { gap - 1 } else { gap }.min(n.saturating_sub(1));

        for (a, b) in plan_reorder(&occupied, scratch, from_pos, to_pos) {
            let t1 = self.bump_txn();
            self.send_edit(edit::begin_structural(a as i64, t1))?;
            let t2 = self.bump_txn();
            self.send_edit(edit::move_block(a as i64, b as i64, t2))?;
        }
        self.read_preset()
    }

    /// Rename a snapshot (op 89). `index` is 0-based, as `read_preset` reports `snapshot_names`.
    pub fn rename_snapshot(&mut self, index: i64, name: &str) -> crate::Result<()> {
        let txn = self.bump_txn();
        let body = edit::rename_snapshot(index, name, txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// The input node's source on `dsp` (`@input`, node key `5`), as the preset stores it.
    pub fn input_source(&mut self, dsp: usize) -> crate::Result<Option<i64>> {
        let raw = self.read_preset_raw()?;
        Ok(fretwire_data::stream::PresetStream::parse(&raw)?.dsp_input_source(dsp))
    }

    /// Route `dsp`'s input node to `source` with op 42 (`{98: slot, 51: source}`), the write HX
    /// Edit sends on a Helix LT. Edit buffer only. Returns the source read back afterwards, which
    /// is the only confirmation: on a Stomp this op is a [hypothesis] until it reads back.
    pub fn set_input_source(&mut self, dsp: usize, source: i64) -> crate::Result<Option<i64>> {
        let slot = (dsp * 20) as i64;
        let txn = self.bump_txn();
        self.send_edit(edit::set_input(slot, source, txn))?;
        self.input_source(dsp)
    }

    /// Set a global/input setting (op 25, `{118: id, 119: value}`) — not block-addressed. The id
    /// space is only partly mapped, so this is mainly a live-probe primitive for now (id 134 is a
    /// 3-state input setting). Not a flash write; recoverable.
    pub fn set_setting(&mut self, id: i64, value: i64) -> crate::Result<()> {
        let txn = self.bump_txn();
        let body = edit::set_setting(id, value, txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Write device setting `id`, matching the **type the device already holds** (op 24 then 25).
    ///
    /// Settings are typed, and a write of the wrong type is refused with `-3` — tempo is an `f32`,
    /// so [`Self::set_setting`]'s integer could never set it. This reads the current value first
    /// and sends `value` back as whatever type came out: a bool for a bool, a rounded integer for
    /// an integer, an `f32` for a float.
    ///
    /// Returns the value the device reports afterwards, which is the only real confirmation.
    pub fn set_setting_num(
        &mut self,
        id: i64,
        value: f64,
    ) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        use fretwire_data::rmpv::Value;
        let current = self.read_setting(id)?.ok_or_else(|| {
            fretwire_data::Error::Stream(format!(
                "setting {id} has no value to match a type against — the device may not implement it"
            ))
        })?;
        let typed = match &current {
            Value::Boolean(_) => Value::from(value != 0.0),
            Value::Integer(_) => Value::from(value.round() as i64),
            Value::F32(_) | Value::F64(_) => Value::F32(value as f32),
            other => {
                return Err(fretwire_data::Error::Stream(format!(
                    "setting {id} holds {other}, which this does not know how to write"
                ))
                .into());
            }
        };
        let txn = self.bump_txn();
        self.send_edit(edit::set_setting_value(id, typed, txn))?;
        self.read_setting(id)
    }

    /// Read device setting `id` (op 24). **Reads only.**
    ///
    /// Settings are a flat numbered namespace, not a structured document — this is the read half of
    /// [`Self::set_setting`], and the thing whose absence made the globals area look
    /// capture-blocked for months. Returns the raw value: the id space is only partly mapped, and
    /// the types vary (bool, int, float), so callers get what the device said.
    ///
    /// `Ok(None)` means the device answered without a value — an id it does not implement.
    pub fn read_setting(&mut self, id: i64) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        let txn = self.bump_txn();
        let ack = self.send_edit(edit::read_setting(id, txn))?;
        Ok(Self::reply_payload(&ack.body)
            .as_ref()
            .and_then(|p| fretwire_data::stream::map_get(p, 119))
            .cloned())
    }

    /// Read every setting id in `ids`, keeping the ones the device answers. **Reads only.**
    ///
    /// The id space is discovered rather than documented, so this is the tool that maps it: dump it
    /// once, change one thing on the pedal, dump it again, and the diff names the id.
    pub fn scan_settings(
        &mut self,
        ids: impl IntoIterator<Item = i64>,
    ) -> Vec<(i64, fretwire_data::rmpv::Value)> {
        // A refused id is the map's negative space, not a failure — say so, so the sweep doesn't
        // bury a genuine warning under ~95 expected ones.
        let was_probing = std::mem::replace(&mut self.probing, true);
        let mut out = Vec::new();
        for id in ids {
            match self.read_setting(id) {
                Ok(Some(v)) => out.push((id, v)),
                // An unimplemented id refuses, and a refusal is data here, not a failure — keep
                // sweeping rather than stopping at the first gap.
                Ok(None) => tracing::debug!(id, "setting id answered no value"),
                Err(e) => tracing::debug!(id, error = %e, "setting id refused"),
            }
        }
        self.probing = was_probing;
        out
    }

    /// Send an arbitrary edit op and return whatever comes back. **For decoding, not for use.**
    ///
    /// The session is marked probing for the duration, so a refusal logs at debug rather than warn —
    /// a refusal is the answer here. The `Err` still surfaces, carrying the device's code: `-3` is
    /// "op exists, body wrong" and is the most useful outcome short of success.
    ///
    /// Everything reachable this way is an **edit-buffer** operation, which is why this exists at
    /// all: an unknown op sent here is undone by reloading the preset. It is deliberately not
    /// reachable from the GUI.
    pub fn probe_edit(
        &mut self,
        op: i64,
        target: Vec<(fretwire_data::rmpv::Value, fretwire_data::rmpv::Value)>,
    ) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        let txn = self.bump_txn();
        let was_probing = std::mem::replace(&mut self.probing, true);
        let out = self.send_edit(edit::probe(op, target, txn));
        self.probing = was_probing;
        Ok(Self::reply_root(&out?.body))
    }

    /// Ask the device for footswitch `switch`'s record (op 33). **`switch` is one-based**: 1 is
    /// Footswitch 1.
    ///
    /// Pure read, returning the reply as-is, because its key space is barely mapped. The **shape**
    /// is `{102, 65, 109, 66, 67}` [solid — live HX Stomp, 2026-08-22], and `102` is the switch
    /// index, zero-based, confirmed across FS1-3.
    ///
    /// `109` is the switch **label** and `67` its **assignments** array, both confirmed by binding a
    /// block and watching them go from `nil` to populated. Inside an assignment, `69.98` is the
    /// target slot, `59` its enabled flag, and **`66` is the LED ring colour as `0xRRGGBB`** — a
    /// delay bound green (`0x06FF00`), an amp red (`0xFF0003`), which is Helix's own category
    /// colouring. [solid — live HX Stomp, 2026-08-22]
    ///
    /// Still unknown: `65`, top-level `66` (presumably a per-switch colour override, since it stays
    /// `nil` while the assignment's own colour is set), `68`, and the assignment's `26`/`120`.
    ///
    /// **A switch we bind is not identical to one the pedal binds**: op 56 leaves top-level `109`
    /// `nil` where the hardware fills in the block's name. See `docs/protocol.md`.
    pub fn read_switch(
        &mut self,
        switch: i64,
    ) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        let txn = self.bump_txn();
        let ack = self.send_edit(edit::read_switch(switch, txn))?;
        Ok(Self::reply_root(&ack.body))
    }

    /// Ask the device what drives parameter `param_index` of the block in `slot` (op 36).
    ///
    /// The document already answers this for every assignment at once
    /// (`PresetStream::assignments`), so this exists to cross-check that decode against the
    /// device's own answer — and because op 36 is the read half of the op-37 write we want next.
    /// Pure read. [solid — verified live on an HX Stomp 2026-08-22]
    pub fn read_assignment(
        &mut self,
        slot: i64,
        paired: bool,
        param_index: i64,
    ) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        let txn = self.bump_txn();
        let ack = self.send_edit(edit::read_assignment(slot, paired, param_index, txn))?;
        Ok(Self::reply_root(&ack.body))
    }

    /// Make footswitch `switch` toggle the bypass of the block in `slot` (op 56).
    ///
    /// **`switch` is zero-based** — `0` is Footswitch 1 — matching the wire. [`Self::read_switch`]
    /// is one-based; the asymmetry is the device's, not ours.
    ///
    /// Edit-buffer only, like every other block edit: it survives a save and nothing else.
    /// [solid — verified live on an HX Stomp 2026-08-22]
    pub fn assign_bypass_to_switch(&mut self, slot: i64, switch: i64) -> crate::Result<()> {
        let txn = self.bump_txn();
        self.send_edit(edit::assign_bypass_to_switch(slot, switch, txn))?;
        Ok(())
    }

    /// Take the block in `slot` off footswitch `switch` (op 57) — the reverse of
    /// [`Self::assign_bypass_to_switch`], same zero-based numbering.
    /// [solid — verified live on an HX Stomp 2026-08-22]
    pub fn unassign_bypass_from_switch(&mut self, slot: i64, switch: i64) -> crate::Result<()> {
        let txn = self.bump_txn();
        self.send_edit(edit::unassign_bypass_from_switch(slot, switch, txn))?;
        Ok(())
    }

    /// Put parameter `param_index` of the block in `slot` under controller `source` (op 37).
    ///
    /// `source` is the ordinal the preset's controller table is indexed by — 0 none, 1-2 the
    /// expression pedals, then one per footswitch from [`fretwire_protocol::edit::SOURCE_FS1`],
    /// then MIDI, then snapshots. Passing 0 removes the assignment. The run's length is the
    /// device's: 3..=7 on a Stomp, 3..=10 on an XL. See [`fretwire_protocol::edit::source`].
    ///
    /// **Rejected here rather than by the device**, which does not range-check this: an ordinal
    /// past the end of the table is accepted and silently does nothing, so an unbounded caller
    /// makes an assignment that looks like it worked. The bound comes from the loaded preset's own
    /// footswitch count, so it widens on an XL without anything here knowing about models.
    ///
    /// Read it back with `PresetStream::assignments`, which decodes the same table.
    /// [solid — verified live on an HX Stomp 2026-08-22]
    pub fn assign_param(
        &mut self,
        slot: i64,
        paired: bool,
        param_index: i64,
        source: i64,
    ) -> crate::Result<()> {
        let layout = self.assign_sources();
        let switches = layout.switches;
        let last = layout.table_len() as i64 - 1;
        // With no preset cached there is no device to size against; 0 (remove) is still meaningful,
        // and anything else would be bounded against a number we do not have.
        if source < 0 || (switches > 0 && source > last) {
            return Err(crate::Error::Invalid(format!(
                "controller {source} does not exist — this device's sources run 0 (none) to {last}"
            )));
        }
        let txn = self.bump_txn();
        // The POD Go refuses the HX body with `-3`; it takes POD Go Edit's (see the builder).
        let body = if self.device().is_pod_go() {
            edit::assign_param_pod_go(slot, paired, param_index, source, txn)
        } else {
            edit::assign_param(slot, paired, param_index, source, txn)
        };
        self.send_edit(body)?;
        Ok(())
    }

    /// Move one end of an existing assignment's travel (ops 65/66): `max = false` sets Min,
    /// `true` sets Max.
    ///
    /// The value is in the parameter's own units — semitones for a pitch block, 0..1 for a wah —
    /// so it goes through the same range clamp as an ordinary parameter write.
    /// [solid — verified live on an HX Stomp 2026-08-22]
    pub fn set_assign_travel(
        &mut self,
        slot: i64,
        paired: bool,
        param_index: i64,
        max: bool,
        value: f32,
    ) -> crate::Result<()> {
        let value = self.clamp_param(slot, paired, param_index, f64::from(value)) as f32;
        let txn = self.bump_txn();
        self.send_edit(edit::set_assign_travel(
            slot,
            paired,
            param_index,
            max,
            value,
            txn,
        ))?;
        Ok(())
    }

    /// Clamp `value` into the range the reference data declares for this param, when it declares
    /// one. Params we have no metadata for pass through unchanged — there is nothing to clamp to.
    ///
    /// This sits here, immediately above the wire, rather than in the callers, because **the device
    /// does not range-check what it is sent**. A `Heads 1-2` selector (a 0..=3 enum on the legacy
    /// DL4 delays) driven to 77 by a slider that had fallen back to a 0..=127 span wedged a Helix
    /// Floor hard enough that it dropped off USB mid-session and needed a power cycle.
    /// [solid — 2026-07-30 Floor session, `Massif`]
    ///
    /// The metadata miss that produced that particular 77 is fixed in `editor::param_meta_from`,
    /// but a guard that only holds while every model resolves is not a guard: this one costs a
    /// decode we already pay for labeling, and bounds the damage from the next gap in the data.
    /// **Caveat:** the range comes from the *cached* preset, so a caller that changes a block's
    /// model and then writes its params without re-reading will be clamped against the model that
    /// used to be there. `swap_model` does not refresh the cache (the GUI's re-read normally does),
    /// so any swap-then-set sequence inside one operation has to read in between.
    fn clamp_param(&self, slot: i64, paired: bool, param_index: i64, value: f64) -> f64 {
        let meta = self
            .last_raw
            .as_ref()
            .and_then(|raw| self.catalog.load_preset(raw).ok())
            .and_then(|p| {
                p.block(slot).and_then(|b| {
                    let params = if paired { &b.paired_params } else { &b.params };
                    params
                        .iter()
                        .find(|q| q.index as i64 == param_index)
                        .map(|q| q.meta.clone())
                })
            });
        let Some(meta) = meta else { return value };
        let (Some(min), Some(max)) = (meta.min, meta.max) else {
            return value;
        };
        let clamped = value.clamp(min.min(max), max.max(min));
        if clamped != value {
            tracing::warn!(
                slot,
                paired,
                param_index,
                requested = value,
                sent = clamped,
                min,
                max,
                "parameter value out of the model's declared range — clamping before sending"
            );
        }
        clamped
    }

    /// Set a knob/continuous parameter by its index in the model's device param order.
    pub fn set_param(&mut self, slot: i64, param_index: i64, value: f32) -> crate::Result<()> {
        self.ensure_blob();
        // The four split models are the only ones in the whole catalog that carry a `bypass`
        // *parameter*, and the device will not write it with op 30 — it answers `{103:255,
        // 104:{111:-3}}` and applies nothing. Bypass has its own op; send that instead.
        // [solid — 2026-07-31: two op-30 writes to a Split Y's bypass, both refused with code -3]
        if self.param_is_split_bypass(slot, param_index) {
            // Param semantics are "bypassed"; `set_enabled` takes the opposite.
            return self.set_enabled(slot, value < 0.5);
        }
        // Same shape of mistake, one layer down: a switch takes a bool on the wire and refuses a
        // float with the same `-3`. See [`Self::param_is_bool`].
        let is_bool = self.param_is_bool(slot, false, param_index);
        let wire = if is_bool {
            EditValue::Bool(value >= 0.5)
        } else {
            EditValue::Float(value)
        };
        if self.send_if_extra(slot, false, param_index, wire)? {
            return Ok(());
        }
        if is_bool {
            return self.set_param_bool(slot, false, param_index, value >= 0.5);
        }
        let value = self.clamp_param(slot, false, param_index, value as f64) as f32;
        let txn = self.bump_txn();
        let body = edit::set_value(slot, param_index, value, txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Whether `(slot, param_index)` names the `bypass` pseudo-parameter that only the split models
    /// carry. Deliberately scoped to the structural split/mixer nodes: no ordinary effect model in
    /// the catalog has a `bypass` param, so this can never divert a real parameter write.
    fn param_is_split_bypass(&self, slot: i64, param_index: i64) -> bool {
        let Some(raw) = self.last_raw.as_ref() else {
            return false;
        };
        let Ok(p) = self.catalog.load_preset(raw) else {
            return false;
        };
        let is_bypass = |b: &crate::EditorBlock| {
            b.slot == slot
                && b.params
                    .iter()
                    .any(|q| q.index as i64 == param_index && q.name.eq_ignore_ascii_case("bypass"))
        };
        p.dsps.iter().any(|d| {
            d.split_node.as_ref().is_some_and(is_bypass)
                || d.mixer_node.as_ref().is_some_and(is_bypass)
        })
    }

    /// Set a knob/continuous parameter on the block's **paired cab/IR** (the second model fused into
    /// an amp+cab slot), by its index in the cab's param order. Same as [`Self::set_param`] but
    /// targets the paired sub-model (wire `26:1`).
    pub fn set_paired_param(
        &mut self,
        slot: i64,
        param_index: i64,
        value: f32,
    ) -> crate::Result<()> {
        self.ensure_blob();
        let is_bool = self.param_is_bool(slot, true, param_index);
        let wire = if is_bool {
            EditValue::Bool(value >= 0.5)
        } else {
            EditValue::Float(value)
        };
        if self.send_if_extra(slot, true, param_index, wire)? {
            return Ok(());
        }
        if is_bool {
            return self.set_param_bool(slot, true, param_index, value >= 0.5);
        }
        let value = self.clamp_param(slot, true, param_index, value as f64) as f32;
        let txn = self.bump_txn();
        let body = edit::set_paired_value(slot, param_index, value, txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Set a parameter to a [`ParamValue`] as read back off the device, dispatching on its type.
    ///
    /// The typed setters each hard-code one wire type, which is right when the caller knows what it
    /// is editing (a knob, an enum selector). Replaying a *captured* block is the other case: its
    /// params are a mix of floats, enum ints and bools, and sending a bool as a float is how you
    /// turn `TempoSync1 = false` into `0.0` and get an edit the pedal either refuses or misapplies.
    pub fn set_param_value(
        &mut self,
        slot: i64,
        paired: bool,
        param_index: i64,
        value: ParamValue,
    ) -> crate::Result<()> {
        match value {
            ParamValue::Float(v) if paired => self.set_paired_param(slot, param_index, v),
            ParamValue::Float(v) => self.set_param(slot, param_index, v),
            ParamValue::Int(v) => self.set_param_enum(slot, paired, param_index, v),
            ParamValue::Bool(v) => self.set_param_bool(slot, paired, param_index, v),
        }
    }

    /// Send a **bool** parameter as a MessagePack bool — the only wire type the device accepts for
    /// a switch. See [`Self::param_is_bool`] for why the other setters route here.
    pub fn set_param_bool(
        &mut self,
        slot: i64,
        paired: bool,
        param_index: i64,
        value: bool,
    ) -> crate::Result<()> {
        let txn = self.bump_txn();
        let model_sel = if paired {
            edit::MODEL_PAIRED
        } else {
            edit::MODEL_MAIN
        };
        let body = edit::set_value_on(slot, model_sel, param_index, EditValue::Bool(value), txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Set a block's **Trails** switch — the delay/reverb tail that keeps ringing after the block
    /// is bypassed or the preset changes.
    ///
    /// Trails is the one value these blocks carry past the end of their symbol's param list, so it
    /// has no ordinary param index and op 30 refuses every write addressed by one. HX Edit reaches
    /// it by flipping target key 29 to `false`, which switches key 28 to indexing the block's extra
    /// values instead — and there Trails is `0`. See [`edit::set_value_flagged`].
    pub fn set_trails(&mut self, slot: i64, on: bool) -> crate::Result<()> {
        let txn = self.bump_txn();
        let body =
            edit::set_value_flagged(slot, edit::MODEL_MAIN, false, 0, EditValue::Bool(on), txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Make sure a preset blob is on hand before an edit that has to know what it is editing —
    /// which parameters are switches, what ranges they declare, which slot holds a split node.
    ///
    /// All of that reads `last_raw`, and a one-shot CLI invocation connects and edits without ever
    /// having read anything, so every such check silently answered "no" and the edit went out with
    /// the wrong wire type. Costs one ~3 KB read, once per session: after the first read (which the
    /// GUI does at connect) this is free. Best-effort — a failure here must not fail the edit.
    fn ensure_blob(&mut self) {
        if self.last_raw.is_none()
            && let Err(e) = self.read_preset_raw()
        {
            tracing::debug!(error = %e, "no preset blob for the pre-edit checks; sending as asked");
        }
    }

    /// Does this param currently read as a bool? Answered from the **device's own last blob**, not
    /// the reference data, so it works on a clean clone with no `.models` imported.
    ///
    /// A switch has exactly one acceptable wire type. Confirmed on hardware (HX Stomp, fw 3.80,
    /// 2026-08-02): `TempoSync1` takes `Bool(true)` and refuses both `Int(1)` and `Float(1.0)` with
    /// device code `-3`. The typed setters below each hard-code a type, so a caller that guesses
    /// wrong gets a guaranteed refusal — the GUI's switch control routed through
    /// [`Self::set_param_enum`] and so could never toggle anything.
    fn param_is_bool(&self, slot: i64, paired: bool, param_index: i64) -> bool {
        self.param_meta_of(slot, paired, param_index)
            .is_some_and(|(is_bool, _)| is_bool)
    }

    /// `(is_bool, extra_index)` for a param, read out of the device's own last blob. `extra_index`
    /// is `Some` for a value past the model's symbol list, which op 30 reaches through key 29
    /// `false` rather than by param index — see [`EditorParam::extra_index`].
    fn param_meta_of(
        &self,
        slot: i64,
        paired: bool,
        param_index: i64,
    ) -> Option<(bool, Option<i64>)> {
        self.last_raw
            .as_ref()
            .and_then(|raw| self.catalog.load_preset(raw).ok())
            .and_then(|p| {
                p.block(slot).and_then(|b| {
                    let params = if paired { &b.paired_params } else { &b.params };
                    params
                        .iter()
                        .find(|q| q.index as i64 == param_index)
                        .map(|q| (matches!(q.value, ParamValue::Bool(_)), q.extra_index))
                })
            })
    }

    /// Send a param that lives past the model's symbol list, if this is one. Returns `true` when it
    /// handled the write, so the ordinary setters can fall through when it isn't.
    fn send_if_extra(
        &mut self,
        slot: i64,
        paired: bool,
        param_index: i64,
        value: EditValue,
    ) -> crate::Result<bool> {
        let Some((_, Some(extra))) = self.param_meta_of(slot, paired, param_index) else {
            return Ok(false);
        };
        let txn = self.bump_txn();
        let model_sel = if paired {
            edit::MODEL_PAIRED
        } else {
            edit::MODEL_MAIN
        };
        let body = edit::set_value_flagged(slot, model_sel, false, extra, value, txn);
        self.send_edit(body)?;
        Ok(true)
    }

    /// Set an **integer/enum** parameter (e.g. the cab `Mic` selector) by its param index. `paired`
    /// targets the block's cab/IR sub-model (`26:1`) rather than the main model. The value is the
    /// option index, sent on the wire as an int (not a float).
    ///
    /// A param the blob reports as a **bool** is redirected to [`Self::set_param_bool`]: an int is
    /// refused there, and a `0`/`1` from a switch is unambiguous.
    pub fn set_param_enum(
        &mut self,
        slot: i64,
        paired: bool,
        param_index: i64,
        value: i64,
    ) -> crate::Result<()> {
        self.ensure_blob();
        let is_bool = self.param_is_bool(slot, paired, param_index);
        let wire = if is_bool {
            EditValue::Bool(value != 0)
        } else {
            EditValue::Int(value)
        };
        if self.send_if_extra(slot, paired, param_index, wire)? {
            return Ok(());
        }
        if is_bool {
            return self.set_param_bool(slot, paired, param_index, value != 0);
        }
        let value = self
            .clamp_param(slot, paired, param_index, value as f64)
            .round() as i64;
        let txn = self.bump_txn();
        let model_sel = if paired {
            edit::MODEL_PAIRED
        } else {
            edit::MODEL_MAIN
        };
        let body = edit::set_value_on(slot, model_sel, param_index, EditValue::Int(value), txn);
        self.send_edit(body)?;
        Ok(())
    }

    /// Read the currently-loaded preset live and decode it into the editor model. Confirmed working
    /// on hardware (reassembles ~2.8 KB → the loaded blocks, repeatable). The paged-stream wire
    /// sequence — and the per-channel `arg` accounting it relies on — lives in [`Self::read_preset_raw`].
    pub fn read_preset(&mut self) -> crate::Result<EditorPreset> {
        self.read_preset_view(false)
    }

    /// Resync the editor after .hlx import. The edit buffer must have a confirmed slot address.
    pub fn read_preset_with_identity(&mut self) -> crate::Result<EditorPreset> {
        self.reload_hlx_destination()?;
        if let Some(Recovery::Confirm(bank, slot)) = self.hlx_recovery {
            // A regular read queued during recovery may have seeded history from the old buffer.
            self.clear_history();
            self.confirm_next_preset_address(bank, slot);
        }
        let preset = self.read_preset_view(true)?;
        self.hlx_recovery = None;
        Ok(preset)
    }

    fn read_preset_view(&mut self, require_identity: bool) -> crate::Result<EditorPreset> {
        // The txn-matched structured steps pin chunk #0, but the raw pagination chunks (cmd 0x08)
        // carry no txn — so a state-push interleaved mid-stream could still corrupt the blob. If the
        // decode fails, back off and re-read; transient interleaving clears on the retry.
        // Consume any pending `goto_preset` expectation: this read is the one that confirms it, and
        // taking it here bounds the extra re-reads to a single call. If the user moves the pedal by
        // hand in the meantime the expectation simply never matches, costs this one read its retries,
        // and is gone.
        let expect = self.expect_identity.take();
        let mut last_err: Option<crate::Error> = None;
        for attempt in 0..3 {
            match self.read_preset_inner(require_identity) {
                Ok((payload, info, settled)) => {
                    // Two ways the blob and the identity can disagree. `settled == false` means the
                    // identity moved *across* the stream, so the blob belongs to neither preset.
                    // `stale` is the other direction, and the one a field log caught: after a preset
                    // change the device serves the **new** preset's stream while still reporting the
                    // **old** identity — before *and* after the stream, so asking twice can't see it.
                    // Only the address we asked `goto_preset` for can. [solid — 2026-07-30 Floor log:
                    // a 8118-byte Pull Me Under stream reported as `WATERS IN HELL #56` on both
                    // reads, correct 370 ms later]
                    let stale = !identity_confirms(expect, info.as_ref());
                    // The normal editor read may show a best-effort view on the last attempt.
                    // Import recovery requires a confirmed slot on every attempt.
                    if (!settled || stale) && (require_identity || attempt < 2) {
                        tracing::debug!(
                            attempt,
                            settled,
                            stale,
                            want = ?expect,
                            got = ?info.as_ref().map(|i| (i.bank, i.index)),
                            "preset identity doesn't match the blob yet; re-reading"
                        );
                        last_err = Some(crate::Error::Invalid(
                            "the device did not confirm the loaded preset".into(),
                        ));
                        self.backoff_before_retry(attempt);
                        continue;
                    }
                    match self.catalog.load_preset(&payload) {
                        Ok(mut preset) => {
                            // The read-info reply's key 92 is the live snapshot (also used in
                            // status pushes). Prefer it to the selection in the preset blob.
                            if let Some(live) = info.as_ref().and_then(|i| i.snapshot) {
                                if preset.active_snapshot != Some(live) {
                                    tracing::debug!(
                                        stored = ?preset.active_snapshot,
                                        live,
                                        "preset blob's stored snapshot disagrees with the device; using the device's"
                                    );
                                }
                                preset.active_snapshot = Some(live);
                            }
                            self.last_info = info.clone();
                            preset.current = info;
                            self.last_raw = Some(payload);
                            // Seed the edit-history timeline with the loaded state (entry 0) the first
                            // time a preset is read after connect / preset switch — so the history pane
                            // exists (and A/B against "as loaded" works) before any edit is made.
                            if self.history.is_empty()
                                && let Some(blob) = self.current_blob()
                            {
                                self.history.push(HistoryEntry {
                                    label: "Loaded".into(),
                                    blob,
                                });
                                self.cursor = 0;
                            }
                            return Ok(preset);
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                Err(e) => last_err = Some(e),
            }
            // Log the error itself, not just that there was one: this warn is usually all a remote
            // tester's log gives us, and "failed" alone can't distinguish a decode fault from the
            // device having stopped answering.
            tracing::warn!(
                attempt,
                error = last_err.as_ref().map(|e| e.to_string()).unwrap_or_default(),
                "preset read/decode failed; backing off and retrying"
            );
            self.backoff_before_retry(attempt);
        }
        Err(last_err.expect("loop runs at least once"))
    }

    /// Pause, then clear the wire, before re-attempting a failed or unsettled read.
    ///
    /// The pause is the point. A failed read usually means the device is *busy*, not that a frame
    /// was dropped — loading a preset reconfigures both DSPs, and the tester's Helix Floor stopped
    /// answering entirely during it. Re-issuing immediately (as this did) put a fresh ~7.5 KB
    /// stream request into a unit that was already behind. Backing off first gives it room to
    /// finish; the drain then clears whatever it queued while we waited.
    fn backoff_before_retry(&mut self, attempt: usize) {
        let pause = std::time::Duration::from_millis(match attempt {
            0 => 150,
            1 => 400,
            _ => 800,
        });
        std::thread::sleep(pause);
        self.transport
            .drain_wire(std::time::Duration::from_millis(60), 256);
    }

    /// [`Self::read_preset`] for the read-back after a **structural edit** (model swap, add block):
    /// re-read until the block in `slot` stops changing between reads, so the caller can't catch the
    /// device mid-apply.
    ///
    /// Op 40 / op 39 are ACKed as soon as the device has taken the new model *reference*, but it
    /// rewrites that block's parameter area a moment later. A read issued straight after the ACK can
    /// therefore decode the new model's identity against the outgoing model's values — the chain
    /// shows the new block while the param panel still shows the one it replaced. (A second swap
    /// appeared to "fix" it only because its read landed after the device had settled.)
    ///
    /// Comparing consecutive decodes of the block needs no per-model knowledge, so it holds for any
    /// model pair. The budget is a ceiling, not a wait: a device that has already settled costs one
    /// confirming read. If it never settles we return the latest read rather than failing — a stale
    /// panel beats an error.
    pub fn read_preset_settled(&mut self, slot: i64) -> crate::Result<EditorPreset> {
        const SETTLE_WAIT: std::time::Duration = std::time::Duration::from_millis(40);
        const SETTLE_TRIES: usize = 4;

        let at = |p: &EditorPreset| p.blocks.iter().find(|b| b.slot == slot).cloned();
        let mut prev = self.read_preset()?;
        for attempt in 0..SETTLE_TRIES {
            std::thread::sleep(SETTLE_WAIT);
            let next = self.read_preset()?;
            if at(&prev) == at(&next) {
                return Ok(next);
            }
            tracing::debug!(slot, attempt, "block still settling after edit; re-reading");
            prev = next;
        }
        tracing::warn!(
            slot,
            "block never settled within the read budget; returning the last read"
        );
        Ok(prev)
    }

    /// [`Self::read_preset_inner`] with the two identity checks, retried: the identity must not
    /// have moved *across* the stream (`settled`), and it must match a pending [`Self::goto_preset`]
    /// — after a switch the device can serve the new preset's blob while still reporting the old
    /// address, for longer than a read takes. Only what we asked for can catch that second one, so
    /// the expectation is taken here and this is the call that discharges it.
    ///
    /// Errors rather than hand back a blob whose provenance is ambiguous. Callers that would rather
    /// show a stale panel than nothing (`read_preset`) run their own looser loop.
    fn read_preset_confirmed(
        &mut self,
    ) -> crate::Result<(Vec<u8>, Option<fretwire_data::stream::PresetInfo>)> {
        self.read_preset_confirmed_inner(false)
    }

    fn read_preset_confirmed_inner(
        &mut self,
        require_identity: bool,
    ) -> crate::Result<(Vec<u8>, Option<fretwire_data::stream::PresetInfo>)> {
        let expect = self.expect_identity.take();
        // A read can fail two ways here, and both are transient often enough to be worth another
        // go. The identity checks below are one. The other is `read_preset_inner` erroring outright
        // — a stream that came back short, or one a stray edit-channel frame got spliced into — and
        // until 2026-08-21 that propagated straight out of this function with `?`.
        //
        // That asymmetry is the whole bug behind "the export stops partway": `read_preset` retries
        // a spliced read and carries on, so *browsing* survives one, while every caller that goes
        // through here — including the setlist export — died on the first one. The tester's sweep
        // reached 23C of a 32-bank XL and stopped on a single stream that ran 7 bytes long, having
        // already read ninety-odd presets correctly. A reconnect cleared it, which is what a
        // transient looks like. [solid — 2026-08-21 XL report, issue #3]
        let mut last_err: Option<crate::Error> = None;
        for attempt in 0..3 {
            match self.read_preset_inner(require_identity) {
                Ok((raw, info, settled)) => {
                    if settled && identity_confirms(expect, info.as_ref()) {
                        return Ok((raw, info));
                    }
                    tracing::debug!(
                        attempt,
                        settled,
                        want = ?expect,
                        got = ?info.as_ref().map(|i| (i.bank, i.index)),
                        "preset identity doesn't match the blob yet; re-reading"
                    );
                    // Clear any error from an earlier attempt: this one got a blob, so the reason
                    // we are still looping is the identity, and that is what the final `Err` should
                    // say if we run out of attempts.
                    last_err = None;
                }
                Err(e) => {
                    // Warn, not debug: this is a read the device got wrong, and the retry that
                    // hides it is exactly what makes it invisible in a field log otherwise.
                    tracing::warn!(
                        attempt,
                        error = %e,
                        "preset read failed; backing off and re-reading"
                    );
                    last_err = Some(e);
                }
            }
            self.backoff_before_retry(attempt);
        }
        Err(last_err.unwrap_or_else(|| {
            fretwire_data::Error::Stream(
                "the preset changed under every read attempt — refusing to use a blob whose \
                 provenance is ambiguous (try again once the device settles)"
                    .to_string(),
            )
            .into()
        }))
    }

    /// Read the current preset stream and return the raw reassembled bytes (before decoding).
    /// Useful for diffing two device states to decode stream fields.
    pub fn read_preset_raw(&mut self) -> crate::Result<Vec<u8>> {
        self.read_preset_raw_inner(false)
    }

    pub(crate) fn read_preset_raw_with_identity(&mut self) -> crate::Result<Vec<u8>> {
        self.read_preset_raw_inner(true)
    }

    fn read_preset_raw_inner(&mut self, require_identity: bool) -> crate::Result<Vec<u8>> {
        // Unlike [`Self::read_preset`], which may decode a provenance-ambiguous blob rather than
        // show the user nothing, this one is the input to a **read-modify-write**: every op-21 path
        // (`set_node_pos`, `delete_block`, `reorder_block`, `move_block_to_row`, `insert_block`)
        // reads here, edits the tree, and writes it straight back to whatever preset the device is
        // sitting on now. If the identity moved across the read, the blob belongs to neither preset
        // and writing it back overwrites the current one with someone else's signal chain — or with
        // an empty one. So `read_preset_confirmed`, which retries and fails rather than guess.
        // [2026-08-01: 21 "provenance is ambiguous" warnings across the field logs, and a
        // `fretwireTest3` resave that came back with no blocks at all.]
        match self.read_preset_confirmed_inner(require_identity) {
            Ok((raw, info)) => {
                self.last_raw = Some(raw.clone());
                // A confirmed read establishes the identity as firmly as `read_preset` does, so
                // publish it: callers that only want the bytes (`dump-raw`) can still say which
                // preset they got, and `last_identity`'s contract is "as fresh as the last read".
                self.last_info = info;
                Ok(raw)
            }
            Err(e) => {
                // Don't leave a stale blob behind for a caller that falls back to it.
                self.last_raw = None;
                Err(e)
            }
        }
    }

    /// The device's current preset identity, **without** pulling the preset stream.
    ///
    /// The same op-76 / op-24 / op-23 prefix [`Self::read_preset_inner`] issues, stopped before
    /// op 22. Non-destructive, and roughly an order of magnitude cheaper than a full read: three
    /// small request/reply pairs against a ~2.4 KB stream's ten-plus chunk round trips.
    pub fn read_identity(&mut self) -> crate::Result<Option<fretwire_data::stream::PresetInfo>> {
        self.transport.drain();

        let txn = self.bump_txn();
        self.edit_request_txn(
            cmd::OPEN,
            Tlv::command(op::PARAM_SET, edit::read_open(txn)).to_bytes(),
            txn,
        )?;

        let txn = self.bump_txn();
        self.edit_request_txn(
            cmd::STREAM,
            Tlv::command(op::PARAM_SET, edit::read_prep(txn)).to_bytes(),
            txn,
        )?;

        let txn = self.bump_txn();
        let info = self.edit_request_txn(
            cmd::STREAM,
            Tlv::command(op::PARAM_SET, edit::read_info(txn)).to_bytes(),
            txn,
        )?;
        Ok(fretwire_data::stream::parse_preset_info(&info.body))
    }

    /// Wait for the device to actually be on `(bank, index)` after a [`Self::goto_preset`], by
    /// polling the cheap identity read until it agrees.
    ///
    /// Called by [`Self::goto_preset`], so it applies to every switch — the export sweep, a preset
    /// click in the GUI, `restore_preset`'s write.
    ///
    /// **Mostly a throughput fix, not a correctness one** — `read_preset_confirmed` already rejects
    /// a blob whose identity hasn't caught up, and would keep doing so without this. The problem is
    /// what that rejection costs. Op-23 lags a preset switch by longer than a read takes, so going
    /// straight from `goto` to a full read pays a ~2.4 KB stream, a backoff and a re-read on almost
    /// every slot: a measured **251 stream reads for 126 presets**, with 107 "identity moved"
    /// rejections behind the difference. Waiting for the address we asked for costs three small
    /// frames instead. [solid — 2026-08-21, HX Stomp export log]
    ///
    /// Polling beats a fixed sleep because the lag isn't a constant: measured across a 126-preset
    /// Stomp sweep it ran **61-249 ms, median ~185 ms**, so a constant would have to be sized for
    /// the worst case on every slot. A failed poll is *not* an error — the device is entitled to be
    /// busy mid-switch, and the read that follows re-checks the identity anyway. Worst case this
    /// returns early and we are exactly where we were before it existed.
    ///
    /// The lag is **elapsed time, not a number of requests** [solid — 2026-08-21]. Worth pinning
    /// because the opposite looks true at a glance: at `POLL = 20ms` all 126 presets settled on
    /// exactly two polls, which reads like "op-23 refreshes on the next read-open" rather than a
    /// timer. Re-running at `POLL = 2ms` refuted it — the counts scattered (112 × 2, 13 × 3, 1 × 4)
    /// while the median wait stayed ~185 ms, i.e. the device takes the time it takes and the poll
    /// count merely fills it. Total wall clock was identical either way (32.5 s vs 32.7 s), so the
    /// interval buys nothing but the number of frames we spend waiting — hence the larger one,
    /// which is also the gentler one on a unit that is reconfiguring both DSPs.
    fn settle_after_goto(&mut self, bank: i64, index: i64) {
        /// Gap between polls. Short enough not to dominate the lag, long enough not to hammer a
        /// device that is reconfiguring both DSPs.
        const POLL: std::time::Duration = std::time::Duration::from_millis(20);
        /// Ceiling on the wait. Past this, fall through and let the read's own retries handle it.
        const LIMIT: std::time::Duration = std::time::Duration::from_millis(750);

        let started = std::time::Instant::now();
        let mut polls = 0usize;
        while started.elapsed() < LIMIT {
            std::thread::sleep(POLL);
            polls += 1;
            match self.read_identity() {
                Ok(Some(i)) if (i.bank, i.index) == (bank, index) => {
                    tracing::debug!(
                        bank,
                        index,
                        polls,
                        waited_ms = started.elapsed().as_millis() as u64,
                        "device settled on the requested preset"
                    );
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    // Expected while the device is mid-switch. Debug, not warn: at one line per
                    // poll per preset this would otherwise bury a real fault in a 1024-preset sweep.
                    tracing::debug!(bank, index, polls, error = %e, "identity poll failed; waiting");
                }
            }
        }
        tracing::debug!(
            bank,
            index,
            polls,
            waited_ms = started.elapsed().as_millis() as u64,
            "device never reported the requested preset within the settle budget; reading anyway"
        );
    }

    /// [`Self::export_setlists`] for a single setlist — the common case, and what the GUI's
    /// "Export setlist" does for the list you are looking at.
    pub fn backup_setlist(
        &mut self,
        bank: i64,
        progress: impl FnMut(ExportProgress) -> bool,
    ) -> crate::Result<crate::backup::Backup> {
        self.export_setlists(&[bank], progress)
    }

    /// Read every preset of every setlist in `banks` into one [`crate::backup::Backup`]. Walks each
    /// listed setlist in turn (`goto` each slot → read its stream), then returns the device to the
    /// preset it started on. Reads only — flash is never written — but the active preset *cursor*
    /// moves during the sweep (audible if you're playing through the unit).
    ///
    /// `progress` is called once per preset and **returns whether to keep going**: answer `false`
    /// and the sweep stops, puts the device back, and returns what it has read so far. That is a
    /// partial file by construction, and deliberately so — on a Helix Floor all eight setlists is
    /// 1024 presets and roughly forty minutes, which nobody should be unable to call off. The file
    /// lists exactly which presets it holds, so a partial one is self-describing rather than
    /// silently short; the caller knows it cancelled, because the `false` came from it.
    pub fn export_setlists(
        &mut self,
        banks: &[i64],
        progress: impl FnMut(ExportProgress) -> bool,
    ) -> crate::Result<crate::backup::Backup> {
        let listings = self.list_setlists(banks)?;
        self.export_listed(&listings, progress)
    }

    /// The listing of every setlist in `banks`, in that order: what [`Self::export_listed`] reads,
    /// and what sizes the job. Listed up front so `total` is the whole job rather than the current
    /// setlist — a progress bar that restarts per setlist is worse than none on a forty-minute
    /// sweep — and so a device backup can count its presets before it reads anything.
    fn list_setlists(&mut self, banks: &[i64]) -> crate::Result<Vec<SetlistListing>> {
        let mut listings = Vec::with_capacity(banks.len());
        for &bank in banks {
            listings.push((bank, self.list_presets_in(bank)?));
        }
        Ok(listings)
    }

    /// [`Self::export_setlists`] over listings already read — see [`Self::list_setlists`].
    fn export_listed(
        &mut self,
        listings: &[SetlistListing],
        progress: impl FnMut(ExportProgress) -> bool,
    ) -> crate::Result<crate::backup::Backup> {
        let start = self.sweep_start()?;
        self.sweep_listed(start, listings, progress)
    }

    /// Where the user is, so a sweep can put them back afterwards. Confirmed, because the GUI's
    /// export button is usually pressed right after clicking a preset, and the identity the device
    /// reports in that window can still be the previous one — which would send the user somewhere
    /// else entirely once the sweep finished.
    ///
    /// Still read on the op-4 path, cheaply and once: it costs one read, and it is what restores
    /// the user's position if the sweep falls back to walking the pedal partway through. A device
    /// backup reads it before opening its transfer session, where op 23 has never been tried.
    fn sweep_start(&mut self) -> crate::Result<Option<fretwire_data::stream::PresetInfo>> {
        Ok(self.read_preset_confirmed()?.1)
    }

    /// The sweep of [`Self::export_listed`], from a position [`Self::sweep_start`] read.
    fn sweep_listed(
        &mut self,
        start: Option<fretwire_data::stream::PresetInfo>,
        listings: &[SetlistListing],
        mut progress: impl FnMut(ExportProgress) -> bool,
    ) -> crate::Result<crate::backup::Backup> {
        let names = self.device().setlist_names();
        // Whether the device answers op 4. Assumed yes and cleared on the first refusal — see the
        // read below.
        let mut slot_read_works = true;
        // Whether the sweep ever selected a preset, and so owes the user their position back.
        let mut moved = false;

        let total: usize = listings.iter().map(|(_, l)| l.len()).sum();

        let mut presets = Vec::with_capacity(total);
        let mut done = 0usize;
        // Slots the device answered nil for — unpopulated, and not in the file.
        let mut unpopulated = 0usize;
        let mut cancelled = false;
        for (bank, listing) in listings {
            let bank = *bank;
            let setlist = setlist_name(names, bank);
            for (index, listed_name) in listing {
                let index = *index as i64;
                // Read the slot in place (op 4) where the device supports it, and only walk the
                // pedal through every preset where it does not. The walk is what made a full
                // backup a tens-of-minutes job: `goto` has to load the preset, settle, and be
                // confirmed before each read. [op 4 verified on an HX Stomp — the document comes
                // back byte-identical to the loaded read, and the panel does not move. Never tried
                // on a Floor, which is what `slot_read_works` is for.]
                let (raw, info) = if slot_read_works {
                    let mut read = self.read_preset_at(bank, index);
                    if let Err(e) = &read
                        && done == 0
                        && self.in_transfer
                    {
                        // Bare op 4 inside the transfer session is HX Edit's shape but newer here
                        // than op 4 behind its own prologue. Before calling op 4 missing and walking
                        // the pedal, leave the session and ask again the way that has always worked;
                        // the backup then finishes without the banner, as it used to.
                        tracing::warn!(error = %e, "op 4 failed inside the transfer session; retrying outside it");
                        self.end_transfer_session();
                        read = self.read_preset_at(bank, index);
                    }
                    match read {
                        Ok(Some(raw)) => (raw, None),
                        // Nil means the slot is **unpopulated** — flash holds no document for it —
                        // and that is a slot HX Edit's own backup leaves out too. This used to
                        // select the slot and read it loaded "rather than lose it", which fetched
                        // a document the firmware synthesizes on load (all of them identical, all
                        // stamped with the running firmware) one panel-load at a time: a tester's
                        // XL with 81 such slots walked for 22 s of a 25 s backup, and a restore of
                        // that file then wrote all 81 into flash — turning slots Line 6's tool
                        // reports as empty into populated ones. [solid — issue #5, 2026-09-07; the
                        // set of nil slots on the owner's Stomp matched the set HX Edit's `.hxb`
                        // omits at each of three points in time, shrinking as slots were written]
                        Ok(None) => {
                            unpopulated += 1;
                            done += 1;
                            tracing::info!(bank, index, name = %listed_name, "slot is unpopulated — not stored");
                            if !progress(ExportProgress {
                                done,
                                total,
                                stage: "unpopulated",
                                bank,
                                setlist,
                                name: listed_name,
                            }) {
                                cancelled = true;
                                break;
                            }
                            continue;
                        }
                        Err(e) if done == 0 => {
                            // Fall back for the whole job, not slot by slot: if op 4 is not there,
                            // it is not there for any of them, and retrying it 128 times would be
                            // slower than the walk it is meant to replace. Only the first slot may
                            // trigger this — a failure later is a real read failure and surfaces.
                            tracing::warn!(error = %e, "op 4 refused; falling back to the goto sweep");
                            slot_read_works = false;
                            self.goto_preset(bank, index)?;
                            moved = true;
                            self.read_preset_confirmed()?
                        }
                        Err(e) => return Err(e),
                    }
                } else {
                    self.goto_preset(bank, index)?;
                    moved = true;
                    // `read_preset_confirmed`, not a bare read: the device answers op-23 with the
                    // *previous* preset's address for a while after a switch, so a single read here
                    // reported slot N−1 and the desync check below aborted a sweep that was in fact
                    // fine. It waits for the address we asked `goto` for instead. [solid — 2026-08-20
                    // XL report: "device reports preset 1 while backing up slot 2", at a point in the
                    // walk that moved with whichever preset the pedal happened to start on]
                    self.read_preset_confirmed()?
                };
                // The stream must parse — it is what restore replays.
                fretwire_data::stream::PresetStream::parse(&raw)?;
                // On the walk, the op-23 identity must be the slot we selected: a mismatch that
                // survives the retries means the sweep really has desynced, so stop rather than save
                // mislabeled blobs. Op 4 addresses the slot directly and answers no identity, so
                // there is nothing to desync and nothing to check.
                if let Some(i) = &info
                    && (i.bank, i.index) != (bank, index)
                {
                    return Err(crate::Error::Backup(format!(
                        "device reports preset {}:{} while backing up {setlist} slot {index} — \
                         sweep desynced, aborting",
                        i.bank, i.index
                    )));
                }
                let name = info
                    .map(|i| i.name)
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| listed_name.clone());
                done += 1;
                presets.push(crate::backup::BackupPreset {
                    bank,
                    index,
                    name: name.clone(),
                    raw,
                });
                if !progress(ExportProgress {
                    done,
                    total,
                    stage: "presets",
                    bank,
                    setlist,
                    name: &name,
                }) {
                    cancelled = true;
                    break;
                }
            }
            if cancelled {
                break;
            }
        }

        if unpopulated > 0 {
            tracing::info!(
                listed = total,
                stored = presets.len(),
                unpopulated,
                "unpopulated slots are not in this backup — HX Edit's format leaves them out too"
            );
        }
        // Only if the sweep actually moved the pedal. On the op-4 path it never left the preset it
        // was on, and a `goto` here would be the one thing in the whole backup that changed device
        // state.
        if moved && let Some(start) = start {
            self.goto_preset(start.bank, start.index)?;
        }
        // The sweep changed the editing context out from under any cached state.
        self.last_raw = None;
        self.clear_history();
        Ok(crate::backup::Backup {
            // The unit this actually came off, not the one the project is named after: an XL's
            // export used to be stamped "HX Stomp".
            device: self.device().name.into(),
            setlists: listings
                .iter()
                .map(|(b, _)| (*b, setlist_name(names, *b).to_string()))
                .collect(),
            presets,
            ..Default::default()
        })
    }

    /// Back up the device, **reads only**, in the order HX Edit's own backup runs: every global
    /// setting that answers when `settings` is set, then every populated user IR slot when `irs`
    /// is set, the favorites, the user defaults, and last the presets of `banks` (see
    /// [`Self::export_setlists`]). Presets last on purpose — the sweep is the long part and the
    /// only one that can walk the pedal, so a backup called off or lost partway through already
    /// holds everything else (issue #18). The parts are what HX Edit's backup carries, and what a
    /// wiped pedal needs back — see [`Self::restore_device`]. Everything after the settings runs in
    /// one transfer session, so the pedal says "Transferring data…" until the last preset is read.
    ///
    /// `progress` is called once per item, with `total` covering the whole job from the first
    /// tick; returning `false` stops after the current item, and the file keeps what was read.
    pub fn backup_device(
        &mut self,
        banks: &[i64],
        irs: bool,
        settings: bool,
        favorites: bool,
        user_defaults: bool,
        mut progress: impl FnMut(ExportProgress) -> bool,
    ) -> crate::Result<crate::backup::Backup> {
        // Everything is counted before anything is read, so `total` is the whole job from the
        // first tick: the listings name the slots the preset sweep reads, the IR directory the
        // slots the IR pass reads — one request each.
        let listings = self.list_setlists(banks)?;
        let preset_total: usize = listings.iter().map(|(_, l)| l.len()).sum();
        let ir_slots: Vec<fretwire_data::ir::IrSlot> = if irs {
            self.ir_directory()?
                .into_iter()
                .filter(|i| i.is_used())
                .collect()
        } else {
            Vec::new()
        };
        // The favorites are two cheap asks and count as one tick; the user-default sweep is one
        // ask per (model, form) and ticks per ask — 1414 of them on a Stomp, which the pedal
        // answers in about 3 s (HX Edit paces the same sweep over 37 s; the device does not).
        let ud_asks = if user_defaults {
            self.user_default_asks()
        } else {
            Vec::new()
        };
        let total = preset_total
            + ir_slots.len()
            + usize::from(settings)
            + usize::from(favorites)
            + ud_asks.len();
        let mut done = 0usize;
        let mut backup = crate::backup::Backup {
            device: self.device().name.into(),
            ..Default::default()
        };

        if settings {
            for (id, v) in self.scan_settings(0..=fretwire_protocol::settings::SCAN_MAX_ID) {
                match crate::backup::SettingValue::from_rmpv(&v) {
                    Some(value) => backup
                        .settings
                        .push(crate::backup::BackupSetting { id, value }),
                    // Twelve ids on a Stomp answer with a nil — an id that exists and holds
                    // nothing — and nothing has ever answered with another type. Neither is a
                    // value the file could write back. [166 answer, 154 carry a value — 2026-09-03]
                    None if v.is_nil() => tracing::debug!(id, "setting answered nil — not stored"),
                    None => {
                        tracing::warn!(id, value = %v, "setting holds a type the backup cannot carry")
                    }
                }
            }
            done += 1;
            if !progress(ExportProgress {
                done,
                total,
                stage: "settings",
                bank: 0,
                setlist: "Settings",
                name: "global settings",
            }) {
                return Ok(backup);
            }
        }

        // The sweep's start position is read before the session opens — see `sweep_start`.
        let start = if listings.is_empty() {
            None
        } else {
            self.sweep_start()?
        };
        // Everything from here to the last preset shares one transfer session, as HX Edit's backup
        // does, so the pedal shows "Transferring data…" until the backup is done (issue #30).
        self.in_transfer_session(|s| {
            for info in &ir_slots {
                let Some((info, blob)) = s.ir_export(info.index)? else {
                    // The directory said it was used; a slot emptied between the two reads is not
                    // worth failing the backup over.
                    tracing::warn!(
                        slot = info.index,
                        "IR slot emptied between the listing and the read"
                    );
                    continue;
                };
                backup.irs.push(crate::backup::BackupIr {
                    slot: info.index,
                    name: info.name.clone(),
                    blob,
                });
                done += 1;
                if !progress(ExportProgress {
                    done,
                    total,
                    stage: "irs",
                    bank: 0,
                    setlist: "IRs",
                    name: &info.name,
                }) {
                    return Ok(backup);
                }
            }

            if favorites {
                backup.favorites = s.read_favorites()?;
                done += 1;
                if !progress(ExportProgress {
                    done,
                    total,
                    stage: "favorites",
                    bank: 0,
                    setlist: "Favorites",
                    name: "favorites",
                }) {
                    return Ok(backup);
                }
            }

            if !ud_asks.is_empty() {
                let symbols = &s.catalog.symbols;
                let names: Vec<String> = ud_asks
                    .iter()
                    .map(|(model, kind)| {
                        let sym = symbols
                            .by_index(*model as usize)
                            .map(|(s, _)| s)
                            .unwrap_or("?");
                        match kind {
                            None => sym.to_string(),
                            Some(k) if Some(*k) == s.cab_kind_micd() => {
                                format!("{sym} + mic'd cab")
                            }
                            Some(_) => format!("{sym} + cab"),
                        }
                    })
                    .collect();
                let mut i = 0;
                let mut cancelled = false;
                backup.user_defaults = s.read_user_defaults(&ud_asks, |_| {
                    done += 1;
                    let go = progress(ExportProgress {
                        done,
                        total,
                        stage: "user_defaults",
                        bank: 0,
                        setlist: "User defaults",
                        name: &names[i],
                    });
                    i += 1;
                    cancelled |= !go;
                    go
                })?;
                if cancelled {
                    return Ok(backup);
                }
            }

            if !listings.is_empty() {
                let before = done;
                let sweep = s.sweep_listed(start, &listings, |p| {
                    progress(ExportProgress {
                        done: before + p.done,
                        total,
                        ..p
                    })
                })?;
                backup.setlists = sweep.setlists;
                backup.presets = sweep.presets;
            }
            Ok(backup)
        })
    }

    /// The favorites as last read, or nothing if they have not been (`refresh_favorites`).
    pub fn cached_favorites(&self) -> &[Favorite] {
        self.favorites.as_deref().unwrap_or(&[])
    }

    /// The favorites, reading them from the device the first time.
    pub fn favorites(&mut self) -> crate::Result<&[Favorite]> {
        if self.favorites.is_none() {
            self.refresh_favorites()?;
        }
        Ok(self.cached_favorites())
    }

    /// Re-read the favorites from the device (ops 112 + 113) and decode each record. **Reads only.**
    pub fn refresh_favorites(&mut self) -> crate::Result<&[Favorite]> {
        let raw = self.read_favorites()?;
        let decoded: Vec<Favorite> = raw
            .into_iter()
            .filter_map(|f| {
                let rec = fretwire_data::rmpv::decode::read_value(&mut f.record.as_slice()).ok()?;
                let (values, sym_values) = favorite_values(&rec, 11)?;
                let (paired_values, _) = favorite_values(&rec, 12).unwrap_or_default();
                Some(Favorite {
                    index: f.index,
                    name: f.name,
                    model: f.model,
                    paired_cab: f.paired_cab,
                    values,
                    sym_values,
                    paired_values,
                })
            })
            .collect();
        tracing::info!(count = decoded.len(), "favorites read");
        self.favorites = Some(decoded);
        Ok(self.cached_favorites())
    }

    /// The favorite this block **is**, if any: same model, same paired cab, and every sym-listed
    /// value equal — the pedal's own rule for drawing the star instead of the category icon
    /// (issue #5). Compares against the cached list; nothing is read.
    pub fn favorite_match(&self, block: &EditorBlock) -> Option<&Favorite> {
        let model = block.model_index?;
        self.cached_favorites().iter().find(|f| {
            f.model == model
                && f.paired_cab == block.paired_index
                && values_match(&f.values[..f.sym_values.min(f.values.len())], &block.params)
                && (f.paired_cab.is_none() || values_match(&f.paired_values, &block.paired_params))
        })
    }

    /// Add favorite `index` to the preset: the block with its model and paired cab (appended, or
    /// into empty grid `slot` when given), then every sym-listed value from the record, the cab's
    /// too. The pedal applies a model's **user default** on the add by itself [solid — live
    /// 2026-09-04: a US Princess added over USB came in at its saved values]; a favorite's values
    /// are ours to send, one op 30 each.
    pub fn add_favorite(&mut self, index: i64, slot: Option<i64>) -> crate::Result<EditorPreset> {
        let fav = self
            .favorites()?
            .iter()
            .find(|f| f.index == index)
            .cloned()
            .ok_or_else(|| crate::Error::Backup(format!("no favorite at index {index}")))?;
        let before: Vec<i64> = self.read_preset()?.blocks.iter().map(|b| b.slot).collect();
        let paired = fav.paired_cab.unwrap_or(-1);
        let after = match slot {
            Some(s) => {
                self.add_block_at(s, fav.model, paired)?;
                self.read_preset()?
            }
            None => self.add_block_append(fav.model, paired)?,
        };
        let Some(new_slot) = after
            .blocks
            .iter()
            .map(|b| b.slot)
            .find(|s| !before.contains(s))
        else {
            return Err(crate::Error::Backup(
                "the block was added but cannot be found in the preset".into(),
            ));
        };
        // Typed: the device refuses a value in the wrong wire type (-3), and a favorite carries
        // ints for its enum params (a cab's Mic) and bools for its switches alongside the floats.
        for (i, v) in fav.values.iter().take(fav.sym_values).enumerate() {
            self.set_param_value(new_slot, false, i as i64, *v)?;
        }
        if fav.paired_cab.is_some() {
            for (i, v) in fav.paired_values.iter().enumerate() {
                self.set_param_value(new_slot, true, i as i64, *v)?;
            }
        }
        tracing::info!(index, name = %fav.name, slot = new_slot, "favorite added");
        self.read_preset()
    }

    /// The favorites the device holds, each with its record: op 112 for the list, op 113 per entry,
    /// after one browse prologue and **not** inside a 255 transfer session — except in a device
    /// backup, which holds one open on purpose (`in_transfer_session`). **Reads only.** A device
    /// that refuses op 112 has no favorites store and answers an empty list here, with a warning.
    pub fn read_favorites(&mut self) -> crate::Result<Vec<crate::backup::BackupFavorite>> {
        use fretwire_data::rmpv::Value;
        use fretwire_data::stream::map_get;
        // Outside a 255 session, or the per-favorite record reads below flash "Transferring data…"
        // on the pedal every time the editor connects — see `in_browse_prologue` (issue #22).
        self.in_browse_prologue(|s| {
            let txn = s.bump_txn();
            let ack = match s.ir_request(cmd::STREAM, edit::favorites_list(txn), txn) {
                Ok(ack) => ack,
                Err(crate::Error::Rejected(m)) => {
                    // A device without the store answers no list, which is not a failure.
                    tracing::warn!(%m, "favorites list refused — recording none");
                    return Ok(Vec::new());
                }
                Err(e) => return Err(e),
            };
            let bytes = s.browse_reply_bytes(ack, "favorites list")?;
            let entries = match Self::reply_payload(&bytes) {
                Some(Value::Array(entries)) => entries,
                // The device holds no favorites — a real answer, and the only empty one.
                Some(Value::Nil) | None
                    if fretwire_data::stream::locate_root(&bytes, 32).is_some() =>
                {
                    return Ok(Vec::new());
                }
                // Anything else means we did not understand the reply. Saying "no favorites" here
                // is how a tester's twenty-one went missing from a backup without a word.
                other => {
                    return Err(fretwire_data::Error::Stream(format!(
                        "could not read the favorites list ({} bytes, {})",
                        bytes.len(),
                        match other {
                            Some(v) => format!("reply was {v}"),
                            None => "no envelope in the reply".into(),
                        }
                    ))
                    .into());
                }
            };
            let mut out = Vec::with_capacity(entries.len());
            let mut missed = 0usize;
            for e in &entries {
                let int = |k: i64| map_get(e, k).and_then(Value::as_i64);
                let Some(index) = int(edit::K_FAVORITE_INDEX) else {
                    continue;
                };
                let name = map_get(e, edit::K_NAME)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_end_matches('\0')
                    .to_string();
                let model = int(edit::K_UD_MODEL).unwrap_or(-1);
                // 65535 is the list's "no cab"; the record says -1 for the same.
                let paired_cab = int(edit::K_UD_CAB_KIND).filter(|c| (0..65535).contains(c));
                let Some(reply) = s.favorite_record(index, &name)? else {
                    missed += 1;
                    continue;
                };
                let Some(rec) = map_get(&reply, edit::K_UD_MODEL) else {
                    tracing::warn!(index, %name, "favorite reply carries no record — skipped");
                    missed += 1;
                    continue;
                };
                let mut record = Vec::new();
                fretwire_data::rmpv::encode::write_value(&mut record, rec)
                    .expect("msgpack encode to Vec is infallible");
                tracing::info!(index, %name, model, ?paired_cab, bytes = record.len(), "favorite");
                out.push(crate::backup::BackupFavorite {
                    index,
                    name,
                    model,
                    paired_cab,
                    record,
                });
            }
            // A gap here is silent data loss in a backup, so it is said once, plainly, with both
            // counts — the per-entry warnings scroll past in a sweep that logs a line per favorite.
            if missed > 0 {
                tracing::warn!(
                    listed = entries.len(),
                    read = out.len(),
                    missed,
                    "some favorites could not be read — they are NOT in this backup"
                );
            }
            Ok(out)
        })
    }

    /// One favorite's record (op 113), reassembled when it spans frames, retried once, and `None`
    /// when the device still answers nothing readable.
    ///
    /// Reassembly matters here for the same reason it does for the list: a record's size is the
    /// favorite's parameter count, so an amp with a paired cab outgrows a frame while a small
    /// stomp does not, and the partial buffer decodes as nothing at all. A reporter's XL read 18
    /// of 21 favorites, skipping three amps [solid — issue #5, 2026-09-05].
    ///
    /// A record that will not come is skipped rather than fatal: one unreadable favorite should
    /// not throw away the presets and IRs a whole-device backup has already read. The caller
    /// counts the gaps and says so.
    fn favorite_record(
        &mut self,
        index: i64,
        name: &str,
    ) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        let mut note = String::from("no reply");
        for attempt in 0..2 {
            let txn = self.bump_txn();
            let ack = match self.ir_request(cmd::STREAM, edit::favorite_read(txn, index), txn) {
                Ok(ack) => ack,
                Err(crate::Error::Rejected(m)) => {
                    note = m;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let declared = fretwire_data::stream::declared_stream_len(&ack.body);
            let first = ack.body.len();
            match self.browse_reply_bytes(ack, "favorite record") {
                Ok(bytes) => {
                    if let Some(v) = Self::reply_payload(&bytes) {
                        if attempt > 0 {
                            tracing::info!(index, %name, "favorite read on the retry");
                        }
                        return Ok(Some(v));
                    }
                    note = format!(
                        "{} bytes read, {first} in the first frame, {}",
                        bytes.len(),
                        match declared {
                            Some(d) => format!("device declared {d}"),
                            None => "no declared length".into(),
                        }
                    );
                }
                Err(e) => note = e.to_string(),
            }
        }
        tracing::warn!(index, %name, %note, "favorite could not be read — skipped");
        Ok(None)
    }

    /// The `Helix.sym` index of the first legacy cab — the cab kind an amp's legacy-cab composite
    /// form is asked by.
    fn cab_kind_legacy(&self) -> Option<i64> {
        self.catalog
            .symbols
            .index_of("HD2_Cab1x12Lead80")
            .map(|i| i as i64)
    }

    /// The `Helix.sym` index of the first mic'd cab — the other cab kind.
    fn cab_kind_micd(&self) -> Option<i64> {
        self.catalog
            .symbols
            .index_of("HD2_CabMicIr_2x12JazzRivet")
            .map(|i| i as i64)
    }

    /// Every (model, form) a user default can be saved under, derived from the symbol table: each
    /// model on its own, every amp and preamp with each cab kind, every cab with the legacy kind
    /// (a dual cab). A superset of the 1162 asks HX Edit makes on a Stomp — it skips routing nodes
    /// and asks only two preamps composite — but an ask the device has no slot for answers nil,
    /// the same as none saved [checked live 2026-09-04], so the extra ~250 cost time and nothing
    /// else. The two cab-kind ids come from the same table, so a device whose `Helix.sym` orders
    /// them elsewhere is asked by its own numbers.
    pub fn user_default_asks(&self) -> Vec<(i64, Option<i64>)> {
        let symbols = &self.catalog.symbols;
        let legacy = self.cab_kind_legacy();
        let micd = self.cab_kind_micd();
        let mut asks = Vec::with_capacity(symbols.len() * 2);
        for i in 0..symbols.len() {
            let Some((sym, _)) = symbols.by_index(i) else {
                continue;
            };
            let model = i as i64;
            asks.push((model, None));
            if sym.starts_with("HD2_Amp") || sym.starts_with("HD2_Preamp") {
                asks.extend(legacy.map(|k| (model, Some(k))));
                asks.extend(micd.map(|k| (model, Some(k))));
            } else if sym.starts_with("HD2_Cab") {
                asks.extend(legacy.map(|k| (model, Some(k))));
            }
        }
        asks
    }

    /// Read the user defaults for `asks` (op 109 each, one browse session), keeping the ones that
    /// answer with a record. `progress` is called once per ask; returning `false` stops after it.
    /// **Reads only.** A refused ask is treated as none saved.
    pub fn read_user_defaults(
        &mut self,
        asks: &[(i64, Option<i64>)],
        mut progress: impl FnMut(usize) -> bool,
    ) -> crate::Result<Vec<crate::backup::BackupUserDefault>> {
        self.in_ir_session(|s| {
            let mut out = Vec::new();
            for (n, &(model, cab_kind)) in asks.iter().enumerate() {
                let txn = s.bump_txn();
                let reply = match s.ir_request(
                    cmd::STREAM,
                    edit::user_default_read(txn, model, cab_kind),
                    txn,
                ) {
                    Ok(ack) => Self::ir_reply_payload(&ack),
                    Err(crate::Error::Rejected(m)) => {
                        tracing::debug!(model, ?cab_kind, %m, "user default ask refused");
                        None
                    }
                    Err(e) => return Err(e),
                };
                if let Some(rec) = reply.filter(|v| !v.is_nil()) {
                    let mut record = Vec::new();
                    fretwire_data::rmpv::encode::write_value(&mut record, &rec)
                        .expect("msgpack encode to Vec is infallible");
                    tracing::info!(model, ?cab_kind, bytes = record.len(), "user default");
                    out.push(crate::backup::BackupUserDefault {
                        model,
                        cab_kind,
                        record,
                    });
                }
                if !progress(n) {
                    break;
                }
            }
            Ok(out)
        })
    }

    /// Restore a device backup: every preset the file holds into its own setlist slot, every IR
    /// into its slot, and every **identified** global setting — each part only if its flag in
    /// `parts` is set. **Overwrites flash**, slot by slot.
    ///
    /// Nothing is written that the device already holds: a preset whose stored stream reads back
    /// byte-identical (op 4), an IR whose stored MD5 matches, a setting whose value matches — each
    /// is reported `Unchanged` and skipped, so a restore onto a pedal that lost one setlist writes
    /// that setlist and leaves the rest alone.
    ///
    /// Settings that nobody has identified are `Skipped`, never written — the same rule the
    /// settings panel keeps, because an unidentified id is the one thing here whose effect nobody
    /// can predict. A setting the device holds in a different type than the file is skipped too.
    ///
    /// The file's device must be this device unless `force` — a Stomp's setting ids and preset
    /// shape are not a Floor's. A preset or IR write failure **stops the restore** (the remaining
    /// items are reported `Skipped`), because both are chunked flash transfers whose failure mode
    /// is a wedged transfer state machine, and pressing on would compound it. A refused setting
    /// is reported and the rest continue.
    ///
    /// `progress` is called once per item, as in [`Self::backup_device`]; returning `false` stops
    /// after the current item.
    pub fn restore_device(
        &mut self,
        backup: &crate::backup::Backup,
        parts: crate::backup::RestoreParts,
        force: bool,
        mut progress: impl FnMut(ExportProgress) -> bool,
    ) -> crate::Result<crate::backup::RestoreReport> {
        use crate::backup::{RestoreOutcome, RestoreReport};
        let me = self.device().name;
        if backup.device != me && !force {
            return Err(crate::Error::Backup(format!(
                "this file came off a {} and this is a {me} — its settings and presets are that \
                 pedal's shape; pass force to restore anyway",
                backup.device
            )));
        }
        let names = self.device().setlist_names();
        let presets: Vec<&crate::backup::BackupPreset> = if parts.presets {
            backup.presets.iter().collect()
        } else {
            Vec::new()
        };
        let irs: Vec<&crate::backup::BackupIr> = if parts.irs {
            backup.irs.iter().collect()
        } else {
            Vec::new()
        };
        let settings: Vec<&crate::backup::BackupSetting> = if parts.settings {
            backup.settings.iter().collect()
        } else {
            Vec::new()
        };
        let total = presets.len() + irs.len() + usize::from(!settings.is_empty());
        let mut done = 0usize;
        let mut report = RestoreReport::default();
        let mut stopped: Option<String> = None;

        // Where the user was, to put them back: every preset write walks the pedal to its slot.
        let start = if presets.is_empty() {
            None
        } else {
            self.read_preset_confirmed()?.1
        };
        for p in &presets {
            let key = (p.bank, p.index);
            if let Some(why) = &stopped {
                report
                    .presets
                    .push((key, RestoreOutcome::Skipped(why.clone())));
                continue;
            }
            // Compare before writing: op 4 reads the slot in place, so a slot that still holds
            // the file's preset costs one read and no flash write. The comparison is on the
            // writable blob, not the raw stream — the stream's envelope carries the transaction
            // counter, and two exports of one untouched slot differ there (byte 12) whenever the
            // sessions' request sequences drift apart. [measured — two bank-0 exports on an HX
            // Stomp, 2026-09-03: 26 slots differed in the raw, none in the document.] A slot the
            // device answers nil for is unpopulated; a backup written since 2026-09-07 holds no
            // preset for it, so this branch meets only older files, which carry the document the
            // firmware synthesized when the sweep loaded the slot. It is read the same way — selected,
            // then read confirmed — since the write would select it anyway; the first live restore
            // wrote eight untouched "New Preset" slots for want of this. A device without op 4
            // simply writes.
            //
            // One corner stays: saving a preset flips its active snapshot's in-use flag (key
            // `10/10[n]/0`) on, so a slot backed up while virgin (in-use false) and written once
            // compares different from then on — by that one boolean — and is rewritten on every
            // later restore. Harmless and idempotent; it is the same "New Preset" either way.
            // [measured — the same eight slots, 2026-09-03]
            let unchanged = match self.read_preset_at(p.bank, p.index) {
                Ok(Some(raw)) => same_document(&raw, &p.raw),
                Ok(None) => {
                    self.goto_preset(p.bank, p.index)?;
                    match self.read_preset_confirmed() {
                        Ok((raw, _)) => same_document(&raw, &p.raw),
                        Err(_) => false,
                    }
                }
                Err(_) => false,
            };
            let outcome = if unchanged {
                RestoreOutcome::Unchanged
            } else {
                match self.restore_preset(&p.raw, p.bank, p.index, &p.name) {
                    Ok(_) => RestoreOutcome::Written,
                    Err(e) => {
                        stopped = Some(format!(
                            "stopped after preset {}:{} failed",
                            p.bank, p.index
                        ));
                        RestoreOutcome::Failed(e.to_string())
                    }
                }
            };
            tracing::info!(bank = p.bank, index = p.index, name = %p.name, ?outcome, "restore preset");
            report.presets.push((key, outcome));
            done += 1;
            if !progress(ExportProgress {
                done,
                total,
                stage: "presets",
                bank: p.bank,
                setlist: setlist_name(names, p.bank),
                name: &p.name,
            }) && stopped.is_none()
            {
                stopped = Some("cancelled".into());
            }
        }
        if let Some(start) = start
            && stopped.is_none()
        {
            self.goto_preset(start.bank, start.index)?;
        }

        // The directory carries each stored slot's MD5, which is what says whether a slot already
        // holds the file's bytes without streaming a megabyte back.
        let stored: std::collections::HashMap<i64, String> = if irs.is_empty() || stopped.is_some()
        {
            Default::default()
        } else {
            self.ir_directory()?
                .into_iter()
                .filter_map(|i| Some((i.index, i.md5?)))
                .collect()
        };
        for ir in &irs {
            if let Some(why) = &stopped {
                report
                    .irs
                    .push((ir.slot, RestoreOutcome::Skipped(why.clone())));
                continue;
            }
            let want = fretwire_data::ir::stored_md5(&ir.blob, ir.blob.len() / 4);
            let outcome = if stored.get(&ir.slot) == Some(&want) {
                RestoreOutcome::Unchanged
            } else {
                match self.ir_upload(ir.slot, &ir.name, &ir.blob, true) {
                    Ok(_) => RestoreOutcome::Written,
                    Err(e) => {
                        stopped = Some(format!("stopped after IR slot {} failed", ir.slot));
                        RestoreOutcome::Failed(e.to_string())
                    }
                }
            };
            tracing::info!(slot = ir.slot, name = %ir.name, ?outcome, "restore IR");
            report.irs.push((ir.slot, outcome));
            done += 1;
            if !progress(ExportProgress {
                done,
                total,
                stage: "irs",
                bank: 0,
                setlist: "IRs",
                name: &ir.name,
            }) && stopped.is_none()
            {
                stopped = Some("cancelled".into());
            }
        }

        for s in &settings {
            if let Some(why) = &stopped {
                report
                    .settings
                    .push((s.id, RestoreOutcome::Skipped(why.clone())));
                continue;
            }
            report.settings.push((s.id, self.restore_setting(s)));
        }
        if !settings.is_empty() {
            done += 1;
            progress(ExportProgress {
                done,
                total,
                stage: "settings",
                bank: 0,
                setlist: "Settings",
                name: "global settings",
            });
        }

        // Whatever was written, the editing context is gone.
        self.last_raw = None;
        self.clear_history();
        Ok(report)
    }

    /// One setting of a restore: write it if it is identified, the device holds it in the same
    /// type, and the value differs. See [`Self::restore_device`].
    fn restore_setting(
        &mut self,
        s: &crate::backup::BackupSetting,
    ) -> crate::backup::RestoreOutcome {
        use crate::backup::{RestoreOutcome, SettingValue};
        // This pedal's table: an id identified on another family means something else here.
        if !fretwire_protocol::settings::table_for(self.device().pid).is_writable(s.id) {
            return RestoreOutcome::Skipped("not an identified setting".into());
        }
        let current = match self.read_setting(s.id) {
            Ok(Some(v)) => v,
            Ok(None) => return RestoreOutcome::Skipped("the device does not implement it".into()),
            Err(e) => return RestoreOutcome::Failed(format!("reading it first: {e}")),
        };
        let Some(held) = SettingValue::from_rmpv(&current) else {
            return RestoreOutcome::Skipped(format!(
                "the device holds {current}, which cannot be compared"
            ));
        };
        if !held.same_type(s.value) {
            return RestoreOutcome::Skipped(format!(
                "the device holds it as {}, the file as {}",
                held.type_name(),
                s.value.type_name()
            ));
        }
        if held == s.value {
            return RestoreOutcome::Unchanged;
        }
        let txn = self.bump_txn();
        if let Err(e) = self.send_edit(edit::set_setting_value(s.id, s.value.to_rmpv(), txn)) {
            return RestoreOutcome::Failed(e.to_string());
        }
        match self.read_setting(s.id) {
            Ok(Some(v)) if SettingValue::from_rmpv(&v) == Some(s.value) => RestoreOutcome::Written,
            Ok(Some(v)) => {
                RestoreOutcome::Failed(format!("wrote {} but the device reports {v}", s.value))
            }
            Ok(None) => {
                RestoreOutcome::Failed("wrote it, but the device reports no value back".into())
            }
            Err(e) => RestoreOutcome::Failed(format!("reading it back: {e}")),
        }
    }

    /// Restore one backed-up preset into `slot` of setlist `bank`: select the slot, replay the
    /// stored stream into the edit buffer (op 21), and commit it to flash under `name` (op 71).
    /// **Overwrites that slot persistently.** Returns the re-read preset as confirmation.
    ///
    /// `bank` used to be hardcoded to 0 here, which on a Floor meant a restore always landed in
    /// FACTORY 1 whatever setlist the preset came from — see `export_setlists`.
    ///
    /// LIVE: op-21 has only been proven with mutated blobs of the *current* preset; a foreign
    /// blob (different preset) is the same mechanism but unverified until first restore test.
    pub fn restore_preset(
        &mut self,
        raw: &[u8],
        bank: i64,
        slot: i64,
        name: &str,
    ) -> crate::Result<EditorPreset> {
        let ps = fretwire_data::stream::PresetStream::parse(raw)?;
        self.goto_preset(bank, slot)?;
        // Read the freshly-selected preset before writing over it. Without this the op-21 write
        // stalls at its first chunk boundary (512 of ~2230 bytes, twice in a row, same offset):
        // every op-21 write that has ever succeeded ran on an edit buffer a read had opened
        // (op 76), and a `goto` invalidates that. The read re-opens it; with it in place the same
        // write completes. [solid — live HX Stomp, 2026-08-26]
        self.read_preset_raw()?;
        self.write_preset(ps.to_blob())?;
        self.save_preset(bank, slot, name)?;
        self.clear_history();
        self.read_preset()
    }

    /// The read sequence, returning both the reassembled stream and the current preset's identity
    /// (parsed from the op-23 read-info reply that the sequence issues anyway).
    /// Returns `(payload, identity, settled)`. `settled` is false when the device's reported
    /// identity changed between the start and the end of the stream — the blob may then belong to
    /// either preset, so a caller that needs coherent state should re-read.
    ///
    /// The per-chunk decision is [`classify_chunk`].
    fn read_preset_inner(
        &mut self,
        require_identity: bool,
    ) -> crate::Result<(Vec<u8>, Option<fretwire_data::stream::PresetInfo>, bool)> {
        // Start aligned: clear any frames left on the wire from a prior edit's fire-and-forget
        // follow-up or, crucially, the device's **unsolicited state pushes** (a footswitch bypass or
        // panel knob/snapshot change). Mid-session those would otherwise be mis-matched as this
        // read's first reply and desync the whole sequence into a bulk-IN timeout. At connect the
        // wire is already quiet, so this just costs one short read.
        let started = std::time::Instant::now();
        self.transport.drain();
        self.transport
            .drain_wire(std::time::Duration::from_millis(30), 128);

        // The non-destructive read sequence HX Edit issues on connect (decoded from startup.pcapng):
        // open the edit buffer (op 76), prepare (op 24), query identity (op 23), start the stream
        // (op 22), then paginate. This reads the *current* preset and does NOT select/change it.
        // Each structured step's reply echoes its txn (key 102) — match on it so an interleaved
        // state-push/keepalive can't be mistaken for the reply (the stream-start reply *is* chunk #0,
        // so a mismatch there yields a stream with no envelope → "key 104 missing").
        let txn = self.bump_txn();
        let open = self.edit_request_txn(
            cmd::OPEN,
            Tlv::command(op::PARAM_SET, edit::read_open(txn)).to_bytes(),
            txn,
        )?;
        tracing::info!(arg = open.arg, body = open.body.len(), "read-open reply");

        let txn = self.bump_txn();
        self.edit_request_txn(
            cmd::STREAM,
            Tlv::command(op::PARAM_SET, edit::read_prep(txn)).to_bytes(),
            txn,
        )?;

        let txn = self.bump_txn();
        let info = self.edit_request_txn(
            cmd::STREAM,
            Tlv::command(op::PARAM_SET, edit::read_info(txn)).to_bytes(),
            txn,
        )?;
        let preset_info = fretwire_data::stream::parse_preset_info(&info.body);
        tracing::info!(?preset_info, "read-info reply (current preset identity)");

        // Start the paged stream; the reply carries chunk #0 (and echoes the txn).
        let txn = self.bump_txn();
        let first = self.edit_request_txn(
            cmd::STREAM,
            Tlv::command(op::PARAM_SET, edit::stream_start(txn)).to_bytes(),
            txn,
        )?;
        tracing::info!(
            arg = first.arg,
            body = first.body.len(),
            "stream-start reply (chunk #0)"
        );

        // Reassemble: each reply's body is a chunk; request more (cmd 0x08, empty body) until the
        // stream ends. `edit_request` advances the channel offset per reply.
        //
        // The stream's envelope declares its own length (`declared_stream_len`), and we make that
        // the authority for "done". The older rule — "the first chunk shorter than chunk #0 ends
        // the stream" — is only a heuristic: on the Floor a single **empty** chunk reply can arrive
        // mid-stream (a batched keepalive/state-push mistaken for a chunk, or a zero-length packet),
        // and treating it as the terminator truncated the payload at an exact 256-byte boundary,
        // then desynced the wire. Live evidence: every truncated read the tester captured landed on a
        // multiple of 256 while every good read ended mid-chunk. With the declared length we skip a
        // premature short/empty chunk and keep reading until the payload is actually whole; the
        // heuristic still governs when the envelope length can't be read (fallback below).
        let mut payload = first.body.clone();
        let full_chunk = first.body.len();
        let target = fretwire_data::stream::declared_stream_len(&first.body);
        let mut empties = 0usize;
        for _ in 0..stream_request_cap(target) {
            if target.is_some_and(|t| payload.len() >= t) {
                break; // whole declared payload is in hand
            }
            // Bound the read in *wall-clock*, not just in chunks. The request cap bounds how many
            // requests we make, but each one can burn the full bulk-IN timeout against a device
            // that is enumerated yet no longer answering — for a ~7.4 KB preset that is ~36 × 3 s,
            // and the tester's freeze measured 121 s inside a single attempt, with three attempts
            // behind it. That is the "GUI froze" report: the pedal was already gone and we spent
            // minutes discovering it one timeout at a time. [solid — 2026-07-30 Floor session]
            if started.elapsed() > READ_DEADLINE {
                return Err(fretwire_data::Error::Stream(format!(
                    "preset read gave up after {:?} with {} of {} bytes — the device stopped \
                     answering mid-stream",
                    started.elapsed(),
                    payload.len(),
                    target.map_or("?".to_string(), |t| t.to_string()),
                ))
                .into());
            }
            let chunk = self.edit_request(cmd::CHUNK, Vec::new())?;
            let n = chunk.body.len();
            tracing::debug!(arg = chunk.arg, body = n, "chunk reply");
            match classify_chunk(n, full_chunk, payload.len(), target) {
                ChunkVerdict::Skip => {
                    empties += 1;
                    // Expected, not alarming: an empty body here is the device's `cmd 0x08`
                    // flow-control credit — the same frame it interleaves during an op-21 write —
                    // landing between two stream chunks. Skipping it is the whole point; the run is
                    // still bounded below in case the device goes quiet for real.
                    tracing::debug!(
                        got = payload.len(),
                        want = target,
                        empties,
                        "credit frame between stream chunks — skipping, continuing read",
                    );
                    // Bound consecutive empties so a wedged device still errors out.
                    if empties >= 8 {
                        break;
                    }
                }
                ChunkVerdict::Keep => {
                    payload.extend_from_slice(&chunk.body);
                    if n < full_chunk {
                        // Also expected: the device sometimes splits one 256-byte chunk across two
                        // frames, and the halves always sum back to 256 (207+49, 46+210, 12+244,
                        // 251+5 in the field logs). Every read that logged this still reassembled
                        // to exactly its declared length, so it is fragmentation, not truncation —
                        // keep it and move on. Kept at debug so it doesn't drown a real anomaly.
                        tracing::debug!(
                            got = payload.len(),
                            want = target,
                            len = n,
                            "stream chunk arrived fragmented — keeping it, continuing read",
                        );
                    } else {
                        empties = 0;
                    }
                }
                ChunkVerdict::Last => {
                    payload.extend_from_slice(&chunk.body);
                    break;
                }
            }
        }

        self.transport.drain(); // clear any batched epilogue frames
        tracing::info!(
            bytes = payload.len(),
            declared = target,
            "reassembled preset stream",
        );

        if let Some(t) = target {
            check_stream_length(payload.len(), t, "preset")
                .map_err(fretwire_data::Error::Stream)?;
        }

        // Re-ask who we're on. The op-23 identity **lags the blob by one preset**: the first read
        // after a preset change serves the new preset's stream under the *previous* preset's
        // identity. The tester's 2026-07-26 session shows it unambiguously — 19 of the 21 distinct stream
        // lengths were reported under exactly two consecutive identities, and the later of the two
        // is the one every subsequent stable read keeps. Left uncorrected this mislabels the header
        // and, since the snapshot comes from the same reply (key 92), paints the previous preset's
        // active snapshot.
        //
        // Asking again *after* the stream gives a fresher answer without touching the proven
        // open/prep/info/stream sequence. A mismatch means the device moved under us, so the blob's
        // provenance is unknown — report it and let `read_preset` decide. Failure here is
        // non-fatal: fall back to the pre-stream identity rather than turn a good read into an
        // error.
        // Log the outcome either way: this is the one step that adds a wire operation to a sequence
        // that was byte-for-byte HX Edit's, so "it silently fell back" and "it worked" must be
        // distinguishable in a field log.
        let txn = self.bump_txn();
        let after = match self.edit_request_txn(
            cmd::STREAM,
            Tlv::command(op::PARAM_SET, edit::read_info(txn)).to_bytes(),
            txn,
        ) {
            Ok(r) => {
                let parsed = fretwire_data::stream::parse_preset_info(&r.body);
                if parsed.is_none() {
                    tracing::warn!(
                        body = r.body.len(),
                        "post-stream read-info did not parse — falling back to the pre-stream identity"
                    );
                }
                parsed
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "post-stream read-info failed — falling back to the pre-stream identity \
                     (the preset name and active snapshot may lag by one preset change)"
                );
                None
            }
        };
        tracing::debug!(?after, "post-stream read-info reply");
        let settled = match (&preset_info, &after) {
            (Some(before), Some(after))
                if before.index != after.index || before.bank != after.bank =>
            {
                tracing::warn!(
                    before = ?(before.bank, before.index, &before.name),
                    after = ?(after.bank, after.index, &after.name),
                    "preset identity moved across the stream read — blob provenance is ambiguous",
                );
                false
            }
            (None, _) | (_, None) if require_identity => false,
            _ => true,
        };
        // Prefer the post-stream identity when we got one: it is never staler than the pre-stream
        // one, and when they agree the choice is moot.
        Ok((payload, after.or(preset_info), settled))
    }

    /// List all presets on the device as `(index, name)` pairs (non-destructive). Drives the
    /// browse stream (decoded from `startup.pcapng`): open the browse session (op 254) -> open the
    /// PRESETS resource (op 0) -> start the stream (op 1) -> paginate. HX Edit runs this on the
    /// primary channel, but our reconstructed handshake doesn't leave primary browse-ready; the
    /// edit channel serves the same browse resource and works, so we use it. Verified live: 126
    /// presets on the HX Stomp.
    ///
    /// Lists **bank 0**. On a device with setlists (the Helix Floor has eight) use
    /// [`Self::list_presets_in`] — this is the flat-list case and the Stomp's only one.
    pub fn list_presets(&mut self) -> crate::Result<Vec<(u16, String)>> {
        self.list_presets_in(0)
    }

    /// [`Self::list_presets`] for a specific **setlist** (`bank`). The slot of each returned preset
    /// is relative to that setlist, and pairs with `goto_preset(bank, slot)`.
    pub fn list_presets_in(&mut self, bank: i64) -> crate::Result<Vec<(u16, String)>> {
        Ok(self
            .list_preset_entries_in(bank)?
            .into_iter()
            .map(|e| (e.slot, e.name))
            .collect())
    }

    /// [`Self::list_presets_in`] keeping the whole browse row: each preset's slot **and** the
    /// stored key it arrived with. Only diagnostics want the key — `fretwire presets` footnotes a
    /// device whose presets have been moved — and the editor path takes slots and names alone, so
    /// the key can't be mistaken for an address downstream.
    ///
    /// The listing arrives in slot order and a row's *position* is its slot; the row's map key is
    /// the preset's index before it was last reordered, and addresses nothing. See
    /// [`PresetListEntry`]. Keys are numbered globally (`bank * setlist_size + slot`) — a TEMPLATES
    /// (bank 7) listing keys from 896 = 7 × 128 — which is what `base` is for: it is the offset the
    /// keys are compared against, and no longer arithmetic anything is numbered by.
    ///
    /// **This used to number the list by that key, and sort by it** — a 2026-07-29 reading of the
    /// tester's Floor dump that took his `.hxb` backup to be the stale side of the disagreement.
    /// It is the other way round: the backup, HX Edit's own listing of the same unit and all 38
    /// op-23 identities in the field logs agree with the stream *position*, and the moves predate
    /// the backup. So the sort took a correct list and shuffled it into the device's pre-reorder
    /// order — mislabelling every row below the first move and sending `goto` to the neighbouring
    /// preset. [solid — retracted 2026-08-19, see `docs/helix-floor.md`]
    pub fn list_preset_entries_in(&mut self, bank: i64) -> crate::Result<Vec<PresetListEntry>> {
        let payload = self.list_presets_raw(bank)?;
        let entries = fretwire_data::stream::parse_preset_list(&payload)?;
        let base = bank * self.device().setlist_stride();
        let reordered = listing_reordered(&entries, base);
        tracing::debug!(
            bank,
            base,
            n = entries.len(),
            reordered,
            "preset listing parsed"
        );
        Ok(entries)
    }

    /// The **raw reassembled preset-list stream** for `bank`, undecoded. Diagnostic hook: the
    /// browse's index numbering has not fully reconciled with the device's own (a listing has been
    /// seen offset from the same device's `.hxb` backup), and a captured stream is what settles it.
    pub fn list_presets_raw(&mut self, bank: i64) -> crate::Result<Vec<u8>> {
        // Retry a failed listing rather than surface it, for the same reason `read_preset` retries
        // a failed preset stream: the failures this catches are transient interleaving on the edit
        // channel, and one of them costing the user their whole preset list is out of proportion to
        // a re-read that costs a few hundred milliseconds. The tester's list came back with a run
        // of rows missing and cleared completely on reconnect. [2026-08-21 XL report, issue #3]
        let mut last_err: Option<crate::Error> = None;
        for attempt in 0..3 {
            match self.list_presets_raw_once(bank) {
                Ok(payload) => return Ok(payload),
                Err(e) => {
                    tracing::warn!(
                        attempt,
                        bank,
                        error = %e,
                        "preset-list read failed; backing off and re-reading"
                    );
                    last_err = Some(e);
                }
            }
            self.backoff_before_retry(attempt);
        }
        Err(last_err.expect("loop runs at least once"))
    }

    /// One attempt at [`Self::list_presets_raw`], without the retry.
    fn list_presets_raw_once(&mut self, bank: i64) -> crate::Result<Vec<u8>> {
        // HX Edit lists on the primary channel, but our reconstructed handshake doesn't leave
        // primary browse-ready; the edit channel is browse-capable in our session. LIVE experiment.
        let chan = channel::EDIT;
        let tlv = |body: Vec<u8>| Tlv::command(op::SESSION_OPEN, body).to_bytes();

        // Start aligned, exactly like the preset read: a prior `read_preset` (or a device state-push)
        // can leave stream frames on the wire that would otherwise be reassembled here as the list —
        // yielding a preset *blob* (binary key 104) instead of the list *array* ("key 104 is not an
        // array"). Drain, then txn-match the structured steps so chunk #0 is the real stream start.
        self.transport.drain();
        self.transport
            .drain_wire(std::time::Duration::from_millis(30), 128);

        let txn = self.bump_txn();
        let open = self.edit_request_txn(cmd::OPEN, tlv(edit::browse_open(txn)), txn)?;
        tracing::info!(arg = open.arg, body = open.body.len(), "browse-open reply");

        let txn = self.bump_txn();
        self.edit_request_txn(cmd::OPEN, tlv(edit::presets_open(txn)), txn)?;

        let txn = self.bump_txn();
        let first =
            self.edit_request_txn(cmd::STREAM, tlv(edit::presets_stream(txn, bank)), txn)?;
        tracing::info!(
            arg = first.arg,
            body = first.body.len(),
            bank,
            "preset-list stream chunk #0"
        );

        // The list stream carries the same `marker/type/len` prefix as a preset stream — a bank of
        // 128 on a Stomp puts 3259 in the length field and reassembles to exactly the 3267 that
        // implies, prefix included — so it gets the same treatment:
        // the declared length decides when the stream is done, a mid-stream empty reply is a credit
        // frame to skip rather than a terminator, a short non-empty chunk is payload, and running
        // out of requests is an error instead of a shorter list. On the old "stop at the first
        // empty or short chunk" rule one interleaved credit frame silently truncated the setlist,
        // and a truncated listing is not a cosmetic problem: the browse indices feed `goto`.
        // [2026-08-02, same failure the preset read hit in `fretwire39`]
        let mut payload = first.body.clone();
        let full_chunk = first.body.len();
        let target = fretwire_data::stream::declared_stream_len(&first.body);
        let mut empties = 0usize;
        for _ in 0..stream_request_cap(target) {
            if target.is_some_and(|t| payload.len() >= t) {
                break;
            }
            let chunk = self.channel_request(chan, cmd::CHUNK, Vec::new())?;
            let n = chunk.body.len();
            tracing::debug!(arg = chunk.arg, body = n, "list chunk");
            match classify_chunk(n, full_chunk, payload.len(), target) {
                ChunkVerdict::Skip => {
                    empties += 1;
                    if empties >= 8 {
                        break;
                    }
                }
                ChunkVerdict::Keep => {
                    payload.extend_from_slice(&chunk.body);
                    if n >= full_chunk {
                        empties = 0;
                    }
                }
                ChunkVerdict::Last => {
                    payload.extend_from_slice(&chunk.body);
                    break;
                }
            }
        }
        self.transport.drain();
        tracing::info!(
            bytes = payload.len(),
            declared = target,
            bank,
            "reassembled preset-list stream"
        );
        // Same guard as the preset read, and symmetric for the same reason. A listing that ran
        // *long* used to be accepted silently, and a spliced one still parses — it just parses into
        // the wrong rows, which is what the tester saw as "rows 009-015 missing and 008 blank" while
        // the panel showed the right preset. A short listing is no more cosmetic: the browse
        // positions it yields are what `goto` addresses. [2026-08-21 XL report, issue #3]
        if let Some(t) = target {
            check_stream_length(payload.len(), t, "preset-list")
                .map_err(fretwire_data::Error::Stream)?;
        }
        Ok(payload)
    }

    /// Read the preset stored at `bank`/`slot` **without loading it** (op 4).
    ///
    /// Returns the same reassembled document [`Self::read_preset_raw`] returns for the edit buffer,
    /// so it parses with [`fretwire_data::stream::PresetStream::parse`] like any other. The device's
    /// active preset and edit buffer are untouched: nothing is selected and no edit is committed.
    ///
    /// This is the cheap path for reading a whole setlist. The alternative — `goto` then read, per
    /// slot — makes the pedal load all 128 presets and takes tens of minutes; see
    /// [`Self::export_setlists`].
    ///
    /// `Ok(None)` means the device answered but had no document to give — see
    /// [`fretwire_data::stream::is_empty_slot_reply`]. That is not an error and not an empty
    /// preset (an unused slot still streams a full default document); the slot has to be read the
    /// slow way instead.
    ///
    /// **Reads only.** Its inverse (write a document into a slot) is not implemented.
    pub fn read_preset_at(&mut self, bank: i64, slot: i64) -> crate::Result<Option<Vec<u8>>> {
        // Same retry rationale as `list_presets_raw`: the failures worth catching here are transient
        // interleaving on the edit channel, and a backup that loses one preset out of 128 to a
        // recoverable blip is worse than re-reading it.
        let mut last_err: Option<crate::Error> = None;
        for attempt in 0..3 {
            match self.read_preset_at_once(bank, slot) {
                // Including `None`: a nil answer is the device's real answer, and re-asking twice
                // more only slows the sweep down to arrive at the same place.
                Ok(None) => return Ok(None),
                // A blob that reassembled but does not parse is the same transient as a short
                // read — a stray frame spliced into the stream — and until 2026-09-04 it was the
                // one failure that still got past the retries: the export checked it *after*
                // this returned and aborted on the spot. A backup-device run on the owner's Stomp
                // died that way ("no MessagePack envelope root") and the re-run was clean.
                Ok(Some(raw)) => match fretwire_data::stream::PresetStream::parse(&raw) {
                    Ok(_) => return Ok(Some(raw)),
                    Err(e) => {
                        tracing::warn!(
                            attempt, bank, slot, error = %e,
                            "slot read reassembled but does not parse; re-reading"
                        );
                        last_err = Some(e.into());
                    }
                },
                Err(e) => {
                    tracing::warn!(attempt, bank, slot, error = %e, "slot read failed; re-reading");
                    last_err = Some(e);
                }
            }
            self.backoff_before_retry(attempt);
        }
        Err(last_err.expect("loop runs at least once"))
    }

    /// One attempt at [`Self::read_preset_at`], without the retry.
    fn read_preset_at_once(&mut self, bank: i64, slot: i64) -> crate::Result<Option<Vec<u8>>> {
        // Op 4 rides the same channel and the same prologue as the preset *listing* (op 1) — it is
        // the browse side of the protocol, not the edit-buffer side — and only its target differs,
        // by naming a slot alongside the bank.
        let chan = channel::EDIT;
        let tlv = |body: Vec<u8>| Tlv::command(op::SESSION_OPEN, body).to_bytes();

        // Start aligned, for the reason the listing and the preset read both do: a state push or a
        // prior stream's leftovers would otherwise be reassembled as this document.
        self.transport.drain();
        self.transport
            .drain_wire(std::time::Duration::from_millis(30), 128);

        // Inside a backup's transfer session op 4 goes out bare, as HX Edit sends it there: the
        // browse-open is op 254, which is also the session's close.
        if !self.in_transfer {
            let txn = self.bump_txn();
            self.edit_request_txn(cmd::OPEN, tlv(edit::browse_open(txn)), txn)?;

            let txn = self.bump_txn();
            self.edit_request_txn(cmd::OPEN, tlv(edit::presets_open(txn)), txn)?;
        }

        let txn = self.bump_txn();
        let first =
            self.edit_request_txn(cmd::STREAM, tlv(edit::read_preset_at(txn, bank, slot)), txn)?;
        tracing::info!(
            arg = first.arg,
            body = first.body.len(),
            bank,
            slot,
            "slot-read stream chunk #0"
        );

        // A nil answer arrives whole in chunk #0, so check before paging for more.
        if fretwire_data::stream::is_empty_slot_reply(&first.body) {
            self.transport.drain();
            tracing::info!(bank, slot, "slot answered nil — no document to stream");
            return Ok(None);
        }

        let payload = self.drain_chunked_stream(chan, first.body, "slot-read")?;
        tracing::info!(
            bytes = payload.len(),
            bank,
            slot,
            "reassembled slot document"
        );
        Ok(Some(payload))
    }

    // ---- IR (impulse response) slots ----
    //
    // The device's user-IR store, which HX Edit is otherwise the only way to reach. Everything here
    // rides the browse envelope (TLV `SESSION_OPEN`), not the edit envelope, and every transaction
    // sits between an op-255 begin and an op-254 end.

    /// Run `f` inside an open IR session (op 255 … op 254).
    ///
    /// The close is sent whether or not `f` succeeded — leaving the device with a session open is
    /// how the next unrelated read starts decoding somebody else's stream.
    fn in_ir_session<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> crate::Result<T>,
    ) -> crate::Result<T> {
        // Start aligned for the same reason the preset listing does: a state push or a prior
        // stream's leftovers would otherwise be reassembled as this reply.
        self.transport.drain();
        self.transport
            .drain_wire(std::time::Duration::from_millis(30), 128);

        // A backup's transfer session is already open, and this one's close would end it.
        if self.in_transfer {
            let out = f(self);
            self.transport.drain();
            return out;
        }

        let txn = self.bump_txn();
        self.ir_request(cmd::OPEN, edit::ir_session_begin(txn), txn)?;
        let out = f(self);
        self.send_session_end();
        self.transport.drain();
        out
    }

    /// Run `f` inside **one** op-255 transfer session that the readers it calls share — the shape
    /// of HX Edit's backup, which opens 255 once, reads the IRs, favorite records, user defaults
    /// and every preset (op 4) inside it, and sends 254 only after the last one.
    ///
    /// That session is what keeps "Transferring data…" on the pedal's screen, and it should stay
    /// there until the backup is done: a backup that opened a session per section and swept the
    /// presets outside any of them cleared the banner ten-odd seconds before it finished, which
    /// invites someone to unplug a pedal mid-read (issue #30). [solid — from
    /// `favorite_add_delete_backup.pcapng`: one 255, then 12/11, 113 ×2, 109 ×1160, 4 ×126, one 254]
    fn in_transfer_session<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> crate::Result<T>,
    ) -> crate::Result<T> {
        self.transport.drain();
        self.transport
            .drain_wire(std::time::Duration::from_millis(30), 128);

        let txn = self.bump_txn();
        self.ir_request(cmd::OPEN, edit::ir_session_begin(txn), txn)?;
        self.in_transfer = true;
        let out = f(self);
        self.end_transfer_session();
        self.transport.drain();
        out
    }

    /// Close the transfer session [`Self::in_transfer_session`] opened, early — before anything
    /// that has only ever been run outside one. A no-op once it is closed.
    fn end_transfer_session(&mut self) {
        if std::mem::take(&mut self.in_transfer) {
            self.send_session_end();
        }
    }

    /// Send op 254. The close is sent whether or not the session's work succeeded.
    fn send_session_end(&mut self) {
        let txn = self.bump_txn();
        let closed = self.ir_request(cmd::STREAM, edit::ir_session_end(txn), txn);
        if let Err(e) = closed {
            // Worth a line but not worth losing the result over: the session times out on its own.
            tracing::warn!(error = %e, "IR session did not close cleanly");
        }
    }

    /// Run `f` after the plain **browse prologue** — a drain and one op-254 browse-open — with no
    /// op-255 transfer session around it.
    ///
    /// This is how HX Edit reads the favorites list and the IR directory at connect: ops 112 and 13
    /// go out straight after the same 254/0 prologue the preset listing uses, and only the backup
    /// sweep (the IR blobs, the favorite records, the user defaults) gets wrapped in a 255 session.
    ///
    /// **A read inside a 255 session puts "Transferring data…" on the device's screen** — which is
    /// right for a backup and wrong for opening the editor (issue #22). It is the pair that does it,
    /// not either half [solid — live on the owner's Stomp, 2026-09-14, ten runs per cell]:
    ///
    /// | sent | screen |
    /// |---|---|
    /// | connect and hang up | clean |
    /// | 255 open, 112, 254 close | clean |
    /// | op 113 record reads, no session | clean |
    /// | 255 open, 112, 113 per favorite, 254 close | **flashes** |
    ///
    /// So the records are not the problem and the session is not the problem; moving a record
    /// *inside* a session is. Reads that do not need the session run through here instead.
    fn in_browse_prologue<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> crate::Result<T>,
    ) -> crate::Result<T> {
        // Start aligned, for the same reason the preset listing does: a state push or a prior
        // stream's leftovers would otherwise be reassembled as this reply.
        self.transport.drain();
        self.transport
            .drain_wire(std::time::Duration::from_millis(30), 128);

        // Inside a backup's transfer session the banner is wanted, and this op 254 would close it.
        if !self.in_transfer {
            let txn = self.bump_txn();
            self.ir_request(cmd::OPEN, edit::browse_open(txn), txn)?;
        }
        let out = f(self);
        self.transport.drain();
        out
    }

    /// Send one IR-session command and hand back the reply, refusals included.
    fn ir_request(&mut self, command: u8, body: Vec<u8>, txn: u16) -> crate::Result<Frame> {
        let tlv = Tlv::command(op::SESSION_OPEN, body).to_bytes();
        let ack = self.edit_request_txn(command, tlv, txn)?;
        if let Some((rejected, code)) = fretwire_data::stream::parse_edit_rejection(&ack.body)
            && rejected == txn
        {
            return Err(crate::Error::Rejected(format!(
                "IR command — device code {code}{}",
                match code {
                    -3 =>
                        " (the device would not take that — an opcode it does not know here, \
                            a slot out of range, or the wrong target shape for this op)",
                    _ => "",
                }
            )));
        }
        Ok(ack)
    }

    /// The `104` payload of an IR reply, if it carries one.
    fn ir_reply_payload(ack: &Frame) -> Option<fretwire_data::rmpv::Value> {
        Self::reply_payload(&ack.body)
    }

    /// The envelope of a reply, whole, for the readers that return what the device said rather than
    /// one known key out of it.
    ///
    /// Prefers a root carrying the transaction key `102` — every reply envelope leads with it, which
    /// is the same handle [`reply_txn`] reads — so the length-marker decoy described on
    /// [`Self::reply_payload`] cannot outbid the real root here either. Falls back to the plain
    /// longest match, so a reply shaped in some way we have not met still comes back as it did.
    fn reply_root(body: &[u8]) -> Option<fretwire_data::rmpv::Value> {
        fretwire_data::stream::locate_root_where(body, 32, |v| {
            fretwire_data::stream::map_get(v, edit::K_TXN).is_some()
        })
        .or_else(|| fretwire_data::stream::locate_root(body, 32))
        .map(|r| r.value)
    }

    /// Envelope key 104 out of a complete browse-side reply.
    ///
    /// The scan is **restricted to a root that carries key 104**, because longest-match alone picks
    /// the wrong one whenever the declared length's low byte is itself a container marker: the byte
    /// at offset 4 sits directly in front of the real root, and `0x82` (fixmap, 2 pairs) or `0x94`
    /// (fixarray, 4) swallows the envelope as its own last element, consuming four bytes more and
    /// winning. See [`fretwire_data::stream::locate_root_where`].
    ///
    /// That is two lengths in every 256, and it is what was still eating a tester's favorites after
    /// the reassembly fix: four records of exactly 138 bytes — declared 130, `0x82` — read whole
    /// off the wire and decoded to nothing. [solid — issue #5, 2026-09-06]
    fn reply_payload(bytes: &[u8]) -> Option<fretwire_data::rmpv::Value> {
        let root = fretwire_data::stream::locate_root_where(bytes, 32, |v| {
            fretwire_data::stream::map_get(v, 104).is_some()
        })?;
        fretwire_data::stream::map_get(&root.value, 104).cloned()
    }

    /// Whether a reply frame holds the whole reply, by its own declared length. A reply that
    /// declares more than the frame carries is the head of a chunked stream and must be
    /// reassembled before it will decode at all.
    fn reply_is_complete(body: &[u8]) -> bool {
        fretwire_data::stream::declared_stream_len(body).is_none_or(|n| body.len() >= n)
    }

    /// The complete bytes of a browse-side reply: the frame as it came when that is the whole of
    /// it, and the reassembled stream when the device declared more.
    ///
    /// **This is the fix for "my favorites came back empty".** A listing's size scales with what
    /// the user has, and every browse-side listing was read from the first frame alone: one entry
    /// fits, twenty-one do not, and the partial buffer then fails to decode as MessagePack. The
    /// owner's Stomp has two favorites and read them correctly; a tester's HX Stomp XL has
    /// twenty-one and backed up **none**, silently, because the decode failure was being treated
    /// as "the device has none". [solid — issue #5, 2026-09-05; op 13's IR directory had the same
    /// latent bug, and 128 IR records would have hit it]
    fn browse_reply_bytes(&mut self, ack: Frame, what: &str) -> crate::Result<Vec<u8>> {
        if Self::reply_is_complete(&ack.body) {
            return Ok(ack.body);
        }
        tracing::debug!(
            what,
            first = ack.body.len(),
            declared = ?fretwire_data::stream::declared_stream_len(&ack.body),
            "reply is chunked — reassembling"
        );
        self.drain_chunked_stream(channel::EDIT, ack.body, what)
    }

    /// Select slot `slot` and return the metadata the device answers with (op 12).
    ///
    /// Selecting is a **read**: it names the slot a following [`Self::ir_export`] would stream, and
    /// the reply carries the slot's index, blob checksum, name and format flags. Nothing is written.
    fn ir_select(&mut self, slot: i64) -> crate::Result<Option<fretwire_data::ir::IrSlot>> {
        let txn = self.bump_txn();
        let ack = self.ir_request(cmd::STREAM, edit::ir_select(txn, slot), txn)?;
        Ok(Self::ir_reply_payload(&ack)
            .as_ref()
            .and_then(fretwire_data::ir::parse_slot))
    }

    /// Read one IR slot's metadata. **Reads only.**
    pub fn ir_info(&mut self, slot: i64) -> crate::Result<Option<fretwire_data::ir::IrSlot>> {
        self.in_ir_session(|s| s.ir_select(slot))
    }

    /// The device's IR directory: the populated slots, in one request (op 13). **Reads only.**
    ///
    /// Op 13 is the commit an upload ends with, but standalone it is simply a listing — and the
    /// records it returns carry the **MD5 of each slot's stored bytes**, which a per-slot select
    /// does not. One round trip instead of 128, so this is the listing; [`Self::ir_scan`] is for
    /// when the empty slots matter too.
    ///
    /// **One POD Go's op-13 reply listed nothing** — its owner's IR panel came up empty until the
    /// per-slot scan ran (issue #15, 2026-09-02). A second owner's pedal lists all seven of its
    /// IRs in the ordinary shape (2026-10-14), chunked past the first frame, so the first was
    /// likely the chunked-reply bug [`Self::browse_reply_bytes`] fixed on 09-05. Unconfirmed, so
    /// an empty directory on a POD Go still falls back to the scan.
    pub fn ir_directory(&mut self) -> crate::Result<Vec<fretwire_data::ir::IrSlot>> {
        // Behind the browse prologue, as HX Edit reads it at connect: inside a 255 session the
        // read flashes "Transferring data…", once at the start of every backup (issue #30).
        let dir = self.in_browse_prologue(Self::ir_commit)?;
        if dir.is_empty() && self.device().is_pod_go() {
            tracing::info!(
                "the IR directory (op 13) listed nothing on a POD Go — scanning the slots instead"
            );
            return self.ir_scan();
        }
        Ok(dir)
    }

    /// Every IR slot's metadata, empty ones included, one op-12 select at a time. **Reads only.**
    ///
    /// 128 small replies rather than a megabyte of audio, but still 128 round trips — prefer
    /// [`Self::ir_directory`] unless the empty slots are the point. Slots that answer nothing end
    /// the sweep rather than erroring: a device with fewer slots should shorten the list, not fail
    /// it.
    pub fn ir_scan(&mut self) -> crate::Result<Vec<fretwire_data::ir::IrSlot>> {
        self.in_ir_session(|s| {
            let mut out = Vec::new();
            for slot in 0..fretwire_data::ir::IR_SLOTS as i64 {
                match s.ir_select(slot) {
                    Ok(Some(info)) => out.push(info),
                    Ok(None) => {
                        tracing::debug!(slot, "IR slot answered nothing — ending the sweep");
                        break;
                    }
                    Err(e) => {
                        tracing::warn!(slot, error = %e, "IR slot refused — ending the sweep");
                        break;
                    }
                }
            }
            Ok(out)
        })
    }

    /// Read an IR slot's audio blob and metadata (op 12, then the op-11 stream). **Reads only.**
    ///
    /// The blob is [`fretwire_data::ir::IR_BLOB_LEN`] bytes of little-endian `f32`; wrap it with
    /// [`fretwire_data::ir::to_wav`] to get a file. `Ok(None)` means the slot is empty.
    ///
    /// The blob's own checksum is verified against the one the metadata reports, so a torn transfer
    /// is an error rather than a file that is quietly four samples short.
    pub fn ir_export(
        &mut self,
        slot: i64,
    ) -> crate::Result<Option<(fretwire_data::ir::IrSlot, Vec<u8>)>> {
        self.in_ir_session(|s| {
            let Some(info) = s.ir_select(slot)? else {
                return Ok(None);
            };
            if !info.is_used() {
                tracing::info!(slot, "IR slot is empty — nothing to export");
                return Ok(None);
            }
            let txn = s.bump_txn();
            let first = s.ir_request(cmd::STREAM, edit::ir_stream(txn, slot), txn)?;
            tracing::info!(
                arg = first.arg,
                body = first.body.len(),
                slot,
                "IR stream chunk #0"
            );
            let payload = s.drain_chunked_stream(channel::EDIT, first.body, "IR")?;

            // The stream carries the same `marker/type/len` prefix a preset document does, so the
            // blob is what follows the MessagePack header rather than the whole payload.
            let blob = fretwire_data::stream::locate_root_where(&payload, 64, |v| {
                fretwire_data::stream::map_get(v, 104).is_some()
            })
            .and_then(|root| {
                fretwire_data::stream::map_get(&root.value, 104)
                    .and_then(fretwire_data::stream::value_bytes)
                    .map(<[u8]>::to_vec)
            })
            .ok_or_else(|| {
                fretwire_data::Error::Stream(format!(
                    "IR slot {slot}: the stream carried no blob at key 104 \
                         ({} bytes reassembled)",
                    payload.len()
                ))
            })?;

            if blob.len() != fretwire_data::ir::IR_BLOB_LEN {
                return Err(fretwire_data::Error::Stream(format!(
                    "IR slot {slot}: expected {} bytes, got {}",
                    fretwire_data::ir::IR_BLOB_LEN,
                    blob.len()
                ))
                .into());
            }
            // The device told us what this blob should sum to; a mismatch means the reassembly is
            // wrong, and writing that back to another slot would carry the damage with it.
            let got = fretwire_protocol::edit::ir_checksum(&blob);
            if let Some(want) = info.checksum
                && want != got
            {
                return Err(fretwire_data::Error::Stream(format!(
                    "IR slot {slot}: checksum {got:#010x} does not match the device's {want:#010x}"
                ))
                .into());
            }
            tracing::info!(slot, name = %info.name, bytes = blob.len(), "exported IR");
            Ok(Some((info, blob)))
        })
    }

    /// **Probe**: send `op_id` inside an IR session and return whatever comes back.
    ///
    /// The IR op family is only partly mapped — 9 upload, 11 stream, 12 select, 13 commit, with 10
    /// conspicuously absent — and this is how the gaps get filled. `kind` adds the `101: 2` that
    /// ops 11 and 13 carry; `select` sends an op-12 select for the slot first, since op 11 only
    /// works that way and a delete might too.
    ///
    /// It can write: an unmapped opcode can do anything. Only point it at an expendable slot.
    pub fn ir_probe(
        &mut self,
        op_id: i64,
        slot: i64,
        kind: bool,
        select: bool,
    ) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        use fretwire_data::rmpv::Value;
        self.in_ir_session(|s| {
            if select {
                let picked = s.ir_select(slot)?;
                tracing::info!(slot, ?picked, "probe: selected the slot first");
            }
            let txn = s.bump_txn();
            let mut target = vec![(Value::from(112), Value::from(slot))];
            if kind {
                target.push((Value::from(101), Value::from(2)));
            }
            let body = Value::Map(vec![
                (Value::from(102), Value::from(txn)),
                (Value::from(100), Value::from(op_id)),
                (Value::from(101), Value::Map(target)),
            ]);
            let mut encoded = Vec::new();
            fretwire_data::rmpv::encode::write_value(&mut encoded, &body)
                .expect("msgpack encode to Vec is infallible");
            let tlv = Tlv::command(op::SESSION_OPEN, encoded).to_bytes();
            let ack = s.edit_request_txn(cmd::STREAM, tlv, txn)?;
            if let Some((rejected, code)) = fretwire_data::stream::parse_edit_rejection(&ack.body)
                && rejected == txn
            {
                tracing::warn!(op_id, slot, kind, select, code, "probe refused");
                return Ok(Some(Value::from(format!("REFUSED code {code}"))));
            }
            Ok(Self::ir_reply_payload(&ack))
        })
    }

    /// **Probe**: send `op_id` with an arbitrary target on the browse side — the channel and
    /// session the IR family, the favorites ops (112/113) and the user-default read (op 109) share —
    /// and return whatever comes back, refusals included.
    ///
    /// `target` is the op's key-101 map; `None` sends `101: nil`, which is what op 112 takes. Same
    /// warning as [`Self::ir_probe`]: an unmapped opcode can do anything.
    ///
    /// `session` picks the framing: an op-255 transfer session, or the plain browse prologue HX Edit
    /// uses at connect. It is a probe knob with a real answer behind it — flipping it is how issue
    /// #22's "Transferring data…" was pinned to the framing rather than to the ops.
    pub fn browse_probe(
        &mut self,
        op_id: i64,
        target: Option<Vec<(fretwire_data::rmpv::Value, fretwire_data::rmpv::Value)>>,
        session: bool,
    ) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        let run = |s: &mut Self| Self::browse_probe_once(s, op_id, target);
        if session {
            self.in_ir_session(run)
        } else {
            self.in_browse_prologue(run)
        }
    }

    /// One probe send, with whatever framing the caller has already opened.
    fn browse_probe_once(
        &mut self,
        op_id: i64,
        target: Option<Vec<(fretwire_data::rmpv::Value, fretwire_data::rmpv::Value)>>,
    ) -> crate::Result<Option<fretwire_data::rmpv::Value>> {
        use fretwire_data::rmpv::Value;
        let txn = self.bump_txn();
        let body = Value::Map(vec![
            (Value::from(102), Value::from(txn)),
            (Value::from(100), Value::from(op_id)),
            (
                Value::from(101),
                target.map(Value::Map).unwrap_or(Value::Nil),
            ),
        ]);
        let mut encoded = Vec::new();
        fretwire_data::rmpv::encode::write_value(&mut encoded, &body)
            .expect("msgpack encode to Vec is infallible");
        let tlv = Tlv::command(op::SESSION_OPEN, encoded).to_bytes();
        let ack = self.edit_request_txn(cmd::STREAM, tlv, txn)?;
        if let Some((rejected, code)) = fretwire_data::stream::parse_edit_rejection(&ack.body)
            && rejected == txn
        {
            tracing::warn!(op_id, code, "browse probe refused");
            return Ok(Some(Value::from(format!("REFUSED code {code}"))));
        }
        Ok(Self::ir_reply_payload(&ack))
    }

    /// Upload an IR into slot `slot` (op 9, then the op-13 commit).
    ///
    /// **This writes device flash.** Not firmware — user data, in the same risk class as
    /// `save_preset` — but unlike every other edit in this crate it does not live in the edit
    /// buffer and cannot be undone by reloading. `overwrite` has to be set to write over a slot
    /// that already holds an IR; without it an occupied slot is an error rather than a surprise.
    ///
    /// `blob` is little-endian `f32` and must be a length the device stores — 256, 512, 1024 or
    /// 2048 samples. The declared length is derived from it, never passed in, because sending more
    /// data than the declared length covers wedges the device's transfer state machine.
    ///
    /// Returns the slot as the device reports it afterwards, having checked both the word sum and
    /// the MD5 the directory reports for the stored bytes.
    pub fn ir_upload(
        &mut self,
        slot: i64,
        name: &str,
        blob: &[u8],
        overwrite: bool,
    ) -> crate::Result<fretwire_data::ir::IrSlot> {
        let samples = blob.len() / 4;
        if fretwire_protocol::edit::ir_length_code(samples).is_none()
            || !blob.len().is_multiple_of(4)
        {
            return Err(fretwire_data::Error::Stream(format!(
                "an IR must be 256, 512, 1024 or 2048 samples; this one is {samples} \
                 ({} bytes)",
                blob.len()
            ))
            .into());
        }
        self.check_ir_slot(slot)?;
        let sent_checksum = fretwire_protocol::edit::ir_checksum(blob);
        let sent_md5 = fretwire_data::ir::stored_md5(blob, samples);

        self.in_ir_session(|s| {
            // Look before writing. The device will happily overwrite an occupied slot, and an IR
            // the user paid for is not recoverable from anywhere else once it is gone.
            if let Some(existing) = s.ir_select(slot)?
                && existing.is_used()
                && !overwrite
            {
                return Err(crate::Error::Rejected(format!(
                    "IR slot {slot} already holds \"{}\" — pass overwrite to replace it",
                    existing.display_name()
                )));
            }

            let txn = s.bump_txn();
            let body = fretwire_protocol::edit::ir_upload(txn, slot, name, blob)
                .expect("blob length checked above");
            let tlv = Tlv::command(op::SESSION_OPEN, body).to_bytes();
            let acked = s.send_chunked_tlv(tlv, txn, "an IR upload", RECOVER_IR)?;
            // The op-9 reply is `103: 1`, not the usual `0`, and the real completion arrives
            // afterwards as a status push echoing the same transaction — so a missing ack here is
            // worth a line but is not the verdict. The re-reads below are.
            tracing::info!(
                slot,
                acked,
                samples,
                checksum = sent_checksum,
                "IR upload sent"
            );

            let directory = s.ir_commit()?;
            tracing::info!(slots = directory.len(), "IR store committed");

            // The directory reports the MD5 of what the device actually stored, padding included.
            // That is a far stronger check than the word sum, which any reordering of the samples
            // collides with — and it costs nothing, since the commit answers with it anyway.
            if let Some(entry) = directory.iter().find(|e| e.index == slot)
                && let Some(got) = entry.md5.as_deref()
                && got != sent_md5
            {
                return Err(fretwire_data::Error::Stream(format!(
                    "IR slot {slot}: the device stored bytes hashing to {got}, not the \
                     {sent_md5} we sent"
                ))
                .into());
            }

            // Ask the device what it now holds, rather than trusting the commit.
            let landed = s.ir_select(slot)?.ok_or_else(|| {
                fretwire_data::Error::Stream(format!(
                    "IR slot {slot} gave no metadata after the upload"
                ))
            })?;
            if landed.checksum != Some(sent_checksum) {
                return Err(fretwire_data::Error::Stream(format!(
                    "IR slot {slot}: the device reports checksum {:#010x} after an upload of \
                     {sent_checksum:#010x} — the write did not land intact",
                    landed.checksum.unwrap_or(0)
                ))
                .into());
            }
            Ok(landed)
        })
    }

    /// Empty IR slot `slot` (op 15). **Writes device flash.**
    ///
    /// Emptying an already-empty slot is not an error — the device answers 0. Export the slot
    /// first if its contents matter: there is no undo, and an IR is not recoverable from the
    /// preset that references it.
    pub fn ir_delete(&mut self, slot: i64) -> crate::Result<fretwire_data::ir::IrSlot> {
        self.check_ir_slot(slot)?;
        self.in_ir_session(|s| {
            let txn = s.bump_txn();
            s.ir_request(
                cmd::OPEN,
                fretwire_protocol::edit::ir_delete(txn, slot),
                txn,
            )?;
            s.ir_commit()?;
            let landed = s.ir_select(slot)?.ok_or_else(|| {
                fretwire_data::Error::Stream(format!(
                    "IR slot {slot} gave no metadata after the delete"
                ))
            })?;
            if landed.is_used() {
                return Err(fretwire_data::Error::Stream(format!(
                    "IR slot {slot} still reports {} stored samples after a delete",
                    landed.stored_samples()
                ))
                .into());
            }
            tracing::info!(slot, "IR slot emptied");
            Ok(landed)
        })
    }

    /// Rename the IR in slot `slot` (op 10). **Writes device flash**, but only the name — the
    /// samples are untouched.
    pub fn ir_rename(&mut self, slot: i64, name: &str) -> crate::Result<fretwire_data::ir::IrSlot> {
        self.check_ir_slot(slot)?;
        self.in_ir_session(|s| {
            let txn = s.bump_txn();
            s.ir_request(
                cmd::OPEN,
                fretwire_protocol::edit::ir_rename(txn, slot, name),
                txn,
            )?;
            s.ir_commit()?;
            let landed = s.ir_select(slot)?.ok_or_else(|| {
                fretwire_data::Error::Stream(format!(
                    "IR slot {slot} gave no metadata after the rename"
                ))
            })?;
            tracing::info!(slot, name = %landed.name, "IR slot renamed");
            Ok(landed)
        })
    }

    /// Commit a pending IR write (op 13) and return the directory it answers with.
    fn ir_commit(&mut self) -> crate::Result<Vec<fretwire_data::ir::IrSlot>> {
        let txn = self.bump_txn();
        let ack = self.ir_request(cmd::OPEN, fretwire_protocol::edit::ir_commit(txn), txn)?;
        // Reassembled when the device declares more than one frame: 128 IR records do not fit
        // one, the same way twenty-one favorites do not (issue #5).
        let body = self.browse_reply_bytes(ack, "IR directory")?;
        let payload = Self::reply_payload(&body);
        let dir = payload
            .as_ref()
            .map(fretwire_data::ir::parse_directory)
            .unwrap_or_default();
        // The whole reply, so a `RUST_LOG=debug` log from a pedal whose directory parses to
        // nothing (the POD Go, so far) carries the bytes needed to read it.
        tracing::debug!(
            records = dir.len(),
            ?body,
            ?payload,
            "IR directory reply (op 13)"
        );
        Ok(dir)
    }

    /// Reject a slot index the device does not have, before anything is sent.
    fn check_ir_slot(&self, slot: i64) -> crate::Result<()> {
        if (0..fretwire_data::ir::IR_SLOTS as i64).contains(&slot) {
            Ok(())
        } else {
            Err(fretwire_data::Error::Stream(format!(
                "IR slot {slot} is out of range (0..{})",
                fretwire_data::ir::IR_SLOTS
            ))
            .into())
        }
    }

    /// Reassemble a chunked stream whose chunk #0 is already in hand, on `chan`.
    ///
    /// The rules are the ones the preset read and the preset listing arrived at the hard way: the
    /// envelope's declared length decides when the stream is done, a mid-stream **empty** reply is a
    /// flow-control credit to skip rather than a terminator, a short non-empty chunk is payload, and
    /// coming up short is an error rather than a quietly truncated result.
    ///
    /// Those two callers deliberately keep their own copies. Both sit on the path that produced
    /// every lockup in `docs/helix-floor.md`, each carries timeout and retry behaviour the other
    /// does not, and folding three readers into one shared loop is a refactor to make on purpose
    /// with hardware to hand — not a side effect of adding a third.
    fn drain_chunked_stream(
        &mut self,
        chan: (u16, u16),
        first_chunk: Vec<u8>,
        what: &str,
    ) -> crate::Result<Vec<u8>> {
        let full_chunk = first_chunk.len();
        let target = fretwire_data::stream::declared_stream_len(&first_chunk);
        let mut payload = first_chunk;
        let mut empties = 0usize;
        for _ in 0..stream_request_cap(target) {
            if target.is_some_and(|t| payload.len() >= t) {
                break;
            }
            let chunk = self.channel_request(chan, cmd::CHUNK, Vec::new())?;
            let n = chunk.body.len();
            match classify_chunk(n, full_chunk, payload.len(), target) {
                ChunkVerdict::Skip => {
                    empties += 1;
                    if empties >= 8 {
                        break;
                    }
                }
                ChunkVerdict::Keep => {
                    payload.extend_from_slice(&chunk.body);
                    if n >= full_chunk {
                        empties = 0;
                    }
                }
                ChunkVerdict::Last => {
                    payload.extend_from_slice(&chunk.body);
                    break;
                }
            }
        }
        self.transport.drain();
        if let Some(t) = target {
            check_stream_length(payload.len(), t, what).map_err(fretwire_data::Error::Stream)?;
        }
        Ok(payload)
    }

    /// Cleanly tear down the session, returning the pedal to standalone operation.
    ///
    /// HX Edit ends every session by sending a **session-close** frame (cmd `0x02`, *empty* body)
    /// on each channel — in the order **status → edit → primary** — which the device acks with the
    /// same opcode (verified in `launch_hx_*_close*.pcapng`). Skipping this leaves the device
    /// believing the editor is still attached: the front panel stays in the "connected" state and
    /// acts locked/wonky until power-cycled. Calling this (or just dropping the `Session`) is the fix.
    ///
    /// Sent **request/response** — HX Edit reads each ack at shutdown, and (verified on hardware) the
    /// device needs that beat plus a brief settle before the interface is released; firing the frames
    /// blind and dropping the interface immediately does **not** release the panel. Each close frame
    /// carries the channel's running `seq`/`arg` (the read path tracks them; un-tracked channels
    /// continue from the handshake seed). Idempotent.
    ///
    /// status and edit ack promptly; **primary often doesn't** (our reconstructed handshake diverges
    /// on that channel) — and the panel releases regardless — so we cap each ack wait short
    /// ([`CLOSE_ACK_WAIT`]) rather than block the full transport timeout on the primary miss.
    pub fn close(&mut self) -> crate::Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        if self.device_lost {
            // Nothing is reading the other end. Each close frame would burn the full write timeout
            // before failing (three channels — six seconds of teardown on a pedal that is going to
            // be power-cycled anyway), and the panel unlocks on the power cycle regardless.
            tracing::info!("skipping session close — the device stopped responding");
            return Ok(());
        }
        // A transfer session left open keeps "Transferring data…" on the pedal after we are gone.
        self.end_transfer_session();
        for (src, dst) in [channel::STATUS, channel::EDIT, channel::PRIMARY] {
            let seq = self.next_seq(src);
            let arg = self.cur_arg(src);
            let frame = Frame::new(src, dst, seq, cmd::SESSION_CLOSE, arg, Vec::new());
            match self.transport.request_within(&frame, CLOSE_ACK_WAIT) {
                Ok(reply) => tracing::debug!(
                    src = format_args!("{src:#06x}"),
                    ack_arg = reply.arg,
                    "session-close acked"
                ),
                Err(e) => tracing::debug!(
                    src = format_args!("{src:#06x}"),
                    "session-close ack skipped ({e})"
                ),
            }
        }
        // Let the device finish processing the close before the interface is released.
        self.transport.drain();
        std::thread::sleep(std::time::Duration::from_millis(150));
        tracing::info!("session closed — pedal returned to standalone");
        Ok(())
    }
}

/// How long to wait for each channel's session-close ack before moving on. Short by design: the
/// primary channel often never acks, and blocking the full transport timeout on it would add ~3 s
/// to every session teardown (each `Session` closes on `Drop`).
const CLOSE_ACK_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

impl Drop for Session {
    /// Best-effort clean teardown so a dropped `Session` never leaves the pedal panel-locked.
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// The transaction id (msgpack key 102) the device echoes in an edit-channel reply body, if the
/// body is one of the `{102, …}` envelopes (open/prep/info/stream-start replies). `None` for raw
/// stream chunks and non-envelope frames. Used to correlate a reply to the request that sent `txn`.
///
/// The reply is `<TLV header><msgpack map {102:txn, …}>`, and **key 102 is the map's first entry**.
/// We must NOT fully parse the map: the stream-start reply's value at key 104 is a streamed blob
/// whose declared length spans many chunks, so the visible bytes are truncated and a full decode
/// fails. So we hand-read just the map header + the leading `102:<int>` entry.
fn reply_txn(body: &[u8]) -> Option<u16> {
    for i in 0..body.len().min(24) {
        // A fixmap header (0x81..=0x8f) whose first key is positive-fixint 102 (0x66).
        if (0x81..=0x8f).contains(&body[i]) && body.get(i + 1) == Some(&0x66) {
            return match body.get(i + 2)? {
                v @ 0x00..=0x7f => Some(*v as u16),         // positive fixint
                0xcc => body.get(i + 3).map(|x| *x as u16), // uint8
                0xcd => Some(u16::from_be_bytes([*body.get(i + 3)?, *body.get(i + 4)?])), // uint16
                _ => None,
            };
        }
    }
    None
}

/// The first run of ≥3 printable ASCII bytes in `data`, as a string — used to spot the model code
/// (`"P33"`/`"P33Main"`) embedded in an identity reply.
fn ascii_run(data: &[u8]) -> Option<String> {
    let mut best: &[u8] = &[];
    let mut start = 0;
    for i in 0..=data.len() {
        let printable = i < data.len() && data[i].is_ascii_graphic();
        if !printable {
            if i - start > best.len() {
                best = &data[start..i];
            }
            start = i + 1;
        }
    }
    (best.len() >= 3).then(|| String::from_utf8_lossy(best).into_owned())
}

/// Plan a same-row reorder as a sequence of single op-43 moves, each into an empty slot.
///
/// `occupied` is the chain's effect-block slot indices in order; `scratch` is a spare empty slot
/// index to stage through; `from`/`to` are positions within `occupied` (move the block at `from` so
/// it ends at position `to`). The dragged block is parked in `scratch`, the blocks between shift one
/// slot to close the hole and open the destination, then it drops into place — so every move's
/// destination is empty at the moment it runs, and the occupied slot set is unchanged at the end
/// (`scratch` ends empty again). Returns an empty list when `from == to`.
fn plan_reorder(occupied: &[usize], scratch: usize, from: usize, to: usize) -> Vec<(usize, usize)> {
    if from == to || from >= occupied.len() || to >= occupied.len() {
        return Vec::new();
    }
    let s = occupied;
    let mut moves = Vec::with_capacity(to.abs_diff(from) + 2);
    moves.push((s[from], scratch)); // park the dragged block
    if to > from {
        for k in (from + 1)..=to {
            moves.push((s[k], s[k - 1])); // shift each later block one slot earlier
        }
    } else {
        for k in (to..from).rev() {
            moves.push((s[k], s[k + 1])); // shift each earlier block one slot later
        }
    }
    moves.push((scratch, s[to])); // drop the dragged block into the freed destination
    moves
}

/// Plan the op-43 moves to open a slot for a block being inserted at index `pos` among a row's
/// `occupied` slots (sorted), shifting the blocks at `pos..` toward **higher** slots to make room.
/// `free` is the row's empty slots (sorted). Returns `(moves, target)`: run `moves` (each lands in an
/// empty slot), then move the incoming block into `target`.
///
/// Shifting the suffix right — rather than dropping the incoming block in the lowest free slot —
/// keeps a parallel section's **left edge anchored**: inserting at the front of path B moves the
/// existing B blocks right and the newcomer takes their old leading column, so the device leaves the
/// split (and any common-before blocks) where they are instead of yanking the split to the start.
/// Returns `None` if there's no free slot to shift into.
fn plan_row_insert(
    occupied: &[usize],
    free: &[usize],
    pos: usize,
) -> Option<(Vec<(usize, usize)>, usize)> {
    use std::collections::BTreeSet;
    if pos >= occupied.len() {
        // Append: the first free slot past the last block (or any free slot if the row is empty).
        let last = occupied.last().copied();
        let target = free
            .iter()
            .copied()
            .find(|&s| last.is_none_or(|l| s > l))
            .or_else(|| free.first().copied())?;
        return Some((Vec::new(), target));
    }
    // Shift occupied[pos..] one step right (rightmost first) into free slots, freeing occupied[pos].
    let mut freeset: BTreeSet<usize> = free.iter().copied().collect();
    let mut moves = Vec::new();
    for i in (pos..occupied.len()).rev() {
        let from = occupied[i];
        let dest = *freeset.range((from + 1)..).next()?; // smallest free slot to its right
        moves.push((from, dest));
        freeset.remove(&dest);
        freeset.insert(from);
    }
    Some((moves, occupied[pos]))
}

/// Plan the op-43 moves to open the **rightmost** slot of a window (`hi` exclusive) for a block being
/// inserted at the high end — shifting the contiguous occupied run ending there one step **left** into
/// a free slot below. Mirror of [`plan_row_insert`]: used for the common-before section so inserting
/// just before the split anchors the split's column (right edge) instead of moving it. Returns
/// `(moves, target)`, or `None` if there's no free slot below the run.
fn plan_insert_right_end(
    occ: &[usize],
    free: &[usize],
    hi: usize,
) -> Option<(Vec<(usize, usize)>, usize)> {
    use std::collections::BTreeSet;
    let target = hi.checked_sub(1)?; // rightmost slot in the window
    let freeset: BTreeSet<usize> = free.iter().copied().collect();
    if freeset.contains(&target) {
        return Some((Vec::new(), target));
    }
    let occset: BTreeSet<usize> = occ.iter().copied().collect();
    // The contiguous occupied run ending at `target`; the slot just below it must be free to shift into.
    let mut run_start = target;
    while run_start > 0 && occset.contains(&(run_start - 1)) {
        run_start -= 1;
    }
    let g = run_start.checked_sub(1)?;
    if !freeset.contains(&g) {
        return None;
    }
    // Shift the run down by one (ascending order, each destination free when it runs).
    let moves: Vec<(usize, usize)> = (run_start..=target).map(|s| (s, s - 1)).collect();
    Some((moves, target))
}

/// How many chunk requests a paginated stream of `target` bytes is allowed to take.
///
/// A pure loop bound, so a garbage declared length or a device that never terminates can't spin
/// forever — the real timeout is `READ_DEADLINE`. It counts **requests**, and it has to be sized
/// against a *fragment* rather than a whole chunk: the device splits chunks as it pleases (207+49,
/// 46+210, 42+172, 84+130 in the field logs), and every split costs one more request for the same
/// payload. The old bound — one request per whole chunk plus eight spare — could not absorb that,
/// and `fretwire39` is what it cost: chunk #0 arrived 214 bytes long, so the cap came out at
/// 7055/214 + 8 = 40, the read fragmented twelve times, and 40 requests fetched 6366 of 7055 bytes.
/// The read then returned that truncated blob as a success and the decoder blamed the envelope.
///
/// 32 bytes is comfortably below the smallest fragment ever recorded (42), which puts a 7 KB preset
/// at 236 requests where a healthy read of it needs 33.
///
/// [solid — 2026-08-02, `fretwire39` Floor session]
fn stream_request_cap(target: Option<usize>) -> usize {
    /// Assumed floor on a productive fragment. Not a wire constant — a bound.
    const MIN_FRAGMENT: usize = 32;
    target.map_or(4096, |t| t / MIN_FRAGMENT + 16)
}

/// What to do with one paginated-stream chunk reply. See [`classify_chunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkVerdict {
    /// Real payload, and the stream continues.
    Keep,
    /// Real payload, and this reply ends the stream.
    Last,
    /// Not payload — discard it and keep reading.
    Skip,
}

/// Decide what a chunk reply of `n` bytes means, given the chunk size established by chunk #0
/// (`full`), how much payload is already in hand (`have`), and the length the stream's envelope
/// declared (`target`, `None` when it couldn't be read).
///
/// The declared length is the authority for "done". The older rule — "the first chunk shorter than
/// chunk #0 ends the stream" — is only a heuristic: on the Floor an **empty** chunk reply can
/// arrive mid-stream (a batched keepalive/state-push landing in a chunk slot), and treating it as
/// the terminator truncated the payload at an exact chunk boundary and then desynced the wire.
/// Every truncated read the tester captured landed on a multiple of 256 while every good read ended
/// mid-chunk. So an empty reply before the declared end is [`ChunkVerdict::Skip`] — dropped, not
/// appended. A short but *non-empty* chunk is real payload and is always kept; discarding it would
/// silently corrupt the blob. Without a declared length the short-chunk heuristic still governs.
fn classify_chunk(n: usize, full: usize, have: usize, target: Option<usize>) -> ChunkVerdict {
    match target {
        // No declared length: fall back to "a short chunk ends the stream".
        None => {
            if n < full {
                ChunkVerdict::Last
            } else {
                ChunkVerdict::Keep
            }
        }
        Some(t) => {
            if n == 0 && have < t {
                ChunkVerdict::Skip
            } else if have + n >= t {
                ChunkVerdict::Last // the declared payload is now whole
            } else {
                // Still short of the declared length — keep reading, even if this chunk was
                // shorter than chunk #0. With a declared length the short-chunk heuristic is not
                // just unnecessary, it is actively wrong: acting on it here is what truncated
                // reads at an exact chunk boundary.
                ChunkVerdict::Keep
            }
        }
    }
}

/// Check a reassembled preset stream against the length its own envelope declared. `Ok(())` means
/// hand it to the decoder; `Err` carries what went wrong, which [`Session::read_preset`] turns into
/// a retry. A stream that isn't its declared length is a failed read, not a preset — in **both**
/// directions.
///
/// **Short** is the familiar one. Every exit from the reassembly loop except "the declared payload
/// is whole" lands here — the request cap, the consecutive-empties guard — and each used to fall
/// straight through into the decoder, which then blamed whichever envelope key the missing tail
/// happened to contain: the tester's recurring "envelope key 104 missing or not bytes", raised
/// against a stream that was simply cut off. [solid — 2026-08-02, `fretwire39`]
///
/// **Long** was unguarded until 2026-08-20, and cost more, because an over-long blob still
/// *decodes*. [`classify_chunk`] appends any non-empty reply, so a small frame that isn't stream
/// payload landing in a chunk slot gets spliced in and everything after it shifts. The tester's log
/// reads `bytes=2396 declared=2388` — eight bytes, the width of one stream prefix — and the GUI drew
/// a preset the pedal did not have: a signal path longer than the device has slots, with a block on
/// a row that was empty. Editing that block is what sent `set_param` to slot 17 and got `-3` back
/// from the pedal, five times across two gestures. [solid — 2026-08-20 HX Stomp session]
///
/// Truncating back to `target` is *not* the fix. Extra bytes are harmless only if they landed at
/// the very end, and nothing in the reply says where they landed — the tester's blob decoded into
/// something plausible and wrong, which is the expensive failure. Erroring costs one retry, which
/// `read_preset` already does.
fn check_stream_length(got: usize, target: usize, what: &str) -> Result<(), String> {
    /// How much longer than its declared length a real stream has ever been. One capture
    /// (`preset1_stream`, 2804 bytes against a declared 2803) carries a trailing pad byte, and
    /// `fretwire-data/tests/stream_len.rs` pins that as the only slack any capture shows. Trailing
    /// bytes are harmless in themselves — the sequence reader stops at the end of the last value —
    /// so this bounds the *splice*, which is the case that corrupts.
    const PAD_SLACK: usize = 1;

    if got < target {
        return Err(format!(
            "{what} read ended {} bytes short of the declared {target} — the device stopped \
             answering mid-stream",
            target - got,
        ));
    }
    if got > target + PAD_SLACK {
        return Err(format!(
            "{what} read ran {} bytes past the declared {target} — a frame that was not stream \
             payload got spliced into it, so the blob cannot be trusted",
            got - target,
        ));
    }
    Ok(())
}

/// Whether the device's stored keys disagree with the slots its listing actually puts presets in —
/// i.e. whether the user has moved presets around on the pedal.
///
/// Keys are globally numbered (`bank * setlist_size + slot`), so they are compared against `base`:
/// on a device where nothing has been moved, every row satisfies `key - base == slot`. One moved
/// preset breaks that for itself and for everything it was moved past, since the rows it displaced
/// keep their old keys. Diagnostic only — nothing addresses a preset by its key. See
/// [`PresetListEntry`] and [`Session::list_preset_entries_in`].
fn listing_reordered(entries: &[PresetListEntry], base: i64) -> bool {
    entries.iter().any(|e| e.key_disagrees(base))
}

#[cfg(test)]
mod stream_length_tests {
    use super::check_stream_length;

    #[test]
    fn a_stream_of_its_declared_length_decodes() {
        assert!(check_stream_length(2388, 2388, "preset").is_ok());
    }

    /// `preset1_stream.msgpack.bin` is 2804 bytes against a declared 2803. That pad byte is real
    /// traffic, so the guard has to let it through or every read of that preset fails.
    ///
    /// It is also the *only* slack any tracked capture shows: the other four
    /// (`dual_amp_stream`, `split_preset_stream` and both Floor bank listings) reassemble to
    /// exactly their declared length. That is what keeps `PAD_SLACK` at one byte rather than
    /// somewhere loose enough to have let the 2026-08-20 splice through.
    #[test]
    fn the_one_trailing_pad_byte_a_real_capture_carries_is_allowed() {
        assert!(check_stream_length(2804, 2803, "preset").is_ok());
    }

    /// The 2026-08-20 splice: eight bytes past the declared length, which decoded into a preset the
    /// pedal did not have.
    #[test]
    fn a_spliced_frame_is_refused_rather_than_decoded() {
        let e = check_stream_length(2396, 2388, "preset").unwrap_err();
        assert!(e.contains("8 bytes past"), "{e}");
    }

    /// The 2026-08-21 one, seven bytes long, which stopped an XL setlist export at 23C.
    #[test]
    fn a_seven_byte_splice_is_refused_too() {
        let e = check_stream_length(2875, 2868, "preset").unwrap_err();
        assert!(e.contains("7 bytes past"), "{e}");
    }

    #[test]
    fn a_truncated_read_is_refused() {
        let e = check_stream_length(2048, 2388, "preset").unwrap_err();
        assert!(e.contains("340 bytes short"), "{e}");
    }

    /// The listing shares the guard, so it has to name itself in the error — a "preset read"
    /// message raised against a browse stream sent us looking in the wrong place once already.
    #[test]
    fn the_listing_names_itself_in_the_error() {
        let e = check_stream_length(3275, 3267, "preset-list").unwrap_err();
        assert!(e.starts_with("preset-list read ran 8 bytes past"), "{e}");
    }
}

#[cfg(test)]
mod preset_list_tests {
    use super::listing_reordered;
    use fretwire_data::stream::PresetListEntry;

    fn rows(entries: &[(u16, u16, &str)]) -> Vec<PresetListEntry> {
        entries
            .iter()
            .map(|(slot, key, name)| PresetListEntry {
                slot: *slot,
                key: *key,
                name: (*name).to_string(),
            })
            .collect()
    }

    #[test]
    fn an_untouched_listing_is_not_flagged() {
        // TEMPLATES (bank 7) keys from 896 = 7 × 128, in step with its slots.
        let list = rows(&[(0, 896, "Quick Start"), (1, 897, "Parallel Spans")]);
        assert!(
            !listing_reordered(&list, 7 * 128),
            "keys that track the slots mean nothing has been moved"
        );
    }

    #[test]
    fn a_moved_preset_is_flagged() {
        // Bank 0 of the tester's Floor. `InSTANtgH0St/24` was moved from 68 down to 101, so it
        // still carries key 68 at slot 101 and everything it passed carries a key one too high.
        let list = rows(&[
            (67, 67, "BMBLFOOT PRINCE"),
            (68, 69, "SHEEHAN PEARCE"),
            (101, 68, "InSTANtgH0St/24"),
        ]);
        assert!(listing_reordered(&list, 0));
    }

    #[test]
    fn a_bank_whose_keys_are_globally_numbered_is_not_flagged_for_that_alone() {
        // Regression on the comparison itself: without `base`, every row of any bank but 0 would
        // report as reordered.
        assert!(!listing_reordered(
            &rows(&[(3, 899, "Ext Amp & Pedals")]),
            7 * 128
        ));
    }
}

#[cfg(test)]
mod chunk_tests {
    use super::{ChunkVerdict::*, classify_chunk, stream_request_cap};

    const FULL: usize = 256;

    #[test]
    fn a_full_chunk_mid_stream_continues() {
        assert_eq!(classify_chunk(FULL, FULL, 512, Some(7398)), Keep);
    }

    #[test]
    fn the_chunk_that_completes_the_declared_length_ends_the_stream() {
        // 7398 = 28 full chunks (7168) + 230.
        assert_eq!(classify_chunk(230, FULL, 7168, Some(7398)), Last);
    }

    /// The Floor's mid-stream empty replies. Regression: these used to be appended to the payload
    /// *before* being classified as spurious — harmless only because they were zero-length. They
    /// must never contribute bytes, and must not end the stream.
    #[test]
    fn an_empty_chunk_before_the_declared_end_is_dropped_not_appended() {
        // The tester's 2026-07-26 session: got=2560 want=7527, got=3072 want=7508, got=256 want=7193 —
        // every one an exact multiple of the chunk size, i.e. a zero-length reply.
        for (have, want) in [(2560, 7527), (3072, 7508), (4352, 7344), (256, 7193)] {
            assert_eq!(classify_chunk(0, FULL, have, Some(want)), Skip);
        }
    }

    /// The other half of that fix: a short chunk carrying real bytes must be kept — and must not
    /// end the stream — when it lands before the declared end. Dropping it would corrupt the blob;
    /// stopping on it would truncate the blob, which is the original bug the declared length was
    /// introduced to kill.
    #[test]
    fn a_short_nonempty_chunk_before_the_declared_end_keeps_reading() {
        assert_eq!(classify_chunk(100, FULL, 1000, Some(7398)), Keep);
    }

    /// An empty reply that arrives once the declared payload is already whole is the terminator,
    /// not a spurious frame — otherwise the loop would keep asking a finished stream for more.
    #[test]
    fn an_empty_chunk_at_the_declared_end_terminates() {
        assert_eq!(classify_chunk(0, FULL, 7398, Some(7398)), Last);
    }

    #[test]
    fn without_a_declared_length_a_short_chunk_still_ends_the_stream() {
        assert_eq!(classify_chunk(FULL, FULL, 512, None), Keep);
        assert_eq!(classify_chunk(12, FULL, 512, None), Last);
        assert_eq!(classify_chunk(0, FULL, 512, None), Last);
    }

    /// The read that truncated in `fretwire39`, replayed. Every reply the Floor actually sent is
    /// real payload — `classify_chunk` keeps all of them — so nothing about the *decision* was
    /// wrong. The read ran out of **requests**: chunk #0 came back 214 bytes instead of 256, and
    /// the old cap of `declared / chunk_0 + 8` gave 40 slots for a stream that fragmented twelve
    /// times. The 40th reply left 689 bytes still on the device, and the truncated blob went to the
    /// decoder as if it were whole.
    #[test]
    fn a_fragmented_read_does_not_run_out_of_requests() {
        // The reply sizes `fretwire39` logged at 14:10:08, chunk #0 first. 214-byte chunks, split
        // into 42+172 and 84+130 whenever the device felt like it.
        const REPLIES: [usize; 41] = [
            214, 214, 214, 214, 214, 42, 172, 84, 214, 214, 214, 214, 214, 214, 214, 42, 172, 84,
            130, 126, 214, 214, 214, 42, 214, 42, 172, 84, 214, 42, 214, 42, 214, 42, 214, 42, 214,
            42, 214, 42, 214,
        ];
        const DECLARED: usize = 7055;
        let got: usize = REPLIES.iter().sum();
        assert_eq!(got, 6366, "what the device managed to hand over");
        assert!(got < DECLARED, "and it was 689 bytes short");

        // Not one of them was misread — the loop simply stopped asking.
        let mut have = REPLIES[0];
        for &n in &REPLIES[1..] {
            assert_eq!(classify_chunk(n, REPLIES[0], have, Some(DECLARED)), Keep);
            have += n;
        }

        assert_eq!(DECLARED / REPLIES[0] + 8, REPLIES.len() - 1, "the old cap");
        // The new one absorbs the recorded run with room to spare, and would still cover the whole
        // stream arriving as fragments smaller than any the device has ever sent.
        assert!(stream_request_cap(Some(DECLARED)) > REPLIES.len());
        assert!(stream_request_cap(Some(DECLARED)) >= DECLARED.div_ceil(42));
    }
}

#[cfg(test)]
mod right_end_tests {
    use super::plan_insert_right_end;

    #[test]
    fn insert_before_split_shifts_common_left() {
        // Common-before window (slots 1..5): Tremolo at 4, free 1/2/3. Insert just before the split
        // (rightmost = 4) → shift Tremolo 4→3, newcomer takes 4 (anchors the split's column).
        let (moves, target) = plan_insert_right_end(&[4], &[1, 2, 3], 5).unwrap();
        assert_eq!(moves, vec![(4, 3)]);
        assert_eq!(target, 4);
    }

    #[test]
    fn insert_before_split_cascades_run_left() {
        // Contiguous 3,4 with free 2 → cascade 3→2, 4→3, newcomer takes 4.
        let (moves, target) = plan_insert_right_end(&[3, 4], &[2], 5).unwrap();
        assert_eq!(moves, vec![(3, 2), (4, 3)]);
        assert_eq!(target, 4);
    }

    #[test]
    fn insert_before_split_rightmost_free_no_shift() {
        let (moves, target) = plan_insert_right_end(&[1, 2], &[3, 4], 5).unwrap();
        assert!(moves.is_empty());
        assert_eq!(target, 4);
    }

    #[test]
    fn insert_before_split_no_room() {
        // Common-before window full (1..5 all occupied) → nowhere to shift.
        assert!(plan_insert_right_end(&[1, 2, 3, 4], &[], 5).is_none());
    }
}

#[cfg(test)]
mod insert_pos_tests {
    use super::plan_reorder;

    /// Apply a plan_reorder move list to a slot→label board and return the final row order.
    fn simulate(
        labels: &[&str],
        slots: &[usize],
        scratch: usize,
        from: usize,
        to: usize,
    ) -> Vec<String> {
        let mut board: std::collections::BTreeMap<usize, String> = slots
            .iter()
            .copied()
            .zip(labels.iter().map(|s| s.to_string()))
            .collect();
        for (a, b) in plan_reorder(slots, scratch, from, to) {
            let block = board.remove(&a).expect("move source occupied");
            assert!(!board.contains_key(&b), "move destination must be empty");
            board.insert(b, block);
        }
        assert!(!board.contains_key(&scratch), "scratch ends empty");
        board.into_values().collect()
    }

    // `insert_block`'s same-row mapping: the drop position is counted over the *other* blocks (src
    // excluded), which is src's final order index — plan_reorder's `to` directly, no −1 adjustment.
    // Pins the off-by-one found in review: dragging block 0 to "after the 3rd other block" (pos 3)
    // must land it at final index 3, not 2.
    #[test]
    fn drop_after_maps_pos_to_final_index() {
        // [NG, Glitz, Min, Amp, SD]: drag NG onto Amp's right half → others [Glitz, Min, Amp, SD],
        // pos = 3 → final [Glitz, Min, Amp, NG, SD].
        let fin = simulate(
            &["NG", "Glitz", "Min", "Amp", "SD"],
            &[1, 2, 3, 4, 5],
            6,
            0,
            3,
        );
        assert_eq!(fin, ["Glitz", "Min", "Amp", "NG", "SD"]);
    }

    #[test]
    fn drop_before_maps_pos_to_final_index() {
        // Drag SD onto Glitz's left half → others [NG, Glitz, Min, Amp], pos = 1 → final
        // [NG, SD, Glitz, Min, Amp].
        let fin = simulate(
            &["NG", "Glitz", "Min", "Amp", "SD"],
            &[1, 2, 3, 4, 5],
            6,
            4,
            1,
        );
        assert_eq!(fin, ["NG", "SD", "Glitz", "Min", "Amp"]);
    }

    #[test]
    fn adjacent_drop_is_a_no_op() {
        // Dragging Min onto Amp's left half: pos over others = 2 = Min's own final index → no moves.
        assert!(plan_reorder(&[1, 2, 3, 4, 5], 6, 2, 2).is_empty());
    }
}

#[cfg(test)]
mod row_insert_tests {
    use super::plan_row_insert;

    #[test]
    fn insert_at_end_takes_next_free_slot_no_shift() {
        // B row: block at 15, free 16/17/18. Append (pos = len) → slot 16, no shifts. (Matches the
        // live "drop at end of B path" experiment: split/mixer stayed put.)
        let (moves, target) = plan_row_insert(&[15], &[16, 17, 18], 1).unwrap();
        assert!(moves.is_empty());
        assert_eq!(target, 16);
    }

    #[test]
    fn insert_at_front_shifts_suffix_right() {
        // Insert before the block at 15 → shift 15→16, newcomer takes 15 (anchors the left edge).
        let (moves, target) = plan_row_insert(&[15], &[16, 17, 18], 0).unwrap();
        assert_eq!(moves, vec![(15, 16)]);
        assert_eq!(target, 15);
    }

    #[test]
    fn insert_front_contiguous_cascades() {
        // Two adjacent blocks 14,15 with free 16.. → cascade 15→16, 14→15, newcomer takes 14.
        let (moves, target) = plan_row_insert(&[14, 15], &[16, 17], 0).unwrap();
        assert_eq!(moves, vec![(15, 16), (14, 15)]);
        assert_eq!(target, 14);
    }

    #[test]
    fn insert_no_room_returns_none() {
        // Block at 18 (top of the region) with no free slot to its right → can't shift.
        assert!(plan_row_insert(&[18], &[], 0).is_none());
    }
}

/// The routing methods now plan in global wire-slot space (`dsp * 20 + index`) so they work on
/// either DSP. That is only sound if the `plan_*` helpers are base-agnostic — they compare and pick
/// slots, never assuming a 0 base. These mirror the DSP-0 cases above at DSP 2's base (20), and the
/// output must be exactly the DSP-0 result shifted by 20.
#[cfg(test)]
mod dsp2_base_tests {
    use super::{plan_reorder, plan_row_insert};

    #[test]
    fn row_insert_matches_dsp0_shifted_by_20() {
        // DSP2 B row: block at 35 (= 15 + 20), free 36/37/38. Insert at front → shift 35→36,
        // newcomer takes 35 — the DSP-0 `(15→16), target 15` case, shifted by a DSP.
        let (moves, target) = plan_row_insert(&[35], &[36, 37, 38], 0).unwrap();
        assert_eq!(moves, vec![(35, 36)]);
        assert_eq!(target, 35);

        // Append at the end takes the next free slot with no shifts, same as DSP 0.
        let (moves, target) = plan_row_insert(&[35], &[36, 37, 38], 1).unwrap();
        assert!(moves.is_empty());
        assert_eq!(target, 36);
    }

    #[test]
    fn reorder_bubbles_through_a_dsp2_scratch_slot() {
        // DSP2 top row blocks [21,22,23,24], scratch empty at 25. Move the first block to the end:
        // park it in 25, shift the rest left, drop it into the vacated last slot — all in DSP2's
        // slots, never touching DSP1 (0..19).
        let moves = plan_reorder(&[21, 22, 23, 24], 25, 0, 3);
        assert_eq!(
            moves,
            vec![(21, 25), (22, 21), (23, 22), (24, 23), (25, 24)]
        );
        assert!(
            moves
                .iter()
                .flat_map(|&(a, b)| [a, b])
                .all(|s| (20..40).contains(&s))
        );
    }
}

#[cfg(test)]
mod reorder_tests_legacy {
    use super::plan_reorder;

    /// Apply a move list to an occupancy/content model and assert every destination was empty.
    fn simulate(slots: &[usize], scratch: usize, moves: &[(usize, usize)]) -> Vec<Option<usize>> {
        // cell[slot] = Some(block_id) | None. Block ids = original position in `slots`.
        let max = slots
            .iter()
            .copied()
            .chain(std::iter::once(scratch))
            .max()
            .unwrap_or(0);
        let mut cell = vec![None; max + 1];
        for (id, &sl) in slots.iter().enumerate() {
            cell[sl] = Some(id);
        }
        for &(a, b) in moves {
            assert!(cell[a].is_some(), "move source {a} was empty");
            assert!(
                cell[b].is_none(),
                "move dest {b} was occupied (op 43 needs an empty slot)"
            );
            cell[b] = cell[a].take();
        }
        cell
    }

    #[test]
    fn noop_when_same_position() {
        assert!(plan_reorder(&[0, 1, 2, 3], 6, 2, 2).is_empty());
    }

    #[test]
    fn drag_right_inserts_and_shifts() {
        let slots = [0, 1, 2, 3, 4, 5];
        let moves = plan_reorder(&slots, 6, 1, 4);
        // park, shift 2,3,4 down, drop
        assert_eq!(moves, vec![(1, 6), (2, 1), (3, 2), (4, 3), (6, 4)]);
        let cell = simulate(&slots, 6, &moves);
        // resulting order by slot: B0,B2,B3,B4,B1,B5 (the dragged B1 now sits at position 4)
        let order: Vec<usize> = (0..=5).map(|s| cell[s].unwrap()).collect();
        assert_eq!(order, vec![0, 2, 3, 4, 1, 5]);
        assert_eq!(cell[6], None); // scratch restored
    }

    #[test]
    fn drag_left_inserts_and_shifts() {
        let slots = [0, 1, 2, 3, 4, 5];
        let moves = plan_reorder(&slots, 9, 4, 1);
        assert_eq!(moves, vec![(4, 9), (3, 4), (2, 3), (1, 2), (9, 1)]);
        let cell = simulate(&slots, 9, &moves);
        let order: Vec<usize> = (0..=5).map(|s| cell[s].unwrap()).collect();
        assert_eq!(order, vec![0, 4, 1, 2, 3, 5]); // dragged B4 now at position 1
    }

    #[test]
    fn works_with_noncontiguous_slots() {
        // blocks at slots 2,3,4,5,6,7 with scratch 8 — the capture's layout.
        let slots = [2, 3, 4, 5, 6, 7];
        let moves = plan_reorder(&slots, 8, 0, 5);
        // each destination must be empty at its turn (validated in simulate)
        let cell = simulate(&slots, 8, &moves);
        let order: Vec<usize> = slots.iter().map(|&s| cell[s].unwrap()).collect();
        assert_eq!(order, vec![1, 2, 3, 4, 5, 0]); // first block bubbled to the end
        assert_eq!(cell[8], None);
    }
}

#[cfg(test)]
mod tests {
    use super::{Session, edit, edit_op_txn, identity_confirms, op_name, reject_hint, reply_txn};
    use fretwire_data::stream::{PresetInfo, parse_edit_rejection};

    /// A browse-side reply of `total` bytes: the `marker/type/len` prefix the device sends, then an
    /// envelope `{102: txn, 104: <payload>}` padded with a filler string to fill it exactly.
    fn reply_of(total: usize) -> Vec<u8> {
        use fretwire_data::rmpv::Value;
        let body = (0..)
            .map(|n| {
                let mut buf = Vec::new();
                let v = Value::Map(vec![
                    (Value::from(102), Value::from(7)),
                    (
                        Value::from(104),
                        Value::Map(vec![(Value::from(28), Value::from("x".repeat(n)))]),
                    ),
                ]);
                fretwire_data::rmpv::encode::write_value(&mut buf, &v).unwrap();
                buf
            })
            .find(|buf| buf.len() >= total - 8)
            .unwrap();
        assert_eq!(
            body.len(),
            total - 8,
            "no filler makes a {total}-byte reply exactly"
        );
        let mut out = vec![0x00, 0x00, 0x00, 0x00];
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// A reply whose declared length is itself a MessagePack container marker must still decode.
    ///
    /// The byte at offset 4 is the length's low byte and sits directly in front of the real root,
    /// so `0x82` (fixmap, 2 pairs) and `0x94` (fixarray, 4) swallow the envelope as their own last
    /// element — four bytes more than the real root, which wins an unfiltered longest-match scan
    /// and carries no key 104. Two lengths in every 256, and both of them land on real records.
    ///
    /// This is what was still eating a tester's favorites after the reassembly fix: four records of
    /// exactly 138 bytes — declared 130 = `0x82` — arrived whole and decoded to nothing.
    /// [solid — issue #5, 2026-09-06]
    #[test]
    fn a_length_that_looks_like_a_container_marker_does_not_hide_the_payload() {
        // 138 is the size the tester's four amp records actually were.
        for total in [138, 156, 100, 119] {
            let reply = reply_of(total);
            assert_eq!(reply.len(), total);
            assert!(
                Session::reply_payload(&reply).is_some(),
                "{total}-byte reply (declared {:#04x}) lost its payload",
                total - 8
            );
            // The readers that hand back the whole envelope rather than one key have to survive
            // the same decoy: the real root leads with the transaction key, the decoy has no keys
            // in common with anything.
            let root = Session::reply_root(&reply).expect("no root at all");
            assert!(
                fretwire_data::stream::map_get(&root, super::edit::K_TXN).is_some(),
                "{total}-byte reply (declared {:#04x}) returned a root with no txn: {root}",
                total - 8
            );
        }
    }

    fn info(bank: i64, index: i64, name: &str) -> PresetInfo {
        PresetInfo {
            bank,
            index,
            name: name.to_string(),
            snapshot: Some(0),
        }
    }

    /// The longest run of consecutive chunks drawing no flow-control credit — the same rule
    /// `write_preset` applies incrementally, restated over a whole recorded trace so the threshold
    /// can be checked against real transfers.
    fn longest_silence(per_chunk: &[usize]) -> usize {
        let (mut run, mut worst) = (0usize, 0usize);
        for &c in per_chunk {
            run = if c == 0 { run + 1 } else { 0 };
            worst = worst.max(run);
        }
        worst
    }

    #[test]
    fn three_quiet_chunks_separates_the_recorded_writes() {
        // Per-chunk flow-control credits counted off real whole-preset writes: each entry is how
        // many credits arrived in that chunk's window. `write_preset` stops after three consecutive
        // zeroes; these are the traces that threshold has to sit between.

        // An HX Stomp credits essentially every chunk, and its presets fit in five. Measured
        // 2026-08-01 on a 2211-byte write that landed: credits 1,2,4,5,6 cumulative.
        assert_eq!(longest_silence(&[1, 1, 2, 1, 1]), 0);

        // A Helix Floor write that stalls: credits for chunks 1 and 2, then flat. Every 2026-08-01
        // abort traced this and stopped at chunk 5 — `sent=2480`, i.e. 5 × 496, our own constant
        // rather than anything the device chose.
        let floor_stalled = [1, 1, 0, 0, 0];
        assert_eq!(longest_silence(&floor_stalled), 3);

        // And the same 6816-byte preset, same Floor, minutes apart in `fretwire24.log`: all 14
        // chunks credited and the transfer completed. So a large Floor write is possible, and the
        // threshold has to clear this trace by a wide margin or it would abort a healthy one.
        let floor_completed = [3, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1];
        assert_eq!(floor_completed.len(), 14);
        assert_eq!(longest_silence(&floor_completed), 0);

        // A device that batches hard — a couple of chunks unanswered, then a burst — was never dead
        // either. The even earlier cumulative-deficit rule aborted on exactly this shape
        // (2026-07-31: a 6-chunk Stomp write that had already sent every byte, sent=2688 total=2688).
        assert_eq!(longest_silence(&[1, 0, 0, 2, 0, 0, 3]), 2);

        assert_eq!(longest_silence(&[]), 0);
    }

    #[test]
    fn the_codes_we_have_pinned_down_get_a_plain_language_gloss() {
        // -306 is only ever "out of DSP" on a model swap; the same number from another op means
        // something we have not established, so it stays bare rather than guessing at the user.
        let dsp = reject_hint(Some(edit::OP_SWAP_MODEL), -306);
        assert!(dsp.contains("not enough DSP"), "{dsp}");
        assert_eq!(reject_hint(Some(edit::OP_MOVE_BLOCK), -306), "");
        assert_eq!(reject_hint(Some(edit::OP_SWAP_MODEL), -21), "");

        // -3 is the parameter-write refusal whatever op carries it.
        assert!(reject_hint(Some(edit::OP_SET_VALUE), -3).contains("wrong value type"));
        assert!(reject_hint(None, -3).contains("wrong value type"));
    }

    #[test]
    fn a_refused_edit_is_read_out_of_the_ack_the_device_sends() {
        // Verbatim off the wire (2026-07-30 Floor log): the reply to a paired `add_block`, twice.
        // `{102: 44, 103: 255, 104: {111: -21}}` — the device refused, applied nothing, and said so
        // in the one field we were treating as a don't-care.
        let refused = [
            0, 0, 6, 0, 12, 0, 0, 0, // TLV header
            0x83, 102, 0xcd, 0, 44, 103, 0xcc, 255, 104, 0x81, 111, 0xeb,
        ];
        assert_eq!(parse_edit_rejection(&refused), Some((44, -21)));

        // The two shapes that are *not* refusals, from the same session: a bare ack with 104 nil,
        // and a payload reply echoing the parameter the device just applied.
        let acked = [
            0, 0, 6, 0, 9, 0, 0, 0, //
            0x83, 102, 0xcd, 0, 12, 103, 1, 104, 0xc0,
        ];
        assert_eq!(parse_edit_rejection(&acked), None);
        let echoed = [
            0, 0, 6, 0, 23, 0, 0, 0, //
            0x83, 102, 0xcd, 0, 71, 103, 0, 104, 0x85, 98, 1, 29, 0xc3, 26, 0, 28, 0, 119, 0xca,
            63, 122, 225, 72,
        ];
        assert_eq!(parse_edit_rejection(&echoed), None);
        // Several ops ACK with nothing at all (the save is one); that is not a refusal either.
        assert_eq!(parse_edit_rejection(&[]), None);
    }

    #[test]
    fn an_outgoing_edit_body_names_its_own_op_and_transaction() {
        // So the log line can say which command a refusal belongs to — the 2026-07-30 rejection
        // took frame-size arithmetic to identify precisely because it couldn't.
        let body = fretwire_protocol::edit::add_block(1, 14, -1, 44);
        assert_eq!(edit_op_txn(&body), (Some(39), Some(44)));
        assert_eq!(op_name(39), "block add");

        let body = fretwire_protocol::edit::save_preset(3, 0, "fretwireTest1", 128);
        assert_eq!(edit_op_txn(&body), (Some(71), Some(128)));
        assert_eq!(op_name(71), "save");

        assert_eq!(edit_op_txn(&[]), (None, None));
    }

    #[test]
    fn a_paired_add_never_puts_the_cab_in_the_add_command() {
        // The device refuses op 39 carrying a cab, so `Session::add_block` sends the amp bare and
        // pairs with op 40. Guard the builder call the same way: whatever `paired_index` the picker
        // hands us, the add body must be the unpaired one (and byte-identical to it).
        let bare = fretwire_protocol::edit::add_block(1, 14, -1, 44);
        let paired = fretwire_protocol::edit::add_block(1, 14, 691, 44);
        assert_ne!(
            bare, paired,
            "the builder still encodes the pair when asked"
        );
        // 691 is `HD2_CabMicIr_4x12BlackbackH30`, the cab `amp.models` links to Brit P75 — every
        // amp's linked cab index is >= 256, which is why every paired add grew the frame to 56.
        assert_eq!(paired.len(), bare.len() + 2);
    }

    #[test]
    fn a_lagging_identity_does_not_confirm_the_preset_we_asked_for() {
        // The 2026-07-30 Floor log, verbatim: goto FACTORY 1 #45, and the device serves Pull Me
        // Under's 8118-byte stream while still calling itself WATERS IN HELL #56 — on the read
        // before the stream *and* the one after, so comparing those two can't catch it.
        let want = Some((0, 45));
        assert!(!identity_confirms(
            want,
            Some(&info(0, 56, "WATERS IN HELL"))
        ));
        assert!(identity_confirms(want, Some(&info(0, 45, "Pull Me Under"))));

        // The same session's other case: the index had caught up but the bank had not, so checking
        // the index alone would have called this settled.
        assert!(!identity_confirms(
            Some((0, 3)),
            Some(&info(1, 3, "Cali Rectifire"))
        ));

        // No pending goto → nothing to confirm against; a missing identity is only a failure when
        // we were waiting on a specific one.
        assert!(identity_confirms(None, None));
        assert!(identity_confirms(
            None,
            Some(&info(0, 56, "WATERS IN HELL"))
        ));
        assert!(!identity_confirms(want, None));
    }

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn reads_txn_from_a_complete_envelope_reply() {
        // read-info reply (startup.pcapng): TLV header + {102:0x3ea, 103:0, 104:{...}}.
        let body = hex(
            "00000600260000008366cd03ea670068866bcd00006ccd00146da9447561\
                        6c20416d700075c35392cd2292005c00",
        );
        assert_eq!(reply_txn(&body), Some(0x03ea));
    }

    #[test]
    fn reads_txn_from_a_truncated_stream_start_reply() {
        // stream-start reply = chunk #0: {102:0x3eb, 103:0, 104:<da 0a1e ...>} where key 104 is a
        // 2590-byte streamed blob — only the head is present, so a full msgpack decode would fail.
        // reply_txn must still recover the txn from the leading 102 entry.
        let body = hex("00001e28290a00008366cd03eb670068da0a1ea96c362d68656c697800");
        assert_eq!(reply_txn(&body), Some(0x03eb));
    }

    #[test]
    fn no_txn_in_a_raw_chunk() {
        // A mid-stream pagination chunk is raw blob bytes, not a {102,…} envelope.
        let body = hex("c093c240c093c240c093c240c093c240");
        assert_eq!(reply_txn(&body), None);
    }
}

/// The decision behind [`Session::check_cross_setlist_write`], apart from the session and the
/// environment so it can be tested: the refusal message, or `None` when the write may go ahead.
fn cross_setlist_refusal(
    device: &fretwire_protocol::Device,
    enabled: bool,
    here: Option<i64>,
    bank: i64,
    what: &str,
) -> Option<String> {
    let here = here.filter(|&h| !enabled && h != bank)?;
    let name = |b: i64| {
        device
            .setlist_names()
            .get(b as usize)
            .map(|n| n.to_string())
            .unwrap_or_else(|| format!("bank {b}"))
    };
    Some(format!(
        "{what}: refusing to write into {} while the device is in {} — writing across setlists \
         is untested on this hardware. Set FRETWIRE_SETLISTS=1 to allow it.",
        name(bank),
        name(here),
    ))
}

#[cfg(test)]
mod cross_setlist_tests {
    use super::cross_setlist_refusal;
    use fretwire_protocol::{Device, PID_HELIX_RACK};

    fn rack() -> &'static Device {
        Device::by_pid(PID_HELIX_RACK).unwrap()
    }

    /// The case the CLI's `save` used to wave through: the device is in FACTORY 1 and the write
    /// targets USER 1.
    #[test]
    fn a_write_into_another_setlist_is_refused_by_name() {
        let e = cross_setlist_refusal(rack(), false, Some(0), 2, "save").unwrap();
        assert!(
            e.starts_with("save: refusing to write into USER 1 while the device is in FACTORY 1"),
            "{e}"
        );
    }

    #[test]
    fn a_write_into_the_current_setlist_goes_ahead() {
        assert!(cross_setlist_refusal(rack(), false, Some(2), 2, "save").is_none());
    }

    #[test]
    fn fretwire_setlists_lifts_it() {
        assert!(cross_setlist_refusal(rack(), true, Some(0), 2, "save").is_none());
    }

    /// No identity to compare against passes; the address bound still applies separately.
    #[test]
    fn an_unknown_current_setlist_passes() {
        assert!(cross_setlist_refusal(rack(), false, None, 2, "save").is_none());
    }
}

/// Whether a **flash write** may target a setlist other than the one the device is in.
/// **Off unless `FRETWIRE_SETLISTS=1`.** Enforced by [`Session::check_cross_setlist_write`], which
/// the GUI's commands, the MCP server and the CLI all go through.
///
/// Browsing other setlists is not gated — the numbering that originally motivated the gate is
/// settled (a browse index is global, `bank * setlist_size + slot`; verified across all 1024 slots
/// of a Helix Floor against that unit's own `.hxb`, see `docs/helix-floor.md`), and browsing writes
/// nothing.
///
/// What stays gated is the one irreversible thing: **a save or rename into a setlist the device
/// isn't in.** Reading and navigating are recoverable; overwriting someone's preset is not, and the
/// cross-setlist write path has never run against a Helix Floor, one of which has already been
/// wedged once (`STATUS.md`, INCIDENT 2026-07-26). Lift this once a Floor gets through a session
/// cleanly.
pub fn cross_setlist_write_enabled() -> bool {
    matches!(
        std::env::var("FRETWIRE_SETLISTS").as_deref(),
        Ok("1") | Ok("true")
    )
}
