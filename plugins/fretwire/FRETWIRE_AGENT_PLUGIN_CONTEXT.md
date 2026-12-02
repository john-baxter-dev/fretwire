# Fretwire Agent Plugin

## What

A local Claude Code and Codex package for Fretwire's Model Context Protocol (MCP) server. Both clients share one skill for inspecting a Helix Floor, reviewing a proposed install into unused slots, and verifying the saved result. The package also documents an experimental offline helper for preparing footswitch assignments that recall snapshots, the settings saved within a preset.

---

## Who

The pedal operator controls the USB connection, enables capabilities, and authorizes exact destinations. The assistant inspects, proposes placements, and reports what it can verify. The plugin contributor maintains the shared workflow alongside Fretwire's existing editor and MCP server.

---

## Why

Fretwire already handles the pedal's USB session and preset data. The plugin gives an assistant a narrower path from inspection to a verified save. It keeps the operator in control of the destination and gives them a record to inspect after an interrupted install.

---

## Bounds

- **Read-only startup.** The packaged server supports inspection, empty-bank discovery, and planning. The operator enables Floor-only installation with `--allow-install`. Generic edits and arbitrary saves use Fretwire's separate `--allow-writes` and `--allow-save` options.
- **Empty slots only.** The guarded path accepts complete four-slot banks on Helix Floor. Every destination must have no stored document. A saved blank preset occupies its slot. The edit buffer is the working copy currently loaded on the pedal and can contain unsaved changes.
- **Offline preparation.** The helper prepares a new file that assigns momentary FS8–FS11 switches to snapshots 1–4 on press, with no release action. It reads raw preset streams, the binary documents used by Fretwire, rather than JSON setlist exports. Staging or saving an existing preset requires separate authorization and verification.
- **Local preset operations.** Firmware updates belong to the device vendor’s updater. This workflow manages presets. Operators supply their own preset data and any locally imported Line 6 reference data.

---

## Gotchas

- **Physical controls can change the buffer.** USB ownership excludes a second application. Keep the pedal idle during an install and preserve any unsaved edits before navigation.
- **Plans expire.** Plan IDs are single-use and scoped to the running session. Connecting, disconnecting, or restarting invalidates them. Show the placements and obtain user approval even when the plan is current.
- **An interrupted run can be partial.** A completed save remains on the device. After an error or cancellation, inspect saved slots and the audit before proposing another write.
- **Readback has a specific scope.** Structural comparison checks the preset content, including signal routing and all eight snapshots. The focused block and active snapshot are transient selection data. It cannot confirm audio or physical switch response. A latching switch can toggle without selecting its snapshot. Check the active snapshot after each press, including repeated presses. Ring indicators do not reliably identify the active snapshot.

---

## How

From the repository root, run `cargo install --path crates/fretwire-mcp --bins --locked` with
Rust 1.96 or newer. The client needs the installed binaries on its `PATH`. Add the checkout with
`claude plugin marketplace add .` or `codex plugin marketplace add .`. Install with
`claude plugin install fretwire@fretwire-project` or `codex plugin add fretwire@fretwire-project`.

For live use, configure normal user USB access and import your HX Edit installer or extracted
`res` folder with `fretwire import-data <path>`. Importing from an installer requires `7z`. Build the CLI with
`cargo install --path crates/fretwire-cli --locked` if needed. Confirm that `data_status` lists HX
reference data and use `device_status` to check discovery before claiming the pedal.

Before writing, preserve the current buffer and take a full device backup with
`fretwire backup-device <file>` or the editor. Separately obtain a device-read preset-only
export with `fretwire export-setlist --bank <setlist-index> <file>`. Run one USB client at a time.
For an install, enable `--allow-install` in the private package's `mcp.json` (portable Codex)
or `.mcp.json` (Claude Code and legacy Codex), then start a fresh server session. Connect, find
an empty bank, and plan from the export in that session. Show the placements to the operator for
approval before applying. After any restart or reconnect, create a new plan and verify the
connected Floor, placements, and source hashes against the approved scope. Ask for approval
when the existing authorization does not cover the new plan. Read the report before disconnecting. See [installation and client setup](README.md).

---

## Example

The synthetic installer test starts on setlist index 2, slot 1, with snapshot index 2 active. It plans four presets into display bank 8, slots 28–31. All four are saved and read back, `completed` has four entries, and `original_restored` is true. The cancellation test stops after one verified save and leaves the next three destinations untouched.

---

## Calibration

- Marketplace launch passes zero capability flags. Search starts at display bank 1 when omitted.
- One bank holds four slots. One plan can cover up to four consecutive aligned banks. Its lifetime is 600 seconds.
- Setlist indices are 0–7, slot indices 0–127 and display banks 1–32. The planner reads at most
  20 MiB and requires unique printable ASCII preset names of 1–15 characters in each plan.
- Donor snapshots are numbered 1–8. The helper requires a fully populated source scene and
  derives switch labels from the first four target snapshots.

---

## Interface

- `find_empty_banks(setlist, bank_count, start_bank?)` returns display bank numbers.
- `plan_preset_install(source_path, source_setlist, source_indices, target_setlist, target_start_bank)` returns a `plan_id`, expiration, and placements with source names, destinations and SHA-256 hashes.
- `install_presets_verified(plan_id, confirm=true)` reports verified `completed` placements,
  `failed_slot`, `error`, `original_restored` and `audit_dir`. A failed slot might already be
  saved. If the client lost the response, inspect the device and the private audit at
  `$XDG_STATE_HOME/fretwire/mcp-runs/<plan-id>` or `~/.local/state/fretwire/mcp-runs/<plan-id>`
  before proposing a new plan. The audit records the original buffers, events, and any saved
  readbacks it captured.
- `fretwire-preset-helper prepare-snapshot-stomps --target <raw> --donor <raw> --donor-snapshot <1–8> --output <new-file>` writes a raw preset stream and requires an unused output path.

---

## Acceptance

- Either marketplace loads one shared skill and starts the server with read-only capabilities. The install call appears after explicit opt-in.
- The reviewable plan shows exactly four placements for one empty bank. An occupied destination or changed starting buffer stops installation before staging.
- A successful run returns a verified placement for every requested slot, no error, and a restored original selection. A cancelled or mismatched run stops before the next save and records partial progress.
- The offline helper creates a new candidate whose four switch assignments can be checked against the requested snapshot mapping.

---

## Scope

This capsule covers the agent package and its guarded Floor workflow. Fretwire's editor, catalog import, preset format and other device support have their own documentation.

---

**Format:** https://contextcapsules.com/v2/CONTEXT_CAPSULES.md

**Sensitivity:** Public

**Status:** Draft

**Owner:** Dominic (contributor)

**Updated:** 02 Dec 2026

**References:** None

**Lineage:**

- **02 Dec 2026.** Created from the proposed Fretwire MCP changes, marketplace configuration and synthetic installer tests.
