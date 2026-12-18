# Floor Global Settings: screen evidence complete for all 54 stock settings

Written for: the Claude session working on Fretwire's Floor settings table (PR #41).

## What was done

Every stock setting on the Floor's Global Settings screens was read off the pedal's own screen through the screen
mirror. The value was read over USB (op 24) next to every screenshot.

- **Build:** HX Unbound CE1, a custom build of stock 3.80.0, MD5 a53d3756.
- **Date:** 2026-12-18. **Tool:** `gs_grab.py`, run from the Pi, with no HX Edit.
- **Per setting:**
  1. One knob count, then op 24 of ids 0–400; the id that changed is that knob's id.
  2. Press the knob for the default.
  3. Step one count at a time to each end for the options, or for numbers take the min, max and one step.
  4. Write the original back.
- **Backup check:** all 298 ids matched the backup taken before the run, after every page.

## Files

In this folder (copies of the `step4/` JSONL below):

- `floor_globals_screen_ce1_grabs.jsonl` — 434 lines, one per screenshot.
- `floor_globals_screen_ce1_results.jsonl` — 71 lines, one per setting run; Preset Spillover and Mic In Low Cut have
  extra lines for their follow-up tests.
- `floor_globals_screen_ce1_ops.jsonl` — 583 lines, every op 24/25.
- `floor_globals_screen_ce1_snaptempo.jsonl` — 12 lines, the Per Snapshot tempo steps.
- `floor_globals_screen_ce1_sheet.md` — a copy of the sheet below, as of 2026-12-18. Its `=` marks and "Fretwire
  has" notes compare with the table before the fixes to Volume
  Knob Controls and Auto Impedance.

On the Mac, outside this repo:

- Sheet: `~/Code/hx-unbound-floor-uc/helix-floor/docs/FLOOR_GLOBALS_SCREEN.md`. Per id it gives the screen label,
  page and knob, every option as value = screen text (or range, unit and step), and the knob-press default. `=` marks
  an exact match with `FLOOR_SETTINGS`.
- Evidence: `~/Code/hx-unbound-floor-uc/helix-floor/captures/gsg/`
  - `labels/` — the 11 menu pages.
  - `step4/*.png` — named `<id>_<value>[_default|_step|_min|_max|_orig].png`.
  - `step4/grabs.jsonl` — one line per screenshot: id, value read back, png, page, knob, build, time.
  - `step4/results.jsonl` — one line per setting.
  - `step4/ops.jsonl` — every op 24/25 for the stepped ids, keys as strings like `captures/floor_globals_*.jsonl`,
    but without `raw`.

## Result

All 54 labels match `FLOOR_SETTINGS` exactly. All option names match too, except one in item 2 below. Things that need
a change or a note in the table:

1. **Global BPM: your `15 = Global BPM` is right; 16 is the tempo in use.** The menu's `Global BPM` field shows and
   edits whichever tempo Tempo Select (14) picks; its label never changes.
   - Per Preset (this unit): tap tempo changes 16 and the preset's tempo in the edit buffer; a preset reload puts 16
     back; 15 doesn't move. The field shows 16 (still `120.0` after op 25 wrote 15 = 125), and its knob changes 16.
   - Global: tap tempo changes 15, not 16. The field shows 15 (`125.0`), and its knob changes 15 (125.0 → 125.1).
   - op 25 to 15 doesn't touch the preset and survives a preset reload.
   So 16 is the Floor's current tempo, like the Stomp's 16, and could get a row of its own. Range 20.0–240.0, step 0.1,
   shown `120.0` with no unit, knob-press default 120.0: all measured on 16 (Per Preset). Per Snapshot wasn't tried.
2. **Volume Knob Controls (156), option 2:** the screen shows `1/4" + XLR`, with spaces; the table has `1/4"+XLR`.
3. **Floats over op 25 must be float32.** The Floor refuses MessagePack float64 (status 255, error -3) and accepts the
   same value as float32. This was tested on ids 15, 16, 150, 153 and 164. Fretwire already sends f32; this only
   matters if anything else writes floats.
