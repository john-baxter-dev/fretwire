# Offline Floor snapshot-switch helper

`fretwire-preset-helper` prepares and compares Helix Floor preset streams from local files. It
does not connect to USB or write to a pedal. The target, donor and candidate remain user-owned
files; fretwire does not ship Line 6 preset data.

The snapshot preparation command needs:

- A raw, reassembled Helix Floor/P21 target preset stream.
- A private, device-authored Helix Floor/P21 donor stream. The selected donor snapshot must
  contain the complete FS8–FS11 snapshot-command records and switch bindings.
- A new output path. The helper refuses to replace an existing file.

Capture a stored raw preset with `fretwire read-slot <setlist-index> <slot-index> --out <file>`.
This requires a connected Floor and the usual [USB setup](../README.md#talking-to-a-real-device).
The offline helper runs on the files without connecting.

Build and run the helper from a source checkout:

```sh
cargo run -p fretwire-mcp --bin fretwire-preset-helper -- prepare-snapshot-stomps \
  --target target.bin --donor private-donor.bin --donor-snapshot 4 --output candidate.bin
```

The donor snapshot is numbered 1–8. The helper accepts only an unassigned FS8–FS11 layout and
empty per-snapshot command slots in the target. It prepares momentary press commands for snapshots
1–4, with no release action, and takes the labels from the target's first four snapshot names.
Malformed Floor write tables, occupied controls, existing commands, duplicate donor records and
unsupported switch shapes are rejected.

Other offline commands validate every preset in a local Fretwire export and compare two raw
preset streams:

```sh
cargo run -p fretwire-mcp --bin fretwire-preset-helper -- validate-export export.json
cargo run -p fretwire-mcp --bin fretwire-preset-helper -- compare expected.bin actual.bin
```

Releases that include the helper ship it beside `fretwire-mcp` in the Linux MCP static archive.
For an older release, use the source build above.

Candidate preparation is checked against archived preset data. Separately, on one Helix Floor,
repeated momentary presses selected the expected snapshots in a device trial of a manual repair;
that trial did not apply a candidate produced by this helper. Check the active snapshot and ring
behavior independently after staging and verifying a candidate on a device. The ring indication
did not reliably show which snapshot was active in that separate trial.
