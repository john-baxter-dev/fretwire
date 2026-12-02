# Fretwire agent plugin

This package brings Fretwire's existing MCP server and an agent-neutral Helix Floor skill to Claude Code and Codex. It builds on Fretwire's editor, CLI, and MCP work; it adds a read-only-by-default path for planning and verifying installs into empty Floor slots, plus experimental offline snapshot-stomp preparation.

## Install

The plugin starts `fretwire-mcp` from `PATH`. The offline helper also needs `fretwire-preset-helper`. For the guarded tools in this source version, build both from the Fretwire source checkout until a Fretwire release includes them:

```sh
cargo install --path crates/fretwire-mcp --bins --locked
command -v fretwire-mcp
command -v fretwire-preset-helper
fretwire-mcp --help
```

The help output should list `--allow-install`.

Use Rust 1.96 or newer and run the build from the Fretwire repository root. Add Cargo's bin
directory (normally `~/.cargo/bin`) to the `PATH` inherited by your client.

For live device access, set up [Linux USB permissions](https://github.com/john-baxter-dev/fretwire#talking-to-a-real-device)
and import your own HX Edit reference data. If the Fretwire CLI is missing, build it from the same
checkout. Point the import at your HX Edit installer if `7z` is available, or use its extracted
`res` folder.

```sh
cargo install --path crates/fretwire-cli --locked
fretwire import-data /path/to/HX-Edit-installer-or-res
```

After loading the plugin, check that `data_status` lists HX reference data before connecting.
The offline helper needs only the raw preset files.

### From the upstream marketplace

After the plugin is available on the repository's default branch:

```sh
# Claude Code
claude plugin marketplace add john-baxter-dev/fretwire
claude plugin install fretwire@fretwire-project

# Codex
codex plugin marketplace add john-baxter-dev/fretwire
codex plugin add fretwire@fretwire-project
```

### From a local checkout

Run these from the Fretwire repository root:

```sh
# Claude Code, one session
claude --plugin-dir ./plugins/fretwire

# Or add the repo marketplaces and install the plugin
claude plugin marketplace add .
claude plugin install fretwire@fretwire-project
codex plugin marketplace add .
codex plugin add fretwire@fretwire-project
```

## Read-only default and guarded install

The bundled MCP configuration launches `fretwire-mcp` without write flags. `find_empty_banks` and `plan_preset_install` are read-only. `install_presets_verified` is hidden unless the operator explicitly adds `"args": ["--allow-install"]` to the server entry in this private package copy before loading it:

- Codex portable package: `mcp.json`
- Claude Code and legacy Codex package: `.mcp.json`

For a marketplace-installed copy, update the package and refresh or reinstall it so the installed copy receives the change. Choose one MCP registration per client; do not also register `fretwire-mcp` separately while the plugin server is enabled. Connect only one Fretwire process to the Floor at a time, and disconnect when finished. `--allow-install` does not enable generic edit tools, navigation-based `backup_export`, or arbitrary `preset_save`.

Start the install-enabled server before creating a plan you intend to apply. After a restart or
reconnect, create a fresh plan and check that the connected Floor, placements, and source hashes are within the
operator’s authorized scope. Ask for approval if the new plan falls outside that scope.

Before writing, take a full-device backup with Fretwire (`fretwire backup-device <file>`) or HX Edit. Keep it private; it is not a valid install source because it includes non-preset data. Use a separate Fretwire setlist export from the editor or `fretwire export-setlist --bank <setlist-index> source.fretwire.json`. The export may navigate through presets and discard unsaved buffer edits. Preserve the buffer and disconnect other Fretwire clients before exporting. Reconnect and recheck the current preset afterward. Installation requires a current saved buffer, saved-document-empty target slots, review of the exact plan, explicit user authorization, staged comparison, saved flash readback, and inspection of the full result report. It is not atomic against power loss or physical pedal use.

The experimental snapshot-stomp helper uses a private device-authored donor and writes a new local candidate with momentary selection commands. Verify the active snapshot after each press. Ring indicators do not reliably identify the active snapshot.

## More detail

- [Helix Floor agent skill](skills/helix-floor/SKILL.md)
- [Guarded install workflow](skills/helix-floor/references/preset-install.md)
- [Offline snapshot-stomp workflow](skills/helix-floor/references/snapshot-stomps.md)
- [Fretwire agent plugin context](FRETWIRE_AGENT_PLUGIN_CONTEXT.md)
- [Fretwire project and Linux USB setup](https://github.com/john-baxter-dev/fretwire)
- [Claude Code plugin docs](https://code.claude.com/docs/en/plugins/create)
- [Codex plugin packaging docs](https://developers.openai.com/plugins/build/plugins)
