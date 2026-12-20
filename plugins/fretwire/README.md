# Fretwire agent plugin

This package connects Fretwire's existing MCP server to Claude Code and Codex with one shared Helix Floor skill. It builds on Fretwire's editor, CLI and USB work. The default workflow inspects the device and preset data without editing or saving presets.

## Install the server

The client must be able to find `fretwire-mcp` on its `PATH`. From the Fretwire repository root, using Rust 1.96 or newer:

```sh
cargo install --path crates/fretwire-mcp --bin fretwire-mcp --locked
command -v fretwire-mcp
fretwire-mcp --help
```

Add Cargo's bin directory (normally `~/.cargo/bin`) to the environment inherited by your client. Marketplace installation registers the package; it does not install the Rust binary or USB rules.

For live use, configure [Linux USB permissions](https://github.com/john-baxter-dev/fretwire#talking-to-a-real-device) and import your own HX Edit reference data. Install the CLI if needed:

```sh
cargo install --path crates/fretwire-cli --locked
fretwire import-data /path/to/HX-Edit-installer-or-res
```

Installer extraction requires `7z`; an extracted `res` folder also works. Check `data_status` after loading the plugin. Only one GUI, CLI or MCP process can own the pedal's USB interface at a time.

## Load the package

After the package is available on the repository's default branch:

```sh
claude plugin marketplace add john-baxter-dev/fretwire
claude plugin install fretwire@fretwire-project
codex plugin marketplace add john-baxter-dev/fretwire
codex plugin add fretwire@fretwire-project
```

For a local checkout, run from the repository root:

```sh
claude --plugin-dir ./plugins/fretwire
```

Or register the local marketplace and install it:

```sh
claude plugin marketplace add .
claude plugin install fretwire@fretwire-project
codex plugin marketplace add .
codex plugin add fretwire@fretwire-project
```

Choose one MCP registration per client. Do not also register the same server separately while the plugin server is enabled.

## Capabilities and authorization

The bundled `mcp.json` (portable Codex) and `.mcp.json` (Claude Code and legacy Codex) pass no capability flags. The server in this checkout hides navigation, editing, `backup_export`, and arbitrary saving by default. `backup_export` requires `--allow-writes` because its fallback can load presets and discard unsaved edits. Use the server built from this checkout: an older executable may expose a different default tool list.

Inspect the actual tools and executable help before using any workflow. Capability flags enable software operations; they do not grant authority to change the user's presets. Preserve unsaved edits before navigation or a backup/export that can load presets. Keep backups and device data private.

The package also includes instructions for two **optional capabilities**, which are not implemented or installed by this package:

- Guarded empty-bank installation requires a server whose help lists `--allow-install` and whose tools expose `find_empty_banks` and `plan_preset_install`. Enable installation and restart before generating the plan to apply. Missing capabilities mean stop that workflow; never substitute arbitrary save calls. See [the guarded workflow](skills/helix-floor/references/preset-install.md).
- Snapshot-stomp preparation requires a separately available `fretwire-preset-helper` whose help lists `prepare-snapshot-stomps`. It is an offline candidate generator, not permission to write the device. See [the experimental helper workflow](skills/helix-floor/references/snapshot-stomps.md).

An operator can use the normal inspection workflow with neither optional capability installed. The skills must check availability rather than infer it from the marketplace version. Firmware updates are outside scope.

## More detail

- [Shared Helix Floor skill](skills/helix-floor/SKILL.md)
- [Plugin context capsule](FRETWIRE_AGENT_PLUGIN_CONTEXT.md)
- [Claude Code plugin documentation](https://code.claude.com/docs/en/plugins/create)
- [Codex plugin documentation](https://developers.openai.com/plugins/build/plugins)
