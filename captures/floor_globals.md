# Helix Floor Global Settings — two HX Edit sessions (hxsniff, 2026-11-15 and 2026-12-06)

Two of the owner's own HX Edit sessions with a **Helix Floor (0e41:4248)**, recorded with tonepush's
`tools/hxsniff` (`capture.sh globals`, macOS), so every message has exact boundaries and the click
(`### MARK`) that caused it. The raw logs (1.3 MB and 6.7 MB) stay local. These files are the
Global Settings traffic only.

Firmware: on 2026-11-15 the unit ran **stock 3.80.0**. On 2026-12-06 it ran a custom build
of 3.80.0, whose additions don't touch the Global EQ, which is all that session exercised. Nothing below depends on it.

## How `FLOOR_SETTINGS` was built and checked

1. **Draft:** read offline from Line 6's stock 3.80.0 update file, as a map of where to look. It gave
   the menu pages, labels, types, defaults and ranges. No firmware bytes or code are in this repo.
2. **Checked over USB on stock 3.80.0** (below): all 67 ids answer, each with the type the table
   declares (the Restore Globals Only push of 2026-11-15 reports every one). Every Global EQ id
   reads back the value written to it, and Reset Global EQ gives the table's defaults (2026-12-09).
3. **Checked on the pedal's screen** (2026-12-18 and 19, `floor_globals_screen_ce1.md`): every
   Global Settings menu setting and every Global EQ control was stepped through, with a screen grab
   and an op 24 read-back at each step. That gave each one's label, every option (value and name),
   both range ends and the step, and the default (what pressing the knob resets it to). The unit
   ran a custom build of stock 3.80.0. It adds settings of its own and extra Headphones Monitor
   options; the table leaves both out.

Every part of every row now rests on steps 2 and 3. Step 3 also corrected the draft:
- Global BPM's field edits 16 or 15, depending on Tempo Select, so the table has a row for each and
  fretwire shows the one Tempo Select picks.
- Volume Knob Controls reads `1/4" + XLR`.
- Auto Impedance defaults to First Enabled.
- Mic In Low Cut steps in whole Hz.

## Re-checked on stock 3.80.0 (2026-12-09)

The Global EQ findings of the 2026-12-06 session, repeated on the same unit after flashing stock
3.80.0, with the `fretwire` CLI from a Raspberry Pi instead of HX Edit (op 24 / 25 / 76 / 77 sent
directly). Everything matched:

| Check | Stock 3.80.0 |
|---|---|
| ids 0-400 that answer op 24 | 298, the same set as on the custom build just before the flash |
| op 76 | `{63: false, 55: [110, 0.707, 0, 2000, 0.707, 0, 8000, 0.707, 0, 19.9, 20100, 0, 3]}` |
| op 25 to 203, 199, 190-198, 200 | each accepted and read back with the value written |
| op 76 after those writes | `{63: true, 55: [122, 1.1, 2, 125, 2.2, -4, 4300, 3.3, 6, 41, 12300, 0, 3]}`: each value in its own place, so `55[i]` is id `190 + i` and `63` is 203 |
| op 77 (Reset Global EQ) | answers op 76's shape with the defaults above; op 76 then reads the same |

Not re-checked this way: the `ev22` echo of a write and the type-27 heartbeat. The CLI's sessions
saw no notifications at all, on stock or on the custom build, in 10 s of `watch` or during the
writes. The echo stands on stock from the 2026-11-15 session (the id 27 write, and the pedal-menu
changes of 156 / 158). The heartbeat appears only in the 2026-12-06 HX Edit session, on the custom
build; the 2026-11-15 HX Edit session on stock had none. Whether the custom build or something HX
Edit did in that session causes it is unresolved.

| file | records | what's in it |
|---|---|---|
| `floor_globals_2026-11-15.jsonl` | 524 | connect reads; preset numbering; **Phones / Volume Knob routing changed on the unit's own menu**; **Restore Globals Only** from a backup |
| `floor_globals_2026-12-06.jsonl` | 458 | connect reads; preset numbering; **every Global EQ control** dragged in HX Edit; the curve drag; **Reset Global EQ** |

Kept: op 24 (read) and op 25 (write) requests with their replies, and `ev22` notifications whose
type (key 121) is 25, i.e. `{118: id, 119: value}`. Dropped: the type-27 `ev22` heartbeat
(10,130 of them, empty payload), the connect handshake (identity, device info) and everything else.
No strings or preset data are in either file.

One JSON object per line, in wire order:

```json
{"mark":"globals/eq-enable","t":409.322,"chan":"1080","dir":"out","kind":"req","op":25,
 "msg":{"102":1017,"100":25,"101":{"118":203,"119":true}},"raw":"<8-byte header + msgpack, hex>"}
```

`chan` is the device node (1080 edit/data, 1002 notifications), `dir` is from the host's side,
`msg` is the decoded MessagePack with keys as strings, and `raw` the exact bytes (floats as sent, f32).

## What each click did