4. **Preset Spillover (128) asks before it changes:** "The preset must be reloaded. All unsaved changes will be
   lost!", with Cancel / OK. The OK button sits where knob 6's press is. The default (knob press, then OK) is Off. An
   op 25 write changes it with no dialog.
5. **Number formats:**
   - USB In 1/2 Trim (153) and Digital Out Level (164): shown `0.0dB` (sign, one decimal, no space), −60.0 to +18.0,
     one count `+0.1dB` (0.0967 on the wire).
   - Mic In Low Cut (150): 19.9 shown `Off`, then 20–400 Hz in 1 Hz steps, shown `20 Hz` with no decimals.
   - Mic In Gain (32): index 0 = 0 dB, 1 = 9 dB, then 12–60 dB in 3 dB steps (matches the table comment).
6. **Knob-press defaults that differ from this unit's own values:** Auto Impedance 1 (First Enabled), Stomp Mode
   Switches false (8 Switches).

## Left out

The build's own settings, and the values it adds to stock ones, were not stepped and are left out of these
files.

## Remaining checks: id 15 and Global EQ (2026-12-18, CE1)

Done as before: settings backed up first (298 ids), each grab with an op 24 read-back, knob press for the default,
31-count turns to each end. Everything was put back and the 298 ids match the backup. Nothing was saved. Records
are appended to the three JSONL files: `cat` `midi` page 1 col 6 for 15, `cat` `geq` for the Global EQ.

**Global BPM (15), Tempo Select set to Global (then back to Per Preset):**

| | value read back | screen |
|---|---|---|
| this unit's value | 99.0 | `99.0` |
| knob press (default) | 120.0 | `120.0` |
| one count up | 120.1 | |
| top end | 240.0 | `240.0` |
| bottom end | 20.0 | `20.0` |

That matches the table's 20.0 / 240.0 / 120.0 / 0.1, now on 15 itself. Side note: 16 read 115.2 before and after
the run while 15 moved, so under Global 16 does not follow 15. 16 looks like the preset's tempo, not "the tempo in
use" as said above; only the start and end reads show it.

**Global EQ** is its own page (Menu, knob 5), not part of Global Settings. It has three pages of knobs. The on/off
switch is the BYPASS key ("Press BYPASS to turn Global EQ on/off" above the knobs); there is no knob or label for 203.

| id | label (page, knob) | default | bottom end | top end | one count from default | shown as |
|---|---|---|---|---|---|---|
| 190 | Low Freq (1, 1) | 110.0 | 20.0 | 495.0 | 111.0 | `110 Hz`, `20 Hz`, `495 Hz` |
| 191 | Low Q (1, 2) | 0.707 | 0.1 | 10.0 | 0.8 | `0.7`, `0.1`, `10.0` (one decimal, no unit) |
| 192 | Low Gain (1, 3) | 0.0 | −12.0 | +12.0 | 0.0727 | `0.0dB`, `-12.0dB`, `+12.0dB`; one count `+0.1dB` |
| 193 | Mid Freq (1, 4) | 2000.0 | 125.0 | 8000.0 | 2100.0 | `2.0 kHz`, `125 Hz`, `8.0 kHz` |
| 194 | Mid Q (1, 5) | 0.707 | 0.1 | 10.0 | 0.8 | as Low Q |
| 195 | Mid Gain (1, 6) | 0.0 | −12.0 | +12.0 | 0.0727 | as Low Gain |
| 196 | High Freq (2, 1) | 8000.0 | 500.0 | 18000.0 | 8100.0 | `8.0 kHz`, `500 Hz`, `18.0 kHz` |
| 197 | High Q (2, 2) | 0.707 | 0.1 | 10.0 | 0.8 | as Low Q |
| 198 | High Gain (2, 3) | 0.0 | −12.0 | +12.0 | 0.0727 | as Low Gain |
| 199 | Low Cut (2, 4) | 19.9 | 19.9 | 1000.0 | 20.0 | `Off` at 19.9, `20 Hz`, top `1000 Hz` (not kHz) |
| 200 | High Cut (2, 5) | 20100.0 | 1000.0 | 20100.0 | 20000.0 | `Off` at 20100, `20.0 kHz`, bottom `1.0 kHz` |
| 201 | Level (2, 6) | 0.0 | −60.0 | +12.0 | 0.0967 | `0.0dB`, `-60.0dB`, `+12.0dB` |
| 202 | Apply EQ (3, 1) | 3 | options 1, 2, 3 | | | `1/4"`, `XLR`, `1/4"+XLR` (no spaces) |
| 203 | (BYPASS key) | | | | | off: hint line grey; on: hint line white and an EQ icon at the top right |

