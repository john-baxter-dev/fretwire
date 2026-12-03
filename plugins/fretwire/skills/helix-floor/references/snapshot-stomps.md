# Experimental snapshot-stomp preparation

This optional workflow requires an installed `fretwire-preset-helper` whose help lists `prepare-snapshot-stomps`. The marketplace does not install or implement that executable. If it is absent, stop this workflow rather than guessing a replacement command. Normal inspection remains available.

`fretwire-preset-helper prepare-snapshot-stomps` creates a candidate raw preset stream without opening USB:

```sh
fretwire-preset-helper prepare-snapshot-stomps \
  --target /path/to/target.raw \
  --donor /path/to/private-floor-donor.raw \
  --donor-snapshot 1 \
  --output /path/to/new-candidate.raw
```

Use raw streams captured from a Helix Floor. `fretwire read-slot <setlist-index> <slot-index> --out <new-file>` captures a stored preset, while `fretwire dump-raw <new-file>` captures the active buffer. A setlist export is JSON, so supply its raw preset stream rather than the whole export. The helper configures FS8–FS11 as momentary switches. Each press targets its corresponding snapshot 1–4 and release has no action. It requires the target Command Center and all per-snapshot command rows to be empty, the four target switches to be unassigned, and the selected donor snapshot to contain the verified fully populated type-15 snapshot records and bindings. It derives switch labels from the target preset's first four snapshot names and preserves other parsed fields, including unknown fields.

The output path must not already exist. Keep the donor and output private; do not place device-authored streams in public source control. Review the candidate offline, then use a separately authorized bounded device session to stage it, compare the staged buffer, save, and verify saved readback. The helper is not an MCP overwrite permission and does not establish the safety of changing an existing preset. A trial on one Floor showed that a latching switch could toggle without selecting a snapshot. After making FS8 momentary, both observed presses selected its target. Ring indicators did not act as an exclusive active-snapshot display. When verifying a candidate, check the active snapshot after each press, including a repeat of the same switch. Check ring behavior separately.
