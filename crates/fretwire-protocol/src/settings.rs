//! The device-settings namespace — what each id *is*, where we know.
//!
//! Settings are a flat numbered space read with op 24 and written with op 25 (see
//! `docs/protocol.md`). Nothing here is documented by Line 6; every entry was read off a physical
//! pedal by changing one thing on its own menus and diffing two dumps — an HX Stomp for most of
//! them, an HX Stomp XL for those marked `[XL]` below.
//!
//! **166 of ids 0..=600 answer on an HX Stomp. 54 are identified; 53 of them are here.** The odd
//! one out is id 28, the current preset index — device state rather than a preference, written
//! properly by `Session::goto_preset`, and deliberately not offered as a settings row.
//!
//! Those two numbers are not a coverage fraction of each other. Nineteen of the identified ids came
//! off an XL and have never been read on a Stomp, and a three-switch pedal has no `FS7 Function` to
//! report — which of them refuse there is unchecked, and a refusal is absence, not an error.
//!
//! That ratio is the normal state of this table, not a gap to be filled in with plausible guesses:
//! an id whose meaning nobody has observed is simply absent, and the UI shows it as a raw number
//! rather than inventing a label. Adding one costs about thirty seconds with
//! `fretwire settings-diff`.

/// How a setting's value should be presented and edited.
///
/// The split between [`Kind::Flag`] and [`Kind::Choice`] is **the type the wire holds**, not a
/// style preference — `false`/`true` in a dump is a flag, `0`/`1`/`2` is a choice. A two-option
/// `Choice` sitting beside a `Flag` (117 and 135 against 10, 25, 26 and 129) is therefore a
/// recorded difference between those ids, not an inconsistency to tidy away. Id 154 was declared a
/// `Flag` here until an XL owner read it back as `1 [int]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// A `bool`. The two labels are what the pedal's own menu calls the states, in `(true, false)`
    /// order — the wire has no notion of which one is "on".
    Flag { on: &'static str, off: &'static str },
    /// An `int` from a fixed set. Values not listed have never been observed; they display as the
    /// bare number rather than being clamped to a neighbour.
    Choice(&'static [(i64, &'static str)]),
    /// A number, in `unit`. `off` is the sentinel the device uses for "off" where it has one — the
    /// global EQ cuts park at 19.9 Hz and 20100 Hz rather than carrying a separate enable.
    Number {
        unit: &'static str,
        off: Option<f64>,
    },
}

/// One identified setting.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    pub id: i64,
    /// Short label, as the pedal's menus name it.
    pub name: &'static str,
    /// Menu grouping, used to section a settings panel.
    pub group: &'static str,
    pub kind: Kind,
}

