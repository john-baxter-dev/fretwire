# Agent plugin packaging

Fretwire's existing MCP server is packaged with one agent-neutral Helix Floor skill under `plugins/fretwire/`. The root Claude and Codex marketplace catalogs point at that directory. Claude loads `.claude-plugin/plugin.json` and `.mcp.json`; portable Codex loads `plugin.json` and `mcp.json`. `.codex-plugin/plugin.json` supports clients using the compatibility layout.

See the [package README](../plugins/fretwire/README.md) for binary installation, reference-data prerequisites, local loading, marketplace commands and USB ownership. Installing a marketplace entry does not install binaries or grant write authority.

## Standalone behavior

The package requires only the existing `fretwire-mcp` executable. It passes zero capability flags. The included server correction moves `backup_export` behind `--allow-writes`, because an export can navigate and discard unsaved edits. Generic editing and saving remain separate opt-ins. An older server on `PATH` may have different tool exposure; the skill checks the actual tool list.

Optional instructions for guarded installation and snapshot preparation are capability-gated. They are only usable with server/helper builds that provide those operations. The marketplace does not install them or claim they are present. Without them the assistant can still inspect catalogs and a connected Floor, preserve its current state, and report its findings. It must not replace a missing guarded installer with arbitrary preset saves.

## Verify without hardware

```sh
cargo build --locked -p fretwire-mcp --bin fretwire-mcp
python3 tools/smoke-mcp-readonly.py target/debug/fretwire-mcp
```

The smoke check initializes the stdio server, lists tools under default, `--allow-writes` and `--allow-save`, verifies that a default call to `backup_export` is refused, and calls offline `data_status`. It never connects to USB. Validate the package and both catalogs with the client validators before publishing changes. Manifest loading and tool discovery do not prove live USB behavior or physical audio results.

The package contains no firmware procedure, proprietary model catalogs, donor streams, personal rig notes or device audit data. Keep those outside source control.
