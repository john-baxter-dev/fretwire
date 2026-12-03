---
name: helix-floor
description: Inspect a Helix Floor with Fretwire, preserve preset state, and discover optional guarded-install or offline snapshot tools before using them. Not for firmware updates.
---

# Helix Floor with Fretwire

Use Fretwire's existing MCP server. This shared skill works in Claude Code and Codex and grants no device-write authority.

## Inspect before changing anything

1. Check `fretwire-mcp --version`, `fretwire-mcp --help` and the actual MCP tool list. The package passes no capability flags. Verify that navigation, editing, `backup_export` and saving are absent from the default session; if they are exposed, disclose the mismatch and use the server built from this package's checkout before claiming a read-only session.
2. Call `data_status`. Live use requires the operator's own imported HX reference data and normal user USB permissions. Do not invent model IDs or parameter orders. Read the [installation instructions](../../README.md) if setup is missing.
3. For an authorized device task, use `device_connect`, inspect setlists and `preset_read`, then `device_disconnect` when finished. Do not navigate away from the active preset while inspecting it. A USB claim excludes other software, not physical footswitches or front-panel changes.
4. Distinguish displayed names, saved documents and the current edit buffer. A preset named “New Preset” is not proof of emptiness. Preserve unsaved edits before any navigation or export that can load presets. Report which operations were read-only, which wrote data, and which were verified by readback or physical use.

## Discover optional workflows

The following tools are not supplied by this package. Their absence does not prevent inspection.

- **Guarded installation:** only follow [the install workflow](references/preset-install.md) if server help supports `--allow-install` and the actual tools include `find_empty_banks` and `plan_preset_install`. For an authorized installation, enable the capability and start the server before creating the plan. Apply only if `install_presets_verified` is exposed. If any capability is absent, stop this workflow; do not approximate it with generic overwrite tools.
- **Snapshot stomps:** only follow [the snapshot workflow](references/snapshot-stomps.md) if the available `fretwire-preset-helper --help` lists `prepare-snapshot-stomps`. Treat every output as an offline candidate until staging, saved readback and repeated physical presses verify it. Rings do not reliably identify the active snapshot.

A technical plan ID does not constitute user authorization. After a restart or reconnect, create a fresh plan and compare its connected device, destinations and source hashes with existing scoped authority. Ask again only for uncovered scope. Do not silently widen persistent MCP permissions.

## Boundaries

Firmware, bootloader and DFU operations are outside scope. Never publish private presets, donor streams, reference catalogs or device audits. After a timeout or mismatch, inspect the actual state before proposing another operation; do not retry writes blindly. Readback is evidence of stored structure, not sound quality or physical switch behavior.