/// Every setting id we have identified.
///
/// **Read off a physical HX Stomp, 2026-08-22**, except those marked `[XL]`, which an HX Stomp
/// XL owner read off that pedal the same way and contributed — Ins/Outs and Preferences on
/// [2026-08-23], then all of Footswitches, EXP Pedals and Displays on [2026-08-25]. Where the two units'
/// menus name a thing differently the XL's wording is used, because it is the one we have in
/// writing; an id the XL has and the Stomp does not simply refuses on a Stomp, and `scan_settings`
/// treats a refusal as absence rather than as an error.
///
/// **Ordered by id**, which is how the table is searched — presentation order lives in
/// [`MENU_ORDER`], so that finding id 154 here never needs a text search. Ids not here answer but
/// are unidentified — see the module note.
pub const SETTINGS: &[Setting] = &[
    Setting {
        id: 2,
        // [XL] The XL lists the loop's two sides separately. Whether both ids answer on a plain
        // Stomp has not been checked; if one doesn't, it is absent from the panel and that is all.
        name: "Send/Return L",
        group: "Ins/Outs",
        kind: Kind::Flag {
            on: "Line",
            off: "Instrument",
        },
    },
    Setting {
        id: 3,
        // [XL]
        name: "Send/Return R",
        group: "Ins/Outs",
        kind: Kind::Flag {
            on: "Line",
            off: "Instrument",
        },
    },
    Setting {
        id: 9,
        name: "MIDI Base Channel",
        group: "MIDI/Tempo",
        // Zero-based on the wire: the pedal's channel 4 reads back as 3. Presented one-based, since
        // that is what the pedal's screen and every other MIDI device call it.
        kind: Kind::Choice(&[
            (0, "1"),
            (1, "2"),
            (2, "3"),
            (3, "4"),
            (4, "5"),
            (5, "6"),
            (6, "7"),
            (7, "8"),
            (8, "9"),
            (9, "10"),
            (10, "11"),
            (11, "12"),
            (12, "13"),
            (13, "14"),
            (14, "15"),
            (15, "16"),
        ]),
    },
    Setting {
        id: 10,
        // [XL]
        name: "MIDI Thru",
        group: "MIDI/Tempo",
        kind: Kind::Flag {
            on: "On",
            off: "Off",
        },
    },
    Setting {
        id: 11,
        name: "USB MIDI",
        group: "MIDI/Tempo",
        kind: Kind::Flag {
            on: "On",
            off: "Off",
        },
    },
    Setting {
        id: 12,
        // [XL]
        name: "MIDI PC Rx",
        group: "MIDI/Tempo",
        kind: Kind::Choice(&[(0, "Off"), (1, "MIDI"), (2, "USB"), (3, "MIDI+USB")]),
    },
    Setting {
        id: 13,
        // [XL]
        name: "Rx MIDI Clock",
        group: "MIDI/Tempo",
        kind: Kind::Choice(&[(0, "Off"), (1, "MIDI"), (2, "USB"), (3, "Auto")]),
    },
    Setting {
        id: 14,
        name: "Tempo Select",
        group: "MIDI/Tempo",
        kind: Kind::Choice(&[(0, "Snapsht"), (1, "Preset"), (2, "Global")]),
    },
    Setting {
        id: 16,
        name: "BPM",
        group: "MIDI/Tempo",
        kind: Kind::Number {
            unit: "BPM",
            off: None,
        },
    },
    Setting {
        id: 17,
        // [XL]
        name: "Stomp Select",
        group: "Footswitches",
        kind: Kind::Choice(&[(0, "Off"), (1, "Touch"), (2, "Press"), (3, "Both")]),
    },
    Setting {
        id: 18,
        // [XL]
        name: "Preset Mode",
        group: "Footswitches",
        kind: Kind::Choice(&[(0, "Moment"), (1, "Latch")]),
    },
    Setting {
        id: 19,
        // [XL]
        name: "Stomp Mode",
        group: "Footswitches",
        kind: Kind::Choice(&[(0, "4 Swtch"), (1, "6 Swtch")]),
    },
    Setting {
        id: 20,
        // [XL]
        name: "Up/Down Switches",
        group: "Footswitches",
        kind: Kind::Choice(&[(0, "Banks"), (1, "Preset"), (2, "Snapsht")]),
    },
    Setting {
        id: 25,
        // [XL]
        name: "LED Rings",
        group: "Displays",
        kind: Kind::Flag {
            on: "Dim/Brt",
            off: "Off/Brt",
        },
    },
    Setting {
        id: 26,
        // [XL]
        name: "Tap LED",
        group: "Displays",
        kind: Kind::Flag {
            on: "On",
            off: "Off",
        },
    },
    Setting {
        id: 27,
        // **These labels are the XL's, and they are wrong on a plain Stomp.** The flat form spells
        // out the range, so it differs with the preset count: an HX Stomp shows `000-125` and
        // `01A-42C` (126 presets, 42 banks of three), an XL `01A-32D` (128, 32 banks of four).
        // `Setting` has no notion of the device, so what stands here is a **fallback**:
        // `Device::preset_numbering_labels` derives the right pair from each unit's measured counts
        // and the DTO substitutes it, so a connected Stomp or XL is labelled from its own screen.
        // These are what a device with no measured bank size gets — today the Floor and the LT.
        // [Stomp: owner, 2026-08-24. XL: owner, 2026-08-23]
        //
        // **The XL's screen says `000-128` and we deliberately do not repeat it.** That is a
        // firmware bug [confirmed by the owner, 2026-08-24]: the menu draws `000-128` while
        // scrolling that unit's presets stops at 127. The Stomp's `000-125` is the correct max
        // index for its 126, so Line 6 got this right on one unit and wrong on the other.
        //
        // This is the one place the "match what the pedal shows" rule is knowingly broken, and it is
        // not the same case as `Authentc` — that is the pedal's own spelling of a real word, while
        // this is a range that is simply wrong. Repeating it would mean the editor telling an XL
        // owner they have a preset 128, which they do not. `preset_numbering_labels` derives
        // `000-127` for an XL and the panel shows that.
        name: "Preset Number",
        group: "Preferences",
        kind: Kind::Flag {
            // 128 slots is what both fall-back devices hold, so this pair is right for them.
            on: "000-127",
            off: "01A-32D",
        },
    },
    Setting {
        id: 31,
        name: "Input Level",
        group: "Ins/Outs",
        kind: Kind::Flag {
            on: "Line",
            off: "Instrument",
        },
    },
    Setting {
        id: 65,
        // [XL] `Authentc` is the pedal's own spelling, kept [sic] — almost certainly "Authentic"
        // truncated to the width of the screen.
        name: "Tempo Pitch",
        group: "Preferences",
        kind: Kind::Flag {
            on: "Transpr",
            off: "Authentc",
        },
    },
    Setting {
        id: 66,
        // [XL]
        name: "EXP 1 Position",
        group: "EXP Pedals",
        kind: Kind::Choice(&[(0, "Snapsht"), (1, "Preset"), (2, "Global")]),
    },
    Setting {
        id: 67,
        // [XL]
        name: "Snapsht Mode",
        group: "Footswitches",
        kind: Kind::Choice(&[(0, "Moment"), (1, "Latch"), (2, "Toggle")]),
    },
    Setting {
        id: 68,
        // [XL]
        name: "Tip Polarity",
        group: "Preferences",
        kind: Kind::Choice(&[(0, "Normal"), (1, "Inverted")]),
    },
    Setting {
        id: 69,
        // [XL]
        name: "Ring Polarity",
        group: "Preferences",
        kind: Kind::Choice(&[(0, "Normal"), (1, "Inverted")]),
    },
    Setting {
        id: 71,
        // [XL]
        name: "EXP 2 Position",
        group: "EXP Pedals",
        kind: Kind::Choice(&[(0, "Snapsht"), (1, "Preset"), (2, "Global")]),
    },
    Setting {
        id: 73,
        name: "Snapshot Edits",
        group: "Preferences",
        kind: Kind::Choice(&[(0, "Recall"), (1, "Discard")]),
    },
    Setting {
        id: 76,
        // [XL]
        name: "Tx MIDI Clock",
        group: "MIDI/Tempo",
        kind: Kind::Choice(&[(0, "Off"), (1, "MIDI"), (2, "USB"), (3, "MIDI+USB")]),
    },
    Setting {
        id: 77,
        // [XL]
        name: "MIDI PC Tx",
        group: "MIDI/Tempo",
        kind: Kind::Choice(&[(0, "Off"), (1, "MIDI"), (2, "USB"), (3, "MIDI+USB")]),
    },
    Setting {
        id: 81,
        name: "Bypass Type",
        group: "Preferences",
        kind: Kind::Flag {
            on: "DSP",
            off: "Analog",
        },
    },
    Setting {
        id: 94,
        name: "Output Level",
        group: "Ins/Outs",
        kind: Kind::Flag {
            on: "Line",
            off: "Instrument",
        },
    },
    Setting {
        id: 95,
        // [XL]
        name: "EXP/FS Tip",
        group: "Preferences",
        kind: Kind::Flag {
            on: "FS7",
            off: "EXP 1",
        },
    },
    Setting {
        id: 96,
        // [XL]
        name: "EXP/FS Ring",
        group: "Preferences",
        kind: Kind::Flag {
            on: "FS8",
            off: "EXP 2",
        },
    },
    Setting {
        id: 103,
        // [XL]
        name: "Snapshot Reselect",
        group: "Preferences",
        kind: Kind::Choice(&[(0, "Reload"), (1, "Toggle")]),
    },
    Setting {
        id: 117,
        // [XL]
        name: "Swap Up/Down",
        group: "Footswitches",
        kind: Kind::Choice(&[(0, "Off"), (1, "On")]),
    },
    Setting {
        id: 127,
        // **Called "Guitar In-Z" here from 2026-08-22 to 2026-08-23, which is not a name this
        // pedal has ever shown.** The pedal said *Auto In-Z*; the write-up supplied a Helix
        // setting that sounds like it, and the Ins/Outs group came along with it because that is
        // where a Helix keeps *Guitar In-Z*. An XL owner reported the discrepancy and the Stomp's
        // owner confirmed which one they had actually read out.
        //
        // Worth keeping the comment: this entry refused to name its two values because nobody had
        // seen them, and then carried an invented name for a day. The rule this module states
        // applies to the `name` field too.
        //
        // **Read off an HX Stomp, 2026-08-24**: the menu showed *First* at 0 and *Enabled* at 1,
        // each recorded beside its value. The label text came from an XL owner [2026-08-23]; this
        // is the reading that says which way round they go. Until then 0 and 1 had been seen with
        // the menu text not noted either side, so the mapping was not recoverable from that dump
        // and the labels stayed empty rather than being guessed — which is the rule working, not a
        // gap in it.
        name: "Auto In-Z",
        group: "Preferences",
        kind: Kind::Choice(&[(0, "First"), (1, "Enabled")]),
    },
    Setting {
        id: 129,
        // [XL]
        name: "TAP Function",
        group: "Footswitches",
        kind: Kind::Flag {
            on: "AllBypas",
            off: "TAP/Tunr",
        },
    },
    Setting {
        id: 130,
        // [XL]
        name: "FS7 Function",
        group: "Footswitches",
        kind: Kind::Choice(&[
            (0, "TAP/Tunr"),
            (1, "Stomp 7"),
            (2, "Bank Up"),
            (3, "Bank Dn"),
            (4, "PresetUp"),
            (5, "PresetDn"),
            (6, "SnpshtUp"),
            (7, "SnpshtDn"),
            (8, "AllBypas"),
            (9, "TogglEXP"),
        ]),
    },
    Setting {
        id: 131,
        // [XL]
        name: "FS8 Function",
        group: "Footswitches",
        kind: Kind::Choice(&[
            (0, "TAP/Tunr"),
            (1, "Stomp 8"),
            (2, "Bank Up"),
            (3, "Bank Dn"),
            (4, "PresetUp"),
            (5, "PresetDn"),
            (6, "SnpshtUp"),
            (7, "SnpshtDn"),
            (8, "AllBypas"),
            (9, "TogglEXP"),
        ]),
    },
    Setting {
        id: 135,
        // [XL]
        name: "Snapshot CC Send",
        group: "MIDI/Tempo",
        kind: Kind::Choice(&[(0, "Off"), (1, "On")]),
    },
    Setting {
        id: 136,
        // [XL]
        name: "Link Dual Cabs",
        group: "Preferences",
        kind: Kind::Choice(&[(0, "Off"), (1, "On")]),
    },
    Setting {
        id: 153,
        // [XL]
        name: "USB In 1/2 Trim",
        group: "Ins/Outs",
        kind: Kind::Number {
            unit: "dB",
            off: None,
        },
    },
    Setting {
        id: 154,
        // [XL] Landed as a `Flag` and corrected to a `Choice` when `setting-get 154` printed
        // `154 = 1  [int]` [XL, 2026-08-25]. The labels did not move: a dump prints the value, so
        // `0` Return / `1` Aux In is what the original diff showed — only the wire type was
        // transcribed wrong. Whether a third position exists has not been checked; as a `Choice`
        // an unlisted value shows as its number rather than as one of these two.
        name: "Return Type",
        group: "Ins/Outs",
        kind: Kind::Choice(&[(0, "Return"), (1, "Aux In")]),
    },
    Setting {
        id: 156,
        // Both observed states named by the owner: 1 -> 2 was the move to "main + headphones", so
        // 1 is the headphone-only position, where the knob leaves the main outputs alone. `0` has
        // never been seen and is not assumed to exist. The two labels are the XL menu's own
        // wording for those positions [2026-08-23].
        name: "Volume Controls",
        group: "Ins/Outs",
        kind: Kind::Choice(&[(1, "Phones"), (2, "Main+HP")]),
    },
    Setting {
        id: 158,
        // [XL]
        name: "Phones Monitor",
        group: "Ins/Outs",
        kind: Kind::Choice(&[(1, "Main L/R"), (2, "Send")]),
    },
    Setting {
        id: 190,
        name: "EQ low frequency",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "Hz",
            off: None,
        },
    },
    Setting {
        id: 191,
        name: "EQ low Q",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "",
            off: None,
        },
    },
    Setting {
        id: 192,
        name: "EQ low gain",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "dB",
            off: None,
        },
    },
    Setting {
        id: 193,
        name: "EQ mid frequency",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "Hz",
            off: None,
        },
    },
    Setting {
        id: 194,
        name: "EQ mid Q",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "",
            off: None,
        },
    },
    Setting {
        id: 195,
        name: "EQ mid gain",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "dB",
            off: None,
        },
    },
    Setting {
        id: 196,
        name: "EQ high frequency",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "Hz",
            off: None,
        },
    },
    Setting {
        id: 197,
        name: "EQ high Q",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "",
            off: None,
        },
    },
    Setting {
        id: 198,
        name: "EQ high gain",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "dB",
            off: None,
        },
    },
    Setting {
        id: 199,
        name: "EQ low cut",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "Hz",
            off: Some(19.9),
        },
    },
    Setting {
        id: 200,
        name: "EQ high cut",
        group: "Global EQ",
        kind: Kind::Number {
            unit: "Hz",
            off: Some(20100.0),
        },
    },
];

