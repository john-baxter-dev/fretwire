# Helix Floor Global Settings, read off the pedal's screen (for Fretwire's `FLOOR_SETTINGS`)

Evidence for fretwire PR #41: each setting's label, options or range, and default, **seen on the Floor's own
screen** (screen mirror) with the value **read back over USB** (op 24) beside every screenshot.

- **Build:** HX Unbound **CE1** (custom build of stock 3.80.0, MD5 a53d3756). Global Settings menus and limits are
  stock code; the build's own settings, and the values it adds to stock ones, are left out below.
- **Date:** 2026-12-18. **Tool:** `helix-floor/floor/auto/gs_grab.py` from the Pi (screen mirror, button / knob
  emulation, op 24 / 25), no HX Edit.
- **How:** one knob count, then op 24 of all ids 0..400: the id that changed is the column's id. Default = what the
  screen and op 24 show after **pressing that knob** (the firmware's own reset). Options: from the bottom, one knob
  count at a time to the end (the value stops changing; no setting wrapped). Numbers: 31-count turns to each end, one
  count from the default for the step. Every value written back (op 25, or the knob, see finding 2) and checked; all
  298 ids matched the backup taken before the run, after every page.
- **Files** (`helix-floor/captures/gsg/`, local): `labels/` the 11 pages; `step4/` 356 screenshots named
  `<id>_<value>[_default|_step|_min|_max|_orig].png`, `grabs.jsonl` (one line per screenshot: id, value read
  back, png, page, column, build, time), `results.jsonl` (one line per setting), `ops.jsonl` (every op 24 / 25 for the
  stepped ids, keys as strings as in `captures/floor_globals_*.jsonl`).

`=` means the screen shows exactly what Fretwire's table says (casing and spacing included).

## Stepped on the unit: all 54 stock settings

| id | label on screen | page | options (value = screen text) or range | default (knob press) |
|---|---|---|---|---|
| 25 | = LED Ring Brightness | Displays 1/1, knob 1 | false = Off/Bright, true = Dim/Bright (=) | true (Dim/Bright) |
| 26 | = Tap Tempo LED | Displays, knob 2 | false = Off, true = On (=) | true (On) |
| 102 | = Pedal Position Display | Displays, knob 3 | 0 Temporary, 1 Persistent (=) | 0 |
| 126 | = Tempo BPM Display | Displays, knob 4 | 0 Temporary, 1 Persistent (=) | 0 |
| 73 | = Snapshot Edits | Preferences 1/2, knob 1 | 0 Recall, 1 Discard (=) | 0 |
| 65 | = Tap Tempo Pitch | Preferences 1, knob 2 | false = Authentic, true = Transparent (=) | false |
| 27 | = Preset Numbering | Preferences 1, knob 3 | false = 01A-32D, true = 000-127 (=) | false (01A-32D) |
| 103 | = Snapshot Reselect | Preferences 1, knob 4 | 0 Reload, 1 Toggle Prev (=) | 0 |
| 104 | = Joystick Encoder | Preferences 1, knob 5 | 0 Model, 1 Selection (=) | 0 |
| 127 | = Auto Impedance | Preferences 2/2, knob 1 | 0 First Block, 1 First Enabled (=) | **1** (First Enabled) |
| 136 | = Link Dual Cabs | Preferences 2, knob 2 | 0 Off, 1 On (=) | 0 |
| 9 | = MIDI Base Channel | MIDI/Tempo 1/2, knob 1 | 0..15 = "1".."16", 16 = Omni (=) | 0 ("1") |
| 10 | = MIDI Thru | MIDI/Tempo 1, knob 2 | false = Off, true = On (=) | false |
| 13 | = Receive MIDI Clock | MIDI/Tempo 1, knob 3 | 0 Off, 1 MIDI, 2 USB, 3 Auto (=) | 3 (Auto) |
| 76 | = Send MIDI Clock | MIDI/Tempo 1, knob 4 | 0 Off, 1 MIDI, 2 USB, 3 MIDI+USB (=) | 0 |
| 14 | = Tempo Select | MIDI/Tempo 1, knob 5 | 0 Per Snapshot, 1 Per Preset, 2 Global (=) | 1 (Per Preset) |
| **16** (15 with Tempo Select = Global, see 1.) | = Global BPM | MIDI/Tempo 1, knob 6 | number, shown `120.0` (one decimal, no unit), step 0.1, **min 20.0, max 240.0** | 120.0 |
| 12 | = MIDI PC Receive | MIDI/Tempo 2/2, knob 2 | 0 Off, 1 MIDI, 2 USB, 3 MIDI+USB (=) | 3 |
| 77 | = MIDI PC Send | MIDI/Tempo 2, knob 3 | 0 Off, 1 MIDI, 2 USB, 3 MIDI+USB (=) | 3 |
| 79 | = Duplicate PC Send | MIDI/Tempo 2, knob 4 | false = Off, true = On (=) | false |
| 135 | = Snapshot CC Send | MIDI/Tempo 2, knob 5 | 0 Off, 1 On (=) | 0 |
| 68 | = EXP 1 Polarity | EXP Pedals 1/1, knob 1 | 0 Normal, 1 Inverted (=) | 0 |
| 69 | = EXP 2 Polarity | EXP Pedals, knob 2 | 0 Normal, 1 Inverted (=) | 0 |
| 70 | = EXP 3 Polarity | EXP Pedals, knob 3 | 0 Normal, 1 Inverted (=) | 0 |
| 66 | = EXP 1 Pedal Position | EXP Pedals, knob 4 | 0 Per Snapshot, 1 Per Preset, 2 Global (=) | 1 |
| 71 | = EXP 2 Pedal Position | EXP Pedals, knob 5 | 0 Per Snapshot, 1 Per Preset, 2 Global (=) | 1 |
| 72 | = EXP 3 Pedal Position | EXP Pedals, knob 6 | 0 Per Snapshot, 1 Per Preset, 2 Global (=) | 1 |
| 17 | = Stomp Select | Footswitches 1/1, knob 1 | 0 Off, 1 Touch, 2 Press, 3 Touch+Press (=) | 1 (Touch) |
| 18 | = Preset Mode Switches | Footswitches, knob 2 | 0 8 Presets, 1 Preset/Stomp, 2 Stomp/Preset, 3 Preset/Snap, 4 Snap/Preset, 5 Snap/Stomp, 6 Stomp/Snap, 7 8 Snapshots (=) | 0 (8 Presets) |
| 19 | = Stomp Mode Switches | Footswitches, knob 3 | false = 8 Switches, true = 10 Switches (=) | **false** (8 Switches) |
| 67 | = Snapshot Mode Switches | Footswitches, knob 4 | 0 Auto Return, 1 Manual Return (=) | 0 |
| 20 | = Up/Down Switches | Footswitches, knob 5 | 0 Banks, 1 Presets, 2 Snapshots (=) | 0 (Banks) |
| 117 | = Swap Up/Down | Footswitches, knob 6 | 0 Off, 1 On (=) | 0 |
| 11 | = MIDI Over USB | MIDI/Tempo 2/2, knob 1 | false = Off, true = On (=) | true (On) |
| 128 | = Preset Spillover | Preferences 1/2, knob 6 | 0 Off, 1 On (=); On is the top (a further turn changes nothing). **Each change asks to confirm** (see 2.) | 0 (Off), after the confirm (see 2.) |
| 31 | = Guitar In Pad | Ins/Outs 1/4, knob 1 | false = Off, true = On (=) | false |
| 8 | = Mic In 48V Phantom | Ins/Outs 1, knob 2 | false = Off, true = On (=) (nothing on the mic input) | false |
| 32 | = Mic In Gain | Ins/Outs 1, knob 3 | 0 = 0 dB, 1 = 9 dB, 2..18 = 12 dB..60 dB in 3 dB steps (=) | 0 (0 dB) |
| 150 | = Mic In Low Cut | Ins/Outs 1, knob 4 | number, Hz: bottom 19.9 shown **`Off`**, then `20 Hz` .. `400 Hz` in 1 Hz steps (shown `20 Hz`, no decimals) | 19.9 (Off) |
| 159 | = USB In 1/2 Destination | Ins/Outs 1, knob 5 | 1 Multi, 2 1/4", 3 XLR (=) | 1 (Multi) |
| 153 | = USB In 1/2 Trim | Ins/Outs 1, knob 6 | number, shown `0.0dB` (sign, one decimal, no space), min `-60.0dB`, max `+18.0dB`, one count `+0.1dB` (wire 0.0967) | 0.0 |
| 0 | = 1/4" Outputs | Ins/Outs 2/4, knob 1 | false = Instrument, true = Line (=) | true (Line) |
| 1 | = XLR Outputs | Ins/Outs 2, knob 2 | false = Mic, true = Line (=) | true (Line) |
| 2 | = Send/Return 1 | Ins/Outs 2, knob 3 | false = Instrument, true = Line (=) | false |
| 3 | = Send/Return 2 | Ins/Outs 2, knob 4 | false = Instrument, true = Line (=) | false |
| 4 | = Send/Return 3 | Ins/Outs 2, knob 5 | false = Instrument, true = Line (=) | false |
| 5 | = Send/Return 4 | Ins/Outs 2, knob 6 | false = Instrument, true = Line (=) | false |
| 160 | = Re-amp Src (USB 7) | Ins/Outs 3/4, knob 1 | 1 Guitar, 2 Aux, 3 Variax, 4 Variax Mags, 5 Mic (=) | 1 (Guitar) |
| 161 | = Re-amp Src (USB 8) | Ins/Outs 3, knob 2 | 1 Guitar, 2 Aux, 3 Variax, 4 Variax Mags, 5 Mic (=) | 5 (Mic) |
| 156 | = Volume Knob Controls | Ins/Outs 3, knob 3 | 1 Multi, 2 **`1/4" + XLR`** (spaces round the +; Fretwire has `1/4"+XLR`), 3 1/4", 4 XLR, 5 Digital | 1 (Multi) |
| 158 | = Headphones Monitor | Ins/Outs 3, knob 4 | 1 Multi, 2 1/4", 3 XLR (=) | 1 (Multi) |
| 6 | = Digital Output | Ins/Outs 3, knob 6 | 0 S/PDIF, 1 AES/EBU (=) | 0 |
| 164 | = Digital Out Level | Ins/Outs 4/4, knob 1 | number, as 153: min `-60.0dB`, max `+18.0dB`, one count `+0.1dB` | 0.0 |
| 7 | = Sample Rate | Ins/Outs 4, knob 2 | 0 44.1 kHz, 1 48 kHz, 2 88.2 kHz, 3 96 kHz (=) | 1 (48 kHz) |

Findings for the table:

1. **Global BPM: 15 is the stored global tempo, 16 the tempo in use; the menu field shows whichever Tempo Select
   picks.** Measured 2026-12-18 (`captures/gsg/tempo15/`), every step put back:
   - Tempo Select = Per Preset (this unit): tap tempo changes **16** and the preset's tempo in the edit buffer;
     reloading the preset puts 16 back to the preset's tempo; 15 doesn't move. The menu's `Global BPM` field shows
     16 (still `120.0` after op 25 wrote 15 = 125) and its knob changes 16. That is what the stepped row above shows.
   - Tempo Select = Global: tap tempo changes **15**, 16 doesn't move; the same field (label unchanged, `Global BPM`)
     shows 15 (`125.0`) and its knob changes 15 (125.0 -> 125.1).
   - op 25 to 15 doesn't touch the preset and survives a preset reload.
   So Fretwire's `15 = Global BPM` is right; 16 is the Floor's current tempo (as the Stomp's 16). Per Snapshot not
   tried. The 20.0-240.0 range and 0.1 step above were measured on 16 (Per Preset); 15 was only stepped once.
2. **Floats must go as float32.** The tool first wrote floats as MessagePack float64, and the Floor refused every
   one (status 255, error -3: ids 15, 16, 150, 153, 164), so those were put back with the knob. The same values as
   float32 (as Fretwire sends them) were accepted for all five, read back unchanged (2026-12-18, after the run). Every
   other op 25 in the run was accepted, and the screen redrew at once.
3. **Preset Spillover (128) asks before it changes.** Turning its knob brings up "The preset must be reloaded. All
   unsaved changes will be lost!" with Cancel (left) and OK on knob 6's place; only OK changes id 128 (0 -> 1 seen,
   `128_up1_okbox.png`, `128_1_up1.png`, full dialog in `128_1_up2.png`). Because OK sits where knob 6's press is,
   pressing the knob answers an open dialog. **Default:** from On (set by op 25, which changes 128 without any
   dialog), one knob-6 press opens the same dialog (`128_1_dt_press.png`, value still 1); OK then gives 0 / Off
   (`128_0_dt_ok_1s.png`, same at 3 s and 6 s). So the knob-press default is Off, applied only after the confirm.
   Stepped 2026-12-18 20:51 and 20:55 with the owner's word; the unit was on a preset with no unsaved edits.
4. Knob-press defaults that differ from this unit's values: Auto Impedance 1 (First Enabled; the unit had 0), Stomp
   Mode Switches false (8 Switches; the unit had 10).
5. Footswitches stepped 2026-12-18 20:02, Ins/Outs 20:56-21:09 (PiPedal stopped meanwhile; phantom power with nothing
   on the mic input), each with the owner's word.
6. Mic In Low Cut's step is **1 Hz per knob count**: up from Off `20 Hz, 21 Hz ... 31 Hz` and down near the top
   `384 Hz ... 379 Hz`, screen and op 24 agreeing at every count (`150_<hz>_up<n>.png`, `150_<hz>_down<n>.png`).
   A fast 93-count turn landed between steps (op 24 read 384.796); the next single count gave 384 exactly.

Every one of the 54 stock labels matches Fretwire's name exactly (`=`).

Every stock setting on the Floor's Global Settings screens is now stepped.
