# Agent plugin packaging

This repository packages the existing Fretwire MCP server and one agent-neutral Helix Floor skill under `plugins/fretwire/`. Claude Code loads that directory's `.claude-plugin/plugin.json` and `.mcp.json`; Codex uses its portable `plugin.json` and `mcp.json`. The `.codex-plugin/plugin.json` remains a compatibility manifest for Codex clients using that layout. The repo-level marketplace files point to this isolated directory so marketplace installs do not include upstream captures or build files.

## Build the local executables

The manifests launch `fretwire-mcp` from the client process's `PATH`. The offline helper uses a
second binary, `fretwire-preset-helper`. Build both from this checkout until an MCP release includes
them and the guarded install tools.

From the repository root, use Rust 1.96 or newer and Cargo to install the two binaries:

```sh
cargo install --path crates/fretwire-mcp --bins --locked
command -v fretwire-mcp
command -v fretwire-preset-helper
fretwire-mcp --help
fretwire-preset-helper --help
```

Add Cargo's bin directory (normally `~/.cargo/bin`) to the `PATH` inherited by your agent client.

For live use, install the Fretwire CLI if needed, then import your own HX Edit reference data. Use
the installer with `7z` available, or point the import at its extracted `res` folder.

```sh
cargo install --path crates/fretwire-cli --locked
fretwire import-data /path/to/HX-Edit-installer-or-res
```

After loading the plugin, run `data_status` and confirm that HX reference data is imported before
connecting a Floor. See [the Fretwire reference data instructions](../README.md#the-reference-data)
for installer extraction, and [Linux USB setup](../README.md#talking-to-a-real-device) for normal
user permissions. Only one Fretwire GUI, CLI, or MCP process can own the USB interface at a time.
The offline snapshot helper needs only the raw preset files.

## Load locally

For a one-session Claude Code check, from this checkout run:

```sh
claude --plugin-dir ./plugins/fretwire
```

For Claude Code's repo-local marketplace, from this checkout run:

```sh
claude plugin marketplace add .
claude plugin install fretwire@fretwire-project
```

For Codex, add the repository as a local marketplace source and install the listed plugin:

```sh
codex plugin marketplace add .
codex plugin add fretwire@fretwire-project
```

Codex CLI also supports local MCP registration directly; `codex mcp add --help` shows the installed CLI syntax. A host that cannot launch a local stdio process or access its USB device cannot use this server. This is a limitation of the local MCP connection, not of the shared skill.

## Permission model

The plugin MCP command is read-only by default. The Fretwire server retains its existing offline inspection, catalog, and read tools. `find_empty_banks` and `plan_preset_install` are read-only; only `install_presets_verified` is hidden unless the operator explicitly adds `"args": ["--allow-install"]` to the server entry in the private plugin copy before loading it (`plugins/fretwire/mcp.json` for portable Codex, or `plugins/fretwire/.mcp.json` for Claude Code and legacy Codex). For marketplace-installed copies, update the package and refresh/reinstall it so the installed copy receives the opt-in. This does not add generic edit tools, `backup_export`, or arbitrary `preset_save`. To create source exports, use the Fretwire editor or run `fretwire export-setlist --bank <setlist-index> source.fretwire.json`; that export may navigate through the setlist if an in-place read is unavailable, discarding unsaved buffer edits. Confirm the buffer is saved and disconnect other Fretwire clients first.

Choose one MCP registration per client. Do not also register `fretwire-mcp` with `claude mcp add` or `codex mcp add` while the plugin's bundled server is enabled. Across clients, connect only one Fretwire process to the Floor at a time; disconnect after the device task so another authorized client or the editor can claim USB. The local marketplace's `policy.authentication` is required metadata in Codex's documented marketplace format; Fretwire's stdio server itself requests no credentials.

Plan in the server session that will apply the install. Enable `--allow-install` before starting that session. If you already planned in read-only mode, create a new plan after restarting. Check the connected Floor, placements, and source hashes against the authorization you have. Get approval for any part of the new plan that falls outside it.

The plan command is read-only. The install tool is persistent and requires both a current single-use plan and explicit user authorization for its exact placements. It rejects saved destinations and checks the current saved preset against the live buffer. It stages, compares, saves, and verifies readback, then stops at the first error. Cancellation is checked before staging and before saves; already-completed saves remain. The report includes verified `completed` placements, `failed_slot`, `error`, `original_restored`, and `audit_dir`. A failed slot may already hold a saved document. Before retrying, inspect it and the private audit under `$XDG_STATE_HOME/fretwire/mcp-runs/<plan-id>` or `~/.local/state/fretwire/mcp-runs/<plan-id>`. Use the plan ID to find the audit if the client lost the response. The pedal can retain partial writes after interruption or power loss. See [the guarded workflow](../plugins/fretwire/skills/helix-floor/references/preset-install.md).

Snapshot-stomp preparation is a separate, experimental offline workflow. It takes a private device-authored donor stream and raw target stream, writes a new output file only, and makes no device connection. Existing-preset staging and saving need separate authorization and verification. Use momentary snapshot commands and verify the active snapshot after repeated presses. Check ring indicators separately. See [the offline helper workflow](../plugins/fretwire/skills/helix-floor/references/snapshot-stomps.md).

The plugin contains no firmware procedure, private donor preset, model catalog, export, personal rig profile, or device audit data. Fretwire does not send firmware, bootloader, or DFU traffic.

## Client references

- [Claude Code plugin creation and marketplace guide](https://code.claude.com/docs/en/plugins/create)
- [Codex plugin packaging guide](https://developers.openai.com/plugins/build/plugins)