/// The order the pedal's own menus list these in, for the ids where somebody has walked the menu.
///
/// [`SETTINGS`] stays in id order because that is how it is read and edited here; a panel wants the
/// order the pedal puts them in, and the two are not the same list. Keeping the second one as ids
/// rather than as the table's order is what lets both be true at once.
///
/// Ids absent from here sort after every id present, by id — see [`menu_rank`]. That is the honest
/// default: nobody has placed them, so they keep their numeric position rather than being guessed
/// into the middle of a menu.
///
/// Every identified id outside Global EQ has a place here. **135** `Snapshot CC Send` was the last
/// one without, and is the tenth row of MIDI/Tempo — the same row the unplaced default had been
/// sorting it to, so nothing moved on screen and the position is now read rather than fallen back
/// on. `only_the_listed_ids_are_unplaced` holds the set at empty.
pub const MENU_ORDER: &[i64] = &[
    31, 94, 2, 3, 154, 153, 158, 156, // Ins/Outs
    81, 73, 65, 95, 96, 68, 69, 27, 103, 127, 136, // Preferences
    17, 19, 18, 67, 20, 117, 129, 130, 131, // Footswitches
    66, 71, // EXP Pedals
    9, 10, 13, 76, 14, 16, 11, 12, 77, 135, // MIDI/Tempo
    25, 26, // Displays
];

/// Where `id` sits in the pedal's menus — `MENU_ORDER.len()` for an id nobody has placed.
///
/// Sort a row list by `(menu_rank(id), id)` to get menu order where it is known and id order
/// everywhere else.
pub fn menu_rank(id: i64) -> usize {
    MENU_ORDER
        .iter()
        .position(|&m| m == id)
        .unwrap_or(MENU_ORDER.len())
}

/// The device's own factory value for `id`, where we have observed one.
///
/// **Only the global EQ, and only from one unit.** The pedal resets a setting when you push its
/// knob in; these are what an HX Stomp reported after every Global EQ knob had been pushed
/// [2026-08-22]. Id 193 is the one that proves the gesture rather than the state — it had been left
/// at 1900 by hand and came back as 2000.
///
/// Nothing about this is documented: no default appears in any shipped `.models` file, in
/// `HelixControls.json`, or anywhere in the wire protocol, which offers a value and neither a
/// default nor a range. So this is one unit's factory EQ, recorded with its provenance rather than
/// asserted as universal — a Floor or an LT may well differ, the same caveat the Floor's setlist
/// names carry. Every other id returns `None`: their defaults have simply never been observed.
pub fn default_of(id: i64) -> Option<f64> {
    Some(match id {
        190 => 110.0,
        191 => 0.707,
        192 => 0.0,
        193 => 2000.0,
        194 => 0.707,
        195 => 0.0,
        196 => 8000.0,
        197 => 0.707,
        198 => 0.0,
        // The cuts have no separate enable — off *is* a frequency, parked at the end of the range.
        199 => 19.9,
        200 => 20100.0,
        _ => return None,
    })
}

