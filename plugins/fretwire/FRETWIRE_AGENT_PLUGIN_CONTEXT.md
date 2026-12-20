# Fretwire Agent Plugin

## What

A Claude Code and Codex package for Fretwire's existing Model Context Protocol (MCP) server. Both clients load the same Helix Floor skill. The default workflow inspects catalogs and presets without navigation, editing or saving. Optional instructions describe guarded installation and offline snapshot-stomp preparation only when the installed tools actually provide them.

---

## Who

The pedal operator owns the preset data, controls USB access and authorizes changes. The assistant discovers available capabilities, preserves current state and reports evidence. Contributors maintain the package alongside Fretwire's editor and MCP server; the package does not replace its USB implementation.

---

## Why

A shared skill gives both clients the same preservation and verification rules. Starting without write capabilities makes inspection possible before an operator decides to edit anything. Discovering optional tools explicitly prevents the assistant from assuming that package registration installed another executable or unlocked a write operation.

---

## Bounds

- The required executable is `fretwire-mcp`. Both packaged MCP configurations pass no capability flags. In this server version, navigation, editing, `backup_export` and saving are hidden by default.
- `backup_export` requires `--allow-writes` because its fallback can load presets and discard unsaved edits. `--allow-save` also enables edit operations. A capability flag is not authorization to change a user's presets.
- The package does not implement or install `find_empty_banks`, `plan_preset_install`, `install_presets_verified` or `fretwire-preset-helper`. Their optional workflows are available only when executable help and actual tool discovery confirm support. Missing tools mean stop that workflow, not substitute arbitrary writes.
- Firmware, bootloader and DFU operations are outside scope. Operators supply their own reference data and preset files. Keep private data outside the public package.

---

## Gotchas

- A marketplace install registers the package; it does not install Rust binaries, reference data or USB rules. The client may find an older server on `PATH`; inspect its help and tool list before claiming read-only exposure.
- One software process can own USB at a time, but front-panel controls can still change the device. Preserve unsaved edits before navigation or an export that can load presets. An occupied saved slot can be named “New Preset.”
- If optional installation tools are present, restarting or reconnecting invalidates their technical plan IDs. Re-plan and check the device, destinations and source hashes against existing authorization. Seek new approval only when that authority does not cover the new plan.
- A failed write can leave a partial result. Inspect actual device state and available audit evidence before proposing another action. Structural readback does not prove sound quality or physical footswitch operation; Stomp rings do not reliably identify the active snapshot.

---

## How

From the repository root, install the server with `cargo install --path crates/fretwire-mcp --bin fretwire-mcp --locked` using Rust 1.96 or newer. Make Cargo's bin directory available on the client's `PATH`. Register the checkout with `claude plugin marketplace add .` or `codex plugin marketplace add .`, then install `fretwire@fretwire-project` using that client's plugin command. The [package README](README.md) gives exact commands and a one-session Claude alternative.

For live use, configure normal user USB access and import the operator's HX Edit installer or extracted `res` folder with `fretwire import-data <path>`. Installer extraction requires `7z`. Check `data_status` and the actual tool list, connect only for an authorized device task, read the current preset without selecting another, then disconnect when finished.

For optional installation, first verify that server help lists `--allow-install` and its tools expose the planner. Enable the install capability and restart before creating the plan to apply; review its exact scope and inspect the full result report. For optional snapshot preparation, first check that `fretwire-preset-helper --help` lists `prepare-snapshot-stomps`; prepare only a local candidate. Neither optional workflow is required for normal inspection. Follow the separate [install](skills/helix-floor/references/preset-install.md) or [snapshot](skills/helix-floor/references/snapshot-stomps.md) reference only after its availability gate passes.

---

## Example

With no pedal attached, start the server with no flags, complete MCP initialization and request `tools/list`. `device_connect`, `preset_read`, `data_status` and `device_disconnect` are present; `backup_export`, `preset_goto` and `preset_save` are absent. A direct `backup_export` call is refused without connecting to USB. `data_status` still reports the locally available reference data. The smoke check repeats tool discovery with `--allow-writes` and `--allow-save` to verify their distinct exposure. No guarded installer or snapshot helper is needed for this example.

---

## Calibration

- Two marketplace catalogs point at the same `plugins/fretwire` directory and one shared skill. Each client should have one active registration for this server.
- Default startup passes zero capability flags. The baseline smoke check exercises three profiles: default, edit-enabled and save-enabled.
- Live Floor workflows use verified zero-based setlist and slot indices. A display bank contains four slots; a name alone cannot establish emptiness.
- Optional guarded workflows use the limits and schemas exposed by their actual implementation. Do not infer their availability or version from the plugin's `0.1.0` metadata.

---

## Interface

The process interface is `fretwire-mcp` over MCP stdio; stdout carries protocol messages and stderr carries logs. The package registers the process and skill, not a new MCP transport.

- `data_status()` reports locally imported reference data without requiring a pedal.
- `device_connect()` establishes the device session and reads current state; `preset_read()` inspects the current preset. These do not authorize navigation or writes.
- `device_disconnect()` releases the session so another client can connect.
- The optional workflow references define their inputs and reports, but callers must first discover those tools. If a command or tool is unavailable, report that specific missing capability and retain the user's device state.

---

## Acceptance

- Both marketplace catalogs resolve the nested package; either client discovers the same skill and launches the required server without write flags.
- The standalone smoke example passes without USB and without either optional feature. Default `backup_export` calls are refused; edit/save tool lists reflect their flags.
- The skill detects missing optional capabilities and stops those workflows without substituting an overwrite operation. Inspection still works.
- Documentation distinguishes installed software, explicit operator authority, structural tests, hardware readback and physical behavior. No private presets, proprietary catalogs or device dumps ship in the package.

---

## Scope

This capsule covers client registration, the shared inspection workflow and availability boundaries for optional instructions. Fretwire's USB protocol, preset format, guarded installer and snapshot helper have their own implementation and validation requirements.

---

**Format:** https://contextcapsules.com/v2/CONTEXT_CAPSULES.md

**Sensitivity:** Public

**Status:** Draft

**Owner:** Dominic (contributor)

**Updated:** 03 Dec 2026

**References:** None

**Lineage:**

- **02 Dec 2026.** Created for a combined MCP and agent-package proposal.
- **03 Dec 2026.** Separated the standalone package from optional installer and snapshot capabilities; added discovery and unavailable-tool behavior.