- **Labels:** 190–200 match the table's names exactly. 201 Level and 202 Apply EQ are on the page but not in the
  table; the type and options above come from the screen.
- **Low Cut and High Cut:** `Off` at 19.9 and 20100 as the table expects, and both are the defaults. Low Cut's top
  shows `1000 Hz`, but High Cut's 1000 shows `1.0 kHz`; the formats differ.
- **Frequency steps:** 1 Hz per count up to 999 Hz, 100 Hz per count from 1 kHz up (owner; the grabs agree: 110 to
  111, 2000 to 2100, 8000 to 8100, High Cut 20100 to 20000).
- **Gain steps are 0.0727 dB a count** (the ±12 range); Level's 0.0967 is the same as the other −60..+18 dB settings.
  The screen rounds to one decimal.
- **Q:** the first count from 0.707 goes to 0.8, so the knob snaps to tenths.
- 202's default 3 matches this unit's value; 203 read back False, True, False across two BYPASS presses.

## Per Snapshot tempo (2026-12-19, CE1)

Tempo Select (14) = 0 is Per Snapshot (`Per Snapshot` on screen). Snapshots were switched with op 88 `{92: index}`;
the current snapshot is key 92 in the get-current reply. Each step was grabbed with 14/15/16 read back, in
`floor_globals_screen_ce1_snaptempo.jsonl` (one line per step, not the grabs format).

| step | snapshot | 16 read back | screen |
|---|---|---|---|
| start, Per Preset | 1 | 115.2 | `115.2` |
| Tempo Select = Per Snapshot | 1 | 115.2 | `120.0` |
| knob 6, +10 counts | 1 | 141.0 | `141.0` |
| switch to snapshot 2 | 2 | 141.0 | `141.0` |
| knob 6, −10 counts | 2 | 119.0 | `119.0` |
| back to snapshot 1 | 1 | 141.0 | `141.0` |
| back to snapshot 2 | 2 | 119.0 | `119.0` |
| three taps on snapshot 2 | 2 | 45.2 | `45.2` |
| back to snapshot 1 | 1 | 141.0 | |

- **Under Per Snapshot, 16 is the current snapshot's tempo,** and the "Global BPM" field shows and edits it. Each
  snapshot keeps its own (key 5 in each snapshot record of the preset document). Tap tempo changes only the current
  snapshot's. 15 stayed 99.0 throughout.
- **16 lags the switch to Per Snapshot:** the screen showed snapshot 1's stored 120.0 at once, while 16 still read the
  preset's 115.2 until the knob moved it.
- **Switching to snapshot 2 carried 141.0 over:** the saved preset has 120.0 in every snapshot, so snapshot 2 very
  likely held 120.0 and took the tempo in use when switched to. Not tested further.
- **A write to 16 under Per Snapshot also sets the preset's own tempo** (the `5 -> 16` field): writing 120.0 there
  moved both snapshot 1 and the preset-level tempo.
- So 16 is the tempo the current Tempo Select reads from: the preset's under Per Preset, the snapshot's under Per
  Snapshot. Under Global it didn't follow 15 (see above).

Put back: every snapshot's tempo was written back to 120.0, as in the saved preset; the preset's own tempo is back
to 115.2, Tempo Select Per Preset, snapshot 1 active. All 298 ids match the backup; no preset reload; nothing saved.
The test values sat in the edit buffer only.

## Not covered here

The USB-only checks on stock firmware (which ids answer, types, clamping past the ends, defaults read back), as your
plan says. Every record names build CE1. The menus and limits are stock code, but the
evidence was seen on the custom build.