/// Top of the id space a full scan covers. 226 is the highest id that answers on an HX Stomp, and
/// a read costs ~0.8 ms, so rounding up to 260 costs nothing and leaves room for a pedal with a
/// few more.
pub const SCAN_MAX_ID: i64 = 260;

/// The identified setting for `id`, if we have one.
pub fn by_id(id: i64) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.id == id)
}

/// Whether `id` is one we are willing to **write**.
///
/// Only identified ids. Writing an id whose meaning nobody has observed is the one operation in
/// this area that could change something the user cannot find their way back from, and the upside
/// — mapping the space faster — is already served by reading it and changing it on the pedal.
pub fn is_writable(id: i64) -> bool {
    by_id(id).is_some()
}

/// The order the pedal lists its **Global Settings** sections in, read off an HX Stomp and an HX
/// Stomp XL independently — the two agree, so this is the platform's structure rather than one
/// unit's [2026-08-24].
///
/// `Global EQ` is the exception and is **not** one of those sections: it is a separate top-level
/// menu on the pedal. It leads the list because the panel gives it its own tab, and because every
/// id in it sorts before the rest anyway; it is here so that [`group_rank`] can place it and so
/// `every_group_is_declared` keeps covering it.
pub const GROUPS: &[&str] = &[
    "Global EQ",
    "Ins/Outs",
    "Preferences",
    "Footswitches",
    "EXP Pedals",
    "MIDI/Tempo",
    "Displays",
];

/// Where `group` sits in the pedal's menus — `GROUPS.len()` for a name nobody has placed, which is
/// what `"Unidentified"` gets.
///
/// Sort rows by `(group_rank(group), menu_rank(id), id)` for the pedal's own layout. This is the
/// only ordering authority: the panel renders groups in the order its rows arrive rather than
/// keeping a second copy of this list, because that copy went stale the moment [`GROUPS`] changed.
pub fn group_rank(group: &str) -> usize {
    GROUPS
        .iter()
        .position(|&g| g == group)
        .unwrap_or(GROUPS.len())
}

// ---- per-device tables ----------------------------------------------------------------------
//
// Everything above is the **HX Stomp / Stomp XL** table, and it was the only one until the Floor's
// was read. The two families share the namespace and the opcodes but not the meanings: id 2 is
// `Send/Return L` on an XL and `Send/Return 1` on a Floor, id 154 is an XL `Ins/Outs` row and on a
// Floor an I/O store record with no DSP parameter behind it at all. So a pedal gets **its own**
// table, chosen by PID, and anything that names or writes a setting for a connected device asks
// [`table_for`] rather than reading [`SETTINGS`] directly.

/// One pedal family's settings: what each id is, where its menus put it, and its factory values.
#[derive(Debug)]
pub struct Table {
    /// Which pedals this table describes, for messages and tests.
    pub family: &'static str,
    /// Id-ordered, the same contract as [`SETTINGS`].
    pub settings: &'static [Setting],
    /// Menu order, the same contract as [`MENU_ORDER`].
    pub menu_order: &'static [i64],
    /// Section order, the same contract as [`GROUPS`].
    pub groups: &'static [&'static str],
    /// The id holding the tempo in BPM — the one a toolbar tempo field reads, writes and follows.
    /// Each family names its own, so a UI must take it from here, through [`Table::role_of`],
    /// never from a constant of its own. It is 16 on both tables today.
    pub tempo: Option<i64>,
    /// The id saying what a tempo write applies to: per snapshot, per preset or global.
    pub tempo_scope: Option<i64>,
    /// The id holding the stored global tempo, where the family keeps it apart from [`Table::tempo`]:
    /// while [`Table::tempo_scope`] reads Global (2), this is the tempo the pedal plays, and the one
    /// a toolbar shows and writes. 15 on a Floor; none on a Stomp, where nobody has looked.
    pub tempo_global: Option<i64>,
    defaults: fn(i64) -> Option<f64>,
    ranges: fn(i64) -> Option<Range>,
}

/// The span a continuous `Number` setting moves over, so a panel can draw a slider for it. Only
/// where the range is known; a `Number` with none stays a typed field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    /// The finest step worth offering — the resolution the pedal's own knob moves in.
    pub step: f64,
}

impl Table {
    pub fn by_id(&self, id: i64) -> Option<&'static Setting> {
        self.settings.iter().find(|s| s.id == id)
    }

    /// See [`is_writable`]: identified ids only, in **this** family's table.
    pub fn is_writable(&self, id: i64) -> bool {
        self.by_id(id).is_some()
    }

    pub fn menu_rank(&self, id: i64) -> usize {
        self.menu_order
            .iter()
            .position(|&m| m == id)
            .unwrap_or(self.menu_order.len())
    }

    pub fn group_rank(&self, group: &str) -> usize {
        self.groups
            .iter()
            .position(|&g| g == group)
            .unwrap_or(self.groups.len())
    }

    /// See [`default_of`]. A flag's default is `1.0` / `0.0`.
    pub fn default_of(&self, id: i64) -> Option<f64> {
        (self.defaults)(id)
    }

    /// The range of a continuous setting, where known — see [`Range`].
    pub fn range_of(&self, id: i64) -> Option<Range> {
        (self.ranges)(id)
    }

    /// What `id` is to a UI beyond its own row: `"tempo"` or `"tempo_scope"` for this family's
    /// [`Table::tempo`] and [`Table::tempo_scope`], `None` for anything else.
    pub fn role_of(&self, id: i64) -> Option<&'static str> {
        if self.tempo == Some(id) {
            Some("tempo")
        } else if self.tempo_global == Some(id) {
            Some("tempo_global")
        } else if self.tempo_scope == Some(id) {
            Some("tempo_scope")
        } else {
            None
        }
    }
}

/// HX Stomp and HX Stomp XL — [`SETTINGS`], [`MENU_ORDER`], [`GROUPS`], [`default_of`].
pub static STOMP: Table = Table {
    family: "HX Stomp / HX Stomp XL",
    settings: SETTINGS,
    menu_order: MENU_ORDER,
    groups: GROUPS,
    tempo: Some(16),
    tempo_scope: Some(14),
    tempo_global: None,
    defaults: default_of,
    // Never read off a Stomp: its numbers stay typed fields rather than sliders with guessed ends.
    ranges: |_| None,
};

/// The table for the pedal with USB product id `pid`.
///
/// Only the Floor has a table of its own so far. Every other pedal keeps the Stomp table it has
/// always used — an LT or a Rack may well match the Floor, but nobody has checked, and a confident
/// wrong label is worse than the one they have today.
pub fn table_for(pid: u16) -> &'static Table {
    if pid == crate::PID_HELIX_FLOOR {
        &FLOOR
    } else {
        &STOMP
    }
}