| file | click (mark) | traffic |
|---|---|---|
| 11-15, 12-06 | `connect` | HX Edit reads 11–12 ids: 128, 14, 73, 136, 27, (15), 33, 78, 250, 251, 324, 325 |
| 11-15, 12-06 | `numbering-000` / `-01a` | write 27 = true / false (preset numbering 000 / 01A), echoed as `ev22` |
| 11-15 | `fs/phones-1/4`, `fs/phones-xlr` | set **on the Floor**: `ev22` 158 (Headphones Monitor) = 2, 3 |
| 11-15 | `fs/phones-multi` | `ev22` 158 = 2 → 1; 156 stepped 4 → 2 while scrolling |
| 11-15 | `fs/volume-multi` … `fs/volume-digital` | `ev22` 156 (Volume Knob) = 1 Multi, 2 1/4"+XLR, 3 1/4", 4 XLR, 5 Digital |
| 11-15 | `restore-globals-only` | HX Edit reads 87 ids, then the unit pushes `ev22` for **295 ids, 0–380** |
| 12-06 | `eq-enable` | write 203 = true |
| 12-06 | `eq-lowcut-freq` … `eq-highcut-freq` | one id per control, each write echoed: 199 low cut, 190/191/192 low peak freq/Q/gain, 193/194/195 mid, 196/197/198 high, 200 high cut |
| 12-06 | `eq-drag-curve` | writes 196 and 198 together (high peak freq + gain), 9 steps |
| 12-06 | `eq-reset` | no writes: `ev22` for 190–203 = 110, 0.707, 0, 2000, 0.707, 0, 8000, 0.707, 0, 19.9, 20100, **201 = 0**, **202 = 3**, 203 = false |

The `dev-*`, `tempo-*` and some `eq-*` steps were skipped in the scenario and carry no settings traffic.

## Not yet in `FLOOR_SETTINGS` (as of 70e826c)

The Restore Globals Only push lists **295 ids that exist on a Floor, up to 380**. `SCAN_MAX_ID` is
260. 230 of them aren't in `FLOOR_SETTINGS`; each with the value the unit reported
(11-15 unless only the 12-06 file has it). Unnamed until checked against the unit's menus:

```
16=123, 21=0, 22=50, 23=13, 24=50, 28=4, 29=2, 30=8, 33=true, 34=0, 35=-0.1, 36=-0.1, 37=0
38=false, 39=0, 40=0, 41=0, 42=0, 43=0, 44=0, 46=-0.1, 47=-0.1, 48=0, 49=false, 50=0, 51=0, 52=0
53=0, 54=0, 55=0, 56=true, 57=0, 58=1023, 59=0, 60=1023, 61=0, 62=1023, 63=100, 64=None, 74=1
75=0, 78=false, 80=true, 81=false, 82=false, 83=false, 84=0, 85=6, 86=440, 87=false, 88=0, 89=0
90=0, 91=0, 92=0, 93=0, 94=false, 95=false, 96=true, 97=0, 98=10, 99=11, 100=0, 101=1, 105=1
106=1, 107=1, 108=1, 109=1, 110=1, 111=1, 112=1, 113=1, 114=1, 115=1, 116=1, 118=1, 119=true
120=true, 121=0, 122=1, 123=0, 124=true, 125=false, 129=false, 130=8, 131=9, 132=false, 133=1
134=0, 151=false, 152=false, 154=None, 155=None, 157=0.609971, 162=false, 163=false, 201=0, 202=3
250=0, 251=2, 252=0, 253=0, 254=0, 255=0, 256=3.5, 257=0, 258=19.9, 259=20100, 260=0, 261=-15
262=-18, 263=0, 264=0, 265=0, 266=0, 267=0, 268=3.5, 269=0, 270=19.9, 271=20100, 272=0, 273=-15
274=-18, 275=0, 276=0, 277=0, 278=0, 279=0, 280=3.5, 281=0, 282=19.9, 283=20100, 284=0, 285=-15
286=-18, 287=0, 288=0, 289=0, 290=0, 291=0, 292=3, 293=0, 294=19.9, 295=20100, 296=0, 297=-15
298=-18, 299=0, 300=0, 301=0, 302=0, 303=0, 304=3, 305=0, 306=19.9, 307=20100, 308=0, 309=-15
310=-18, 311=0, 312=0, 313=0, 314=0, 315=0, 316=3, 317=0, 318=19.9, 319=20100, 320=0, 321=-15
322=-18, 323=0, 324=0, 325=2, 326=0, 327=0, 328=1, 329=0, 330=true, 331=0.25, 332=0, 333=0, 334=0
335=0, 336=0, 337=1, 338=0, 339=true, 340=0.25, 341=0, 342=0, 343=0, 344=0, 345=0, 346=1, 347=0
348=true, 349=0.25, 350=0, 351=0, 352=0, 353=0, 354=0, 355=1, 356=0, 357=true, 358=0.25, 359=0
360=0, 361=0, 362=0, 363=0, 364=1, 365=0, 366=true, 367=0.25, 368=0, 369=0, 370=0, 371=0, 372=0
373=1, 374=0, 375=true, 376=0.25, 377=0, 378=0, 379=0, 380=2
```
