---
name: helix-floor
description: Inspect, plan, install, and verify Helix Floor presets using Fretwire. Use for Floor device workflows and offline snapshot-stomp preparation; do not use for firmware updates.
---

# Helix Floor with Fretwire

Use Fretwire's existing MCP server and Rust/editor foundations. The plugin adds a guarded preset-install path and offline snapshot-stomp preparation; it does not add a generic overwrite tool.

## Start with the available tools

- Check `fretwire-mcp --version`, `fretwire-mcp --help`, and `fretwire-preset-helper --help` when shell access is available. Record the versions used.
- Use `data_status` to check for the HX reference data required for live use. If missing, ask the operator to import their HX Edit installer or extracted `res` folder with `fretwire import-data <path>`. Use the offline helper with raw files directly.
- For a device task, connect with `device_connect`, then inspect setlists and the active preset with `preset_read`. Do not select or navigate away from the active preset. Ask the user to make the Floor idle during an install; a USB claim excludes other software, not footswitch or front-panel use.
- Only connect to a Helix Floor for the guarded install workflow. Existing Fretwire read-only tools for other supported HX family devices remain part of the upstream server, but this Floor workflow makes no new device-support claims.

## Install into empty Floor slots

Follow [the guarded install workflow](references/preset-install.md). In short: inspect the device and its current buffer, find banks with no saved documents, plan from a local Fretwire hardware export, show the exact placements for review, and install only after the user authorizes those locations. Then inspect the complete report and verify saved readback. A plan or `confirm=true` alone is not user authorization.

The bundled MCP configuration launches `fretwire-mcp` in its default read-only mode. It includes the empty-bank finder and plan tool; applying a plan is hidden unless an operator explicitly adds `--allow-install` to the server arguments. Enable it and start the server before creating an install plan. After a restart or reconnect, create a fresh plan and verify that the operator’s authorization still covers the connected Floor, placements, and source hashes. Generic edit, navigation-based backup export, and arbitrary save tools remain disabled. Use a local export produced by Fretwire's editor or CLI; `backup_export` is unavailable in read-only mode because it requires `--allow-writes`.

## Experimental snapshot-stomp preparation

Read [the snapshot-stomp reference](references/snapshot-stomps.md) before using `fretwire-preset-helper prepare-snapshot-stomps`. It operates on local raw preset streams only. Keep the device-authored donor private, inspect the prepared diff, then follow a separately authorized staging, save, and readback process. The helper works on files. Treat its output as a candidate until direct footswitch presses confirm selection, including repeat presses. Check ring behavior separately from the active snapshot.

## Boundaries

- Firmware, flash firmware, bootloader, and DFU operations are outside Fretwire's scope.
- Do not infer an empty destination from its displayed name. A saved blank document is occupied.
- Do not retry a failed install automatically or continue after a mismatch. Inspect the report and device state first.
- Do not commit exports, donor streams, personal rig notes, audit files, or other private device data.
- Do not claim sound quality or physical footswitch behavior was verified by structural or saved-readback checks.