/// **Helix Floor**, firmware 3.80.
///
/// The Floor's 3.80 firmware served as a map of where to look: its Global Settings page tables,
/// label table, limits function and value formatter gave the first draft. Every part kept here
/// has since been **observed on a Floor**, except the few tagged `[hypothesis]` where they stand.
///
/// - **On the pedal's screen** [2026-12-18]: for every menu setting, its label, every option (value
///   and name), both ends and the step of each range, and its default (what pressing the knob
///   resets it to). Each value was read back over USB (op 24) beside every screen grab. See
///   `captures/floor_globals_screen_ce1.md` and its sheet.
/// - **Over USB on stock 3.80.0** [2026-12-09]: all 67 ids answer, each with the type declared
///   here (every `Flag` a bool, every `Choice` an int, every `Number` a float). Each Global EQ id
///   reads back the value written to it, and Reset Global EQ (op 77) gives the defaults below.
///   See `captures/floor_globals.md`, which also has HX Edit's own writes of 27 and the EQ.
/// - **Not observed**, tagged `[hypothesis]`: the range ends and default of 15 (measured on 16,
///   which shares its menu field), and the Global EQ's labels, units and "Off" ends.
///
/// Labels are the Floor's menu text. Where that differs from the Stomp table's wording for the
/// same id (27 is `Preset Numbering` here, `Preset Number` there), each pedal keeps its own.
pub static FLOOR: Table = Table {
    family: "Helix Floor",
    settings: FLOOR_SETTINGS,
    menu_order: FLOOR_MENU_ORDER,
    groups: FLOOR_GROUPS,
    // The menu's `Global BPM` field shows whichever of these two Tempo Select (14) picks: 16 under
    // Per Preset, where tap tempo moves 16 and a preset reload puts it back; 15 under Global, where
    // tap tempo and the knob move 15 (screen grabs, 2026-12-18, `captures/floor_globals_screen_ce1.md`).
    tempo: Some(16),
    tempo_scope: Some(14),
    tempo_global: Some(15),
    defaults: floor_default_of,
    ranges: floor_range_of,
};

const fn flag(
    id: i64,
    name: &'static str,
    group: &'static str,
    on: &'static str,
    off: &'static str,
) -> Setting {
    Setting {
        id,
        name,
        group,
        kind: Kind::Flag { on, off },
    }
}

const fn choice(
    id: i64,
    name: &'static str,
    group: &'static str,
    vs: &'static [(i64, &'static str)],
) -> Setting {
    Setting {
        id,
        name,
        group,
        kind: Kind::Choice(vs),
    }
}

const fn number(
    id: i64,
    name: &'static str,
    group: &'static str,
    unit: &'static str,
    off: Option<f64>,
) -> Setting {
    Setting {
        id,
        name,
        group,
        kind: Kind::Number { unit, off },
    }
}

const IO: &str = "Ins/Outs";
const PREFS: &str = "Preferences";
const MIDI: &str = "MIDI/Tempo";
const FS: &str = "Footswitches";
const EXP: &str = "EXP Pedals";
const DISP: &str = "Displays";
const EQ: &str = "Global EQ";

const OFF_ON: &[(i64, &str)] = &[(0, "Off"), (1, "On")];
const MIDI_USB: &[(i64, &str)] = &[(0, "Off"), (1, "MIDI"), (2, "USB"), (3, "MIDI+USB")];
const PER: &[(i64, &str)] = &[(0, "Per Snapshot"), (1, "Per Preset"), (2, "Global")];
const POLARITY: &[(i64, &str)] = &[(0, "Normal"), (1, "Inverted")];
const LINGER: &[(i64, &str)] = &[(0, "Temporary"), (1, "Persistent")];
const REAMP: &[(i64, &str)] = &[
    (1, "Guitar"),
    (2, "Aux"),
    (3, "Variax"),
    (4, "Variax Mags"),
    (5, "Mic"),
];
const MONITOR: &[(i64, &str)] = &[(1, "Multi"), (2, "1/4\""), (3, "XLR")];

