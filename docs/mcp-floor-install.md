# Guarded Helix Floor installation over MCP

Fretwire's MCP server can find empty banks and plan preset installs on a Helix Floor without
navigating or writing to the pedal. The default server exposes these read-only tools. An operator
can separately enable verified installation into slots with no stored document.

## Prepare the device and server

Use the [MCP server setup](../README.md#ai-assistants-the-mcp-server) and
[USB permissions](../README.md#talking-to-a-real-device) instructions. For live use, import your
own [HX Edit reference data](../README.md#the-reference-data). Run `data_status` and
`device_status` to confirm the catalog and pedal are available.

Preserve the active edit buffer before navigating. Disconnect other editors and clients so one
USB session owns the pedal. Before writing, take a full device backup with
`fretwire backup-device <file>` or the editor's backup feature. Use a separate device-read preset
export as the source. The editor's setlist export and
`fretwire export-setlist --bank <setlist-index> <file>` produce that format. An export can navigate
if an in-place read is unavailable and can discard unsaved edits.

Use the default server for a read-only preview. To apply a plan, add `--allow-install` to the
MCP server arguments and start that session before connecting and planning. This flag leaves
generic edit tools and arbitrary `preset_save` behind their existing flags.

## Plan and verify an install

1. Call `device_connect`, `setlists`, and `preset_read` to inspect the Floor without changing
   presets. The current preset needs a stored document, a matching live buffer, and a known
   active snapshot.
2. Use `find_empty_banks` with `setlist`, `bank_count`, and optionally `start_bank`. A four-slot
   bank is empty only if every slot returns no stored document. A saved preset named “New
   Preset” still occupies its slot.
3. Call `plan_preset_install` with the local `source_path`, `source_setlist`, `source_indices`,
   `target_setlist`, and `target_start_bank`. Setlist indices are 0–7, preset indices are 0–127
   and display banks are 1–32. Select one to four groups of four source presets in placement
   order. The source indices need not be contiguous. The destination starts on a bank boundary.
   The response includes destinations, source names, and hashes.
4. Show the exact placements and confirm that the user's authorization covers the connected
   Floor, source contents, and destinations. The plan lasts ten minutes, can be used once, and
   is invalidated by connecting, disconnecting, or restarting the server. Rebuild an invalid
   plan and ask for approval only if the existing authorization does not cover the new plan.
5. Keep the pedal idle. Call `install_presets_verified` with the approved `plan_id` and
   `confirm: true`. The installer checks the current buffer and destination, then compares the
   staged document before saving. It reads each saved document and name back before proceeding.

Inspect the result's `completed`, `failed_slot`, `error`, `original_restored`, and `audit_dir`.
The installer stops at the first failure. If a save is acknowledged during cancellation, it
finishes checking readback before stopping. A save error may leave the slot written but
unverified. Check the saved state and audit before making a new plan.

The audit is under `$XDG_STATE_HOME/fretwire/mcp-runs/<plan-id>` or
`~/.local/state/fretwire/mcp-runs/<plan-id>` and can contain private preset data. Use the plan ID
to locate it if the client lost the result. Disconnect when finished.

This workflow targets Helix Floor. It verifies stored preset content and names. See
[Hardware Safety](safety.md) for the limits around interruption, power loss, and the pedal's
physical controls.