/// Id-ordered, like [`SETTINGS`].
pub const FLOOR_SETTINGS: &[Setting] = &[
    flag(0, "1/4\" Outputs", IO, "Line", "Instrument"),
    flag(1, "XLR Outputs", IO, "Line", "Mic"),
    flag(2, "Send/Return 1", IO, "Line", "Instrument"),
    flag(3, "Send/Return 2", IO, "Line", "Instrument"),
    flag(4, "Send/Return 3", IO, "Line", "Instrument"),
    flag(5, "Send/Return 4", IO, "Line", "Instrument"),
    choice(6, "Digital Output", IO, &[(0, "S/PDIF"), (1, "AES/EBU")]),
    choice(
        7,
        "Sample Rate",
        IO,
        &[
            (0, "44.1 kHz"),
            (1, "48 kHz"),
            (2, "88.2 kHz"),
            (3, "96 kHz"),
        ],
    ),
    flag(8, "Mic In 48V Phantom", IO, "On", "Off"),
    // Zero-based on the wire, like the Stomp's; 16 is Omni.
    choice(
        9,
        "MIDI Base Channel",
        MIDI,
        &[
            (0, "1"),
            (1, "2"),
            (2, "3"),
            (3, "4"),
            (4, "5"),
            (5, "6"),
            (6, "7"),
            (7, "8"),
            (8, "9"),
            (9, "10"),
            (10, "11"),
            (11, "12"),
            (12, "13"),
            (13, "14"),
            (14, "15"),
            (15, "16"),
            (16, "Omni"),
        ],
    ),
    flag(10, "MIDI Thru", MIDI, "On", "Off"),
    flag(11, "MIDI Over USB", MIDI, "On", "Off"),
    choice(12, "MIDI PC Receive", MIDI, MIDI_USB),
    choice(
        13,
        "Receive MIDI Clock",
        MIDI,
        &[(0, "Off"), (1, "MIDI"), (2, "USB"), (3, "Auto")],
    ),
    choice(14, "Tempo Select", MIDI, PER),
    number(15, "Global BPM", MIDI, "BPM", None),
    // The tempo in use, as on a Stomp. The menu's one `Global BPM` field edits 16 or 15, whichever
    // Tempo Select picks (see FLOOR's tempo ids), so both carry its label; a UI shows only the one
    // picked, as the pedal does.
    number(16, "Global BPM", MIDI, "BPM", None),
    choice(
        17,
        "Stomp Select",
        FS,
        &[(0, "Off"), (1, "Touch"), (2, "Press"), (3, "Touch+Press")],
    ),
    choice(
        18,
        "Preset Mode Switches",
        FS,
        &[
            (0, "8 Presets"),
            (1, "Preset/Stomp"),
            (2, "Stomp/Preset"),
            (3, "Preset/Snap"),
            (4, "Snap/Preset"),
            (5, "Snap/Stomp"),
            (6, "Stomp/Snap"),
            (7, "8 Snapshots"),
        ],
    ),
    flag(19, "Stomp Mode Switches", FS, "10 Switches", "8 Switches"),
    choice(
        20,
        "Up/Down Switches",
        FS,
        &[(0, "Banks"), (1, "Presets"), (2, "Snapshots")],
    ),
    flag(25, "LED Ring Brightness", DISP, "Dim/Bright", "Off/Bright"),
    flag(26, "Tap Tempo LED", DISP, "On", "Off"),
    flag(27, "Preset Numbering", PREFS, "000-127", "01A-32D"),
    flag(31, "Guitar In Pad", IO, "On", "Off"),
    // Index into the gain steps: 0 dB, then 9 dB to 60 dB in 3 dB steps.
    choice(
        32,
        "Mic In Gain",
        IO,
        &[
            (0, "0 dB"),
            (1, "9 dB"),
            (2, "12 dB"),
            (3, "15 dB"),
            (4, "18 dB"),
            (5, "21 dB"),
            (6, "24 dB"),
            (7, "27 dB"),
            (8, "30 dB"),
            (9, "33 dB"),
            (10, "36 dB"),
            (11, "39 dB"),
            (12, "42 dB"),
            (13, "45 dB"),
            (14, "48 dB"),
            (15, "51 dB"),
            (16, "54 dB"),
            (17, "57 dB"),
            (18, "60 dB"),
        ],
    ),
    flag(65, "Tap Tempo Pitch", PREFS, "Transparent", "Authentic"),
    choice(66, "EXP 1 Pedal Position", EXP, PER),
    choice(
        67,
        "Snapshot Mode Switches",
        FS,
        &[(0, "Auto Return"), (1, "Manual Return")],
    ),
    choice(68, "EXP 1 Polarity", EXP, POLARITY),
    choice(69, "EXP 2 Polarity", EXP, POLARITY),
    choice(70, "EXP 3 Polarity", EXP, POLARITY),
    choice(71, "EXP 2 Pedal Position", EXP, PER),
    choice(72, "EXP 3 Pedal Position", EXP, PER),
    choice(
        73,
        "Snapshot Edits",
        PREFS,
        &[(0, "Recall"), (1, "Discard")],
    ),
    choice(76, "Send MIDI Clock", MIDI, MIDI_USB),
    choice(77, "MIDI PC Send", MIDI, MIDI_USB),
    flag(79, "Duplicate PC Send", MIDI, "On", "Off"),
    choice(102, "Pedal Position Display", DISP, LINGER),
    choice(
        103,
        "Snapshot Reselect",
        PREFS,
        &[(0, "Reload"), (1, "Toggle Prev")],
    ),
    choice(
        104,
        "Joystick Encoder",
        PREFS,
        &[(0, "Model"), (1, "Selection")],
    ),
    choice(117, "Swap Up/Down", FS, OFF_ON),
    choice(126, "Tempo BPM Display", DISP, LINGER),
    choice(
        127,
        "Auto Impedance",
        PREFS,
        &[(0, "First Block"), (1, "First Enabled")],
    ),
    choice(128, "Preset Spillover", PREFS, OFF_ON),
    choice(135, "Snapshot CC Send", MIDI, OFF_ON),
    choice(136, "Link Dual Cabs", PREFS, OFF_ON),
    // 19.9 Hz is the firmware's "off" for this cut, the same sentinel the Global EQ uses.
    number(150, "Mic In Low Cut", IO, "Hz", Some(19.9)),
    number(153, "USB In 1/2 Trim", IO, "dB", None),
    choice(
        156,
        "Volume Knob Controls",
        IO,
        &[
            (1, "Multi"),
            (2, "1/4\" + XLR"),
            (3, "1/4\""),
            (4, "XLR"),
            (5, "Digital"),
        ],
    ),
    choice(158, "Headphones Monitor", IO, MONITOR),
    choice(159, "USB In 1/2 Destination", IO, MONITOR),
    choice(160, "Re-amp Src (USB 7)", IO, REAMP),
    choice(161, "Re-amp Src (USB 8)", IO, REAMP),
    number(164, "Digital Out Level", IO, "dB", None),
    // The Global EQ: the same ids and meanings as the Stomp's, confirmed on a Floor over USB (HX
    // Edit's writes [2026-12-06], fretwire's own on stock [2026-12-09]). [hypothesis] The labels,
    // the units and the 19.9 Hz / 20100 Hz "Off" ends haven't been seen on a Floor's screen yet.
    number(190, "Low Freq", EQ, "Hz", None),
    number(191, "Low Q", EQ, "", None),
    number(192, "Low Gain", EQ, "dB", None),
    number(193, "Mid Freq", EQ, "Hz", None),
    number(194, "Mid Q", EQ, "", None),
    number(195, "Mid Gain", EQ, "dB", None),
    number(196, "High Freq", EQ, "Hz", None),
    number(197, "High Q", EQ, "", None),
    number(198, "High Gain", EQ, "dB", None),
    number(199, "Low Cut", EQ, "Hz", Some(19.9)),
    number(200, "High Cut", EQ, "Hz", Some(20100.0)),
    // The Global EQ's own switch: HX Edit's enable writes `true` here, its reset puts `false`.
    flag(203, "Global EQ", EQ, "On", "Off"),
];

/// The Floor's Global Settings pages, knob by knob — six ids a page, pages in order, sections in
/// [`FLOOR_GROUPS`] order. Global EQ is its own menu, as on the Stomp, and leads.
pub const FLOOR_MENU_ORDER: &[i64] = &[
    203, 199, 200, 190, 191, 192, 193, 194, 195, 196, 197, 198, // Global EQ
    31, 8, 32, 150, 159, 153, // Ins/Outs, page 1
    0, 1, 2, 3, 4, 5, // page 2
    160, 161, 156, 158, 6, 164, // page 3
    7,   // page 4
    73, 65, 27, 103, 104, 128, // Preferences, page 1
    127, 136, // page 2
    9, 10, 13, 76, 14, 15, 16, // MIDI/Tempo, page 1 (15 and 16 share the sixth knob)
    11, 12, 77, 79, 135, // page 2
    17, 18, 19, 67, 20, 117, // Footswitches
    68, 69, 70, 66, 71, 72, // EXP Pedals
    25, 26, 102, 126, // Displays
];

/// The Floor's section order — its firmware's category list (`In/Outs`, `Preferences`,
/// `MIDI/Tempo`, `Footswitches`, `EXP Pedals`, `Displays`), which differs from the Stomp's — with
/// Global EQ leading, for the same reason [`GROUPS`] gives.
pub const FLOOR_GROUPS: &[&str] = &[
    "Global EQ",
    "Ins/Outs",
    "Preferences",
    "MIDI/Tempo",
    "Footswitches",
    "EXP Pedals",
    "Displays",
];

/// The Floor's continuous settings and the span each moves over: both ends and the step each
/// seen on the pedal's screen [2026-12-18]. The Global EQ draws its own controls and keeps its own
/// spans (see `GlobalEq.svelte`).
pub fn floor_range_of(id: i64) -> Option<Range> {
    let (min, max, step) = match id {
        // Both ends measured on 16. [hypothesis] for 15, which shares the menu field but was only
        // moved one 0.1 step.
        15 | 16 => (20.0, 240.0, 0.1),
        // 19.9 Hz is "off", the bottom of the range; above it the knob moves in whole Hz.
        150 => (19.9, 400.0, 1.0),
        153 | 164 => (-60.0, 18.0, 0.1),
        _ => return None,
    };
    Some(Range { min, max, step })
}

/// The Floor's factory values — **every** id, unlike the Stomp's. Each menu setting's is what
/// pressing its knob resets it to, seen on the pedal's screen [2026-12-18]. The Global EQ's are
/// what Reset Global EQ put back, over USB from HX Edit [2026-12-06] and fretwire on stock
/// [2026-12-09]. [hypothesis] 15's 120 is the firmware's; its knob press was seen only on 16.
pub fn floor_default_of(id: i64) -> Option<f64> {
    Some(match id {
        0 | 1 | 11 | 25 | 26 => 1.0,
        2 | 3 | 4 | 5 | 8 | 10 | 19 | 27 | 31 | 65 | 79 | 203 => 0.0,
        6 | 9 => 0.0,
        12 | 13 => 3.0,
        7 | 14 | 17 | 66 | 71 | 72 | 127 => 1.0,
        15 | 16 => 120.0,
        18 | 20 | 32 | 67 | 68 | 69 | 70 | 73 | 76 | 102 | 103 | 104 | 117 | 126 | 128 | 135
        | 136 => 0.0,
        77 => 3.0,
        150 => 19.9,
        153 | 164 => 0.0,
        156 | 158 | 159 | 160 => 1.0,
        161 => 5.0,
        _ => return default_of(id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Id order is the table's contract, not an accident: this file is searched by number as often
    /// as it is read top to bottom. Menu order is [`MENU_ORDER`]'s job, so a new setting goes in at
    /// its number and gets placed there, not spliced into the middle of the table.
    #[test]
    fn ids_are_unique_and_sorted() {
        let ids: Vec<i64> = SETTINGS.iter().map(|s| s.id).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            ids, sorted,
            "SETTINGS must be id-ordered with no duplicates"
        );
    }

    #[test]
    fn every_group_is_declared() {
        for s in SETTINGS {
            assert!(
                GROUPS.contains(&s.group),
                "{} is in group {:?}, which GROUPS does not list",
                s.name,
                s.group
            );
        }
    }

    /// The one this whole area was blocked on. Its two labels are the strings the preset list
    /// numbers itself by, so they are not free to drift.
    #[test]
    fn preset_numbering_is_id_27() {
        let s = by_id(27).unwrap();
        assert_eq!(s.name, "Preset Number");
        assert_eq!(
            s.kind,
            Kind::Flag {
                on: "000-127",
                off: "01A-32D"
            }
        );
    }

    /// Nothing may be written that we have not identified — see [`is_writable`].
    #[test]
    fn only_identified_ids_are_writable() {
        assert!(is_writable(27));
        // 128 answers on a Stomp (the handshake reads it) and has never been identified.
        assert!(!is_writable(128));
        assert!(!is_writable(-1));
    }

    /// Defaults are known for the EQ and nothing else, and that asymmetry is the point — it says
    /// which ones we have watched the pedal reset.
    #[test]
    fn defaults_cover_the_eq_and_only_the_eq() {
        for s in SETTINGS {
            let eq = s.group == "Global EQ";
            assert_eq!(
                default_of(s.id).is_some(),
                eq,
                "{} ({}) disagrees about having a default",
                s.name,
                s.id
            );
        }
        // Flat: no boost or cut on any of the three bands.
        assert_eq!(default_of(192), Some(0.0));
        assert_eq!(default_of(195), Some(0.0));
        assert_eq!(default_of(198), Some(0.0));
        // And both cuts parked at their off sentinels rather than at an audible corner.
        assert_eq!(default_of(199), Some(19.9));
        assert_eq!(default_of(200), Some(20100.0));
        assert_eq!(default_of(27), None);
    }

    /// `MENU_ORDER` is a view onto the table, so every id in it must be one the table has, and no
    /// id may appear twice — either would silently drop a row or render one in two places.
    #[test]
    fn menu_order_places_real_ids_once() {
        let mut seen = Vec::new();
        for &id in MENU_ORDER {
            assert!(
                by_id(id).is_some(),
                "MENU_ORDER places id {id}, which SETTINGS does not have"
            );
            assert!(!seen.contains(&id), "MENU_ORDER places id {id} twice");
            seen.push(id);
        }
    }

    /// The counterpart to `menu_order_places_real_ids_once`: an identified id outside the Global EQ
    /// tab should have a place in the pedal's menus, and the ones that don't are named here rather
    /// than left to be noticed. The list is empty — id 135 was the last entry and was placed by
    /// PR #17 — so the next id that arrives without a position fails here instead of sorting last
    /// unremarked. Adding one to `UNPLACED` is how you say "known to be unread", not a way past it.
    #[test]
    fn only_the_listed_ids_are_unplaced() {
        const UNPLACED: &[i64] = &[];
        let missing: Vec<i64> = SETTINGS
            .iter()
            .filter(|s| s.group != "Global EQ" && menu_rank(s.id) == MENU_ORDER.len())
            .map(|s| s.id)
            .collect();
        assert_eq!(missing, UNPLACED, "an identified id has no menu position");
    }

    /// Footswitches and EXP Pedals were declared and empty from 2026-08-24 to 2026-08-25, with a
    /// paragraph in [`GROUPS`] explaining why. That paragraph is gone because they are populated;
    /// this is what keeps them that way, and says a section arrives with its ids, not ahead of them.
    #[test]
    fn every_declared_group_has_rows() {
        for g in GROUPS {
            assert!(
                SETTINGS.iter().any(|s| s.group == *g),
                "group {g:?} is declared but has no settings"
            );
        }
    }

    /// An id nobody has placed sorts after every id somebody has, rather than to the top — the
    /// unplaced majority must not push the menu-ordered block down the panel.
    #[test]
    fn unplaced_ids_sort_after_placed_ones() {
        assert!(menu_rank(31) < menu_rank(94));
        assert!(menu_rank(156) < menu_rank(190));
        assert_eq!(menu_rank(190), MENU_ORDER.len());
        // Not a setting at all, and not a panic either.
        assert_eq!(menu_rank(-1), MENU_ORDER.len());
    }

    /// The pedal's section order is the one thing the panel must not re-derive, so it has to be
    /// stated once and be reachable. A group that exists in the table and not in [`GROUPS`] would
    /// sort last silently; `every_group_is_declared` catches that, and this catches the inverse —
    /// that the order is the one read off the hardware.
    #[test]
    fn groups_rank_in_the_pedals_menu_order() {
        assert!(group_rank("Ins/Outs") < group_rank("Preferences"));
        assert!(group_rank("Preferences") < group_rank("Footswitches"));
        assert!(group_rank("Footswitches") < group_rank("EXP Pedals"));
        assert!(group_rank("EXP Pedals") < group_rank("MIDI/Tempo"));
        assert!(group_rank("MIDI/Tempo") < group_rank("Displays"));
        // Not a group at all — the raw tier, which must land after every named section.
        assert_eq!(group_rank("Unidentified"), GROUPS.len());
        assert!(GROUPS.iter().all(|g| group_rank(g) < GROUPS.len()));
    }

    /// MIDI and Tempo are one section on the pedal, not two. They were two here until 2026-08-24,
    /// which is why this is pinned rather than left to the group list to imply.
    #[test]
    fn midi_and_tempo_are_one_section() {
        for id in [9, 11, 14, 16] {
            assert_eq!(by_id(id).unwrap().group, "MIDI/Tempo", "id {id}");
        }
    }

    /// A choice with no entries is how "observed, never explained" is recorded — it must stay
    /// legal, because the alternative is inventing labels.
    ///
    /// Deliberately not pinned to an id. It used to assert this of id 127, which was the table's
    /// only unexplained choice until that id's values were read off the pedal [2026-08-24] — at
    /// which point the test failed for the one reason it should never fail: the table got *better*.
    /// The invariant is about the shape, so it is stated about the shape, and the next id to arrive
    /// unexplained inherits it for free.
    #[test]
    fn a_choice_may_be_empty() {
        const UNEXPLAINED: Setting = Setting {
            id: -1,
            name: "observed, never explained",
            group: "Preferences",
            kind: Kind::Choice(&[]),
        };
        let Kind::Choice(options) = UNEXPLAINED.kind else {
            panic!("an empty choice must stay a choice, not decay to another kind");
        };
        assert!(options.is_empty());
    }

    /// The Floor table keeps the Stomp table's contracts: id order, no duplicates, every group
    /// declared, every id placed in a menu exactly once and every placed id real.
    #[test]
    fn the_floor_table_keeps_the_same_contracts() {
        let ids: Vec<i64> = FLOOR_SETTINGS.iter().map(|s| s.id).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            ids, sorted,
            "FLOOR_SETTINGS must be id-ordered with no duplicates"
        );
        for s in FLOOR_SETTINGS {
            assert!(
                FLOOR_GROUPS.contains(&s.group),
                "{} ({}) has an undeclared group",
                s.name,
                s.id
            );
            assert_eq!(
                FLOOR_MENU_ORDER.iter().filter(|&&m| m == s.id).count(),
                1,
                "{} ({}) must be placed in FLOOR_MENU_ORDER exactly once",
                s.name,
                s.id
            );
        }
        for &id in FLOOR_MENU_ORDER {
            assert!(
                FLOOR.by_id(id).is_some(),
                "FLOOR_MENU_ORDER places id {id}, which the table lacks"
            );
        }
    }

    /// Read off the firmware, so unlike the Stomp's every Floor id has a factory value — and a
    /// flag's is 0 or 1, a choice's is one of its own options.
    #[test]
    fn every_floor_setting_has_a_default_of_its_own_kind() {
        for s in FLOOR_SETTINGS {
            let d = FLOOR
                .default_of(s.id)
                .unwrap_or_else(|| panic!("{} ({}) has no default", s.name, s.id));
            match s.kind {
                Kind::Flag { .. } => assert!(d == 0.0 || d == 1.0, "{} default {d}", s.name),
                Kind::Choice(vs) => assert!(
                    vs.iter().any(|(v, _)| *v as f64 == d),
                    "{} default {d} is not one of its options",
                    s.name
                ),
                Kind::Number { .. } => {}
            }
        }
        assert_eq!(FLOOR.default_of(15), Some(120.0));
        assert_eq!(FLOOR.default_of(16), Some(120.0));
        assert_eq!(FLOOR.default_of(127), Some(1.0));
        assert_eq!(FLOOR.default_of(161), Some(5.0));
        assert_eq!(FLOOR.default_of(199), Some(19.9));
        assert_eq!(FLOOR.default_of(203), Some(0.0));
    }

    /// The tempo a toolbar shows is the family's own BPM row: 16 on both, the tempo in use. A Floor
    /// also names 15, the stored global tempo the pedal plays while Tempo Select is Global. Both
    /// scope rows are 14.
    #[test]
    fn each_family_names_its_own_tempo_ids() {
        for t in [&STOMP, &FLOOR] {
            let bpm = t.by_id(t.tempo.unwrap()).unwrap();
            assert!(
                matches!(bpm.kind, Kind::Number { unit: "BPM", .. }),
                "{}: {} is not a BPM number",
                t.family,
                bpm.name
            );
            let scope = t.by_id(t.tempo_scope.unwrap()).unwrap();
            assert!(matches!(scope.kind, Kind::Choice(_)), "{}", t.family);
            assert_eq!(t.role_of(bpm.id), Some("tempo"));
            assert_eq!(t.role_of(scope.id), Some("tempo_scope"));
        }
        assert_eq!(STOMP.tempo, Some(16));
        assert_eq!(FLOOR.tempo, Some(16));
        assert_eq!(FLOOR.role_of(15), Some("tempo_global"));
        assert_eq!(FLOOR.by_id(15).unwrap().name, "Global BPM");
        assert_eq!(STOMP.tempo_global, None);
        assert_eq!(STOMP.role_of(15), None);
    }

    /// The pedal picks the table. The Floor gets its own; everything else keeps the Stomp's.
    #[test]
    fn the_connected_pedal_picks_the_table() {
        assert_eq!(table_for(crate::PID_HELIX_FLOOR).family, "Helix Floor");
        assert_eq!(table_for(crate::PID_HX_STOMP).family, STOMP.family);
        assert_eq!(table_for(crate::PID_HX_STOMP_XL).family, STOMP.family);
        assert_eq!(table_for(crate::PID_HELIX_LT).family, STOMP.family);
        // Same id, different meanings on the two families.
        assert_eq!(STOMP.by_id(2).unwrap().name, "Send/Return L");
        assert_eq!(FLOOR.by_id(2).unwrap().name, "Send/Return 1");
        // An id only one family has identified is writable only there.
        assert!(FLOOR.is_writable(158) && FLOOR.by_id(158).unwrap().name == "Headphones Monitor");
        assert!(!FLOOR.is_writable(94));
        assert!(STOMP.is_writable(94));
    }

    /// Every continuous Floor setting outside the Global EQ has a range, so the panel can draw it
    /// as a slider; nothing else does, so a list of fixed values never becomes one.
    #[test]
    fn floor_ranges_cover_its_continuous_settings_and_only_those() {
        for s in FLOOR_SETTINGS {
            let continuous = matches!(s.kind, Kind::Number { .. }) && s.group != "Global EQ";
            assert_eq!(
                FLOOR.range_of(s.id).is_some(),
                continuous,
                "{} ({})",
                s.name,
                s.id
            );
            if let Some(r) = FLOOR.range_of(s.id) {
                let d = FLOOR.default_of(s.id).unwrap();
                assert!(
                    r.min < r.max && r.min <= d && d <= r.max,
                    "{} default {d} outside {r:?}",
                    s.name
                );
            }
        }
        assert_eq!(STOMP.range_of(16), None);
    }
}
