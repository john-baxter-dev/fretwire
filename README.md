# fretwire

An independent, from-scratch **Linux editor for Line 6's HX family** — Helix Floor, LT and Rack,
HX Stomp and HX Stomp XL, HX Effects, and the POD Go — written in Rust. How far each one is
proven on real hardware is in [Devices](#devices).

**[fretwire.org](https://fretwire.org)** — screenshots, supported devices, and the FAQ.

fretwire talks to the pedal over its `MI_00` USB control interface (vendor id `0x0E41`, one product
id per device). The wire protocol was recovered by **observing USB traffic to and from the
device**; the model, preset, and control **data is not included** — fretwire reads it at runtime
from a copy you import from your own HX Edit (or POD Go Edit) installation (see
[The reference data](#the-reference-data)).

![The fretwire editor connected to an HX Stomp: preset list, signal chain, and the parameter panel for the selected block](docs/screenshots/editor.png)

> ⚠️ **No warranty. Use at your own risk — see [Disclaimer](#disclaimer).** Firmware/flash/DFU
> operations are deliberately out of scope and never transmitted (`docs/safety.md`).

## Layout

| path | what |
|------|------|
| `crates/fretwire-data`     | parsers for the shipped JSON (`*.models`, catalog, controls, `.hlx` presets) |
| `crates/fretwire-protocol` | `MI_00` wire message types + codec |
| `crates/fretwire-usb`      | USB transport via `nusb` |
| `crates/fretwire-core`     | device session API |
| `crates/fretwire-commands` | transport-neutral editor command layer (shared by the GUI and serve mode) |
| `crates/fretwire-cli`      | `fretwire` command-line driver |
| `crates/fretwire-tauri`    | the graphical editor — Tauri (WebKitGTK) + Svelte |
| `crates/fretwire-serve`    | the same editor served over HTTP, for headless machines |
| `crates/fretwire-mcp`      | an MCP server: a curated tool surface for AI assistants |
| `captures/`                | per-capture action notes + small preset-stream fixtures used by the tests |
| `docs/`, `ROADMAP.md`      | protocol notes, preset format, safety, and the plan |

## Install

Grab a package from [Releases](https://github.com/john-baxter-dev/fretwire/releases) (linked from
[fretwire.org](https://fretwire.org)) — no toolchain, no build:

| distro | file |
|--------|------|
| Debian, Ubuntu, Kubuntu, Mint | `fretwire_<version>_amd64.deb` — `sudo apt install ./fretwire_*.deb` |
| Fedora, openSUSE              | `fretwire-<version>.x86_64.rpm` — `sudo dnf install ./fretwire-*.rpm` |
| Arch, CachyOS, EndeavourOS    | `fretwire-<version>-1-x86_64.pkg.tar.zst` — `sudo pacman -U ./fretwire-*.pkg.tar.zst` (built by `makepkg` from `packaging/PKGBUILD`; an AUR listing will follow when registration reopens) |
| anything else                 | `fretwire-<version>_amd64.AppImage` — `chmod +x`, run it |

The `.deb`, `.rpm` and Arch package pull in WebKitGTK themselves, install the **udev rule** for you, and ship both
the GUI (`fretwire-gui`) and the CLI (`fretwire`). **Unplug and replug the pedal after installing** —
that's when the new udev rule takes effect.

The AppImage can't install a udev rule (nothing outside the bundle can be written), so run
`fretwire install-udev`, or copy `packaging/70-hxstomp.rules` into `/etc/udev/rules.d/` by hand.

Then launch it. On first run the app asks for your HX Edit installer or `res` folder so it can
[import the model data](#the-reference-data) — that step is what turns numeric parameter indices
into real model and parameter names.

![The first-run screen, offering to import the model data from an HX Edit installer or an extracted folder](docs/screenshots/first-run.png)

Want to see the interface before installing anything? The whole UI runs in a browser against a
[mock device](#no-hardware-no-rust) — no pedal, no Rust, no packages.

### Updates

fretwire never updates itself — your package manager (or a fresh download) does that. What it
can do, **if you say yes**, is look once a day for a newer release and show a small
"v0.5.0 available" badge in the header, linking to the release page with the right instruction
for how you installed it (a `.deb`/`.rpm`, the AppImage, `cargo install`, or a checkout).

The check is one `HEAD` request to `github.com` for the latest release tag; nothing about you or
your rig goes with it, and a failed or offline check is silent. It is opt-in: the first-run screen
asks, an existing install asks once in the editor, and the answer lives in the About dialog (click
the version in the header) or in `~/.local/share/fretwire/update-check.json`. Set
`FRETWIRE_NO_UPDATE_CHECK=1` to pin it off regardless. `fretwire check-update` runs the same check
from the terminal (`--auto on|off` sets the daily preference — handy on a headless
[serve-mode](docs/serve-mode.md) box, where the check runs on the daemon).

## Build from source

Needs **Rust 1.96 or newer** (`rustup update` if your distro's toolchain is older).

```
cargo build
cargo test
cargo run -p fretwire-cli -- detect                 # is an HX Stomp connected?
cargo run -p fretwire-cli -- show-preset <stream>   # decode a preset stream (needs imported data)
```

The CLI binary is `fretwire`. `show-preset` takes a reassembled preset MessagePack stream and prints
its blocks with resolved model ids, device param order (Mono/Stereo), and current values — offline,
meaning no pedal. It still resolves those names against the [reference data](#the-reference-data),
so on a fresh checkout it errors out until you import that; `tree` prints the same stream's raw
structure with no reference data at all.

`cargo build` deliberately skips the GUI, so it needs no system libraries beyond a Rust toolchain.

### The graphical editor

`fretwire-tauri` is the editor: a WebKitGTK window over a Svelte frontend, on the same
`fretwire-core` session the CLI uses. It's **not** part of `cargo build` — it needs system libraries
and a built frontend, so you opt into it.

**1. System libraries.** Only needed to *compile* the GUI — installing a package instead pulls in the
runtime libraries automatically:

```
# Debian / Ubuntu / Kubuntu
sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev
# Arch (headers ship in the main package; you may have these already)
sudo pacman -S base-devel webkit2gtk-4.1
# Fedora
sudo dnf install gcc gcc-c++ make pkgconf-pkg-config webkit2gtk4.1-devel
```

Plus **Node 20+** for the frontend build.

**2. Build the frontend.** The Rust crate embeds `crates/fretwire-tauri/dist/` at compile time, and
that directory is a build artifact — it isn't in git. Build it first, or the build stops and tells
you to:

```
cd crates/fretwire-tauri/ui
npm install
npm run build          # → ../dist
```

Re-run `npm run build` after any frontend change; the Rust side won't pick it up otherwise. A
`cargo build` that skips this silently serves the *previous* UI, which is how a contributor came to
test a fix that wasn't in the binary (issue #13) — the build script now warns when `ui/src` is newer
than `dist`, but it can't rebuild it for you.

**3. Run it.**

```
cargo run -p fretwire-tauri --release
```

To work on the UI with hot reload instead, run `npm run tauri:dev` from `crates/fretwire-tauri/ui`,
which starts the dev server and the app together.

Connect, browse presets, edit blocks and parameters, drag blocks around the routing grid, manage
snapshots, save, back up and restore. It live-follows the hardware, so footswitch and panel changes
show up in the window. (The app forces WebKitGTK's non-dmabuf compositing path on Linux by default —
some GPU/compositor combinations hit a fatal Wayland protocol error otherwise. Set
`WEBKIT_DISABLE_DMABUF_RENDERER` yourself to override.)

**Packaging it.** `crates/fretwire-tauri && cargo build --release -p fretwire-cli && tauri build`
produces the `.deb`/`.rpm`/AppImage (the CLI build comes first because the packages bundle it). CI
does exactly this on a tag — see `.github/workflows/release.yml`.

### Import an HX Stomp `.hlx` preset

With an HX Stomp connected, open the preset list menu and choose **Import .hlx preset…**.
Choose a single HX Stomp preset exported by HX Edit, review the conversion report, acknowledge
its limitations, and choose a destination slot. **Import to selected slot** overwrites and saves
that slot on the pedal. Choosing a file and viewing the report makes no device writes; Cancel
leaves the pedal unchanged. Import discards unsaved edits when it switches to the destination.

This is a partial conversion through the existing backup tone converter. It carries supported
blocks, parameters, topology, snapshots, bypass bindings and supported controller assignments.
Undecoded fields, including Stomp input/output routing and some snapshot state, come from the
**preset loaded at preview time**, which serves as the donor through confirmation. Review the
report before saving. IR audio is not imported, and MIDI
controller assignments and other unsupported sections are reported. Floor, LT, Rack, Stomp XL,
HX Effects and POD Go files are refused rather than adapted to a Stomp. Unknown models and
missing effect parameters are refused; use reference data matching the file's HX Edit version.
The initial import supports serial `A` and parallel `SABJ` topology. Both split and join nodes
must be present with complete parameters; incomplete routing is refused before writing.
The editor verifies the converted edit buffer before recalling the selected scene and saving.
If the pedal needs to switch snapshots, the recalled scene can replace live values in the file.

For an offline conversion, supply a raw preset stream previously read from your Stomp:

```
fretwire hlx-convert preset.hlx --donor stomp-donor.bin --out imported.json
fretwire backup-show imported.json
```

The command writes a single-preset fretwire export and prints omissions to stderr. It performs
no USB I/O. Restore the export through the existing restore workflow only after reviewing the
report. Direct import was checked on an HX Stomp (owner-reported firmware 3.80): an amp,
amp+cab, snapshot bypass and parameter recall, custom footswitch label/colour, and active
snapshot selection survived save/reload. Audio equivalence and other hardware remain unverified.

### No hardware, no Rust

The frontend runs standalone in a browser against an in-memory **mock device** — no pedal, no Rust
toolchain, no Tauri, no system libraries:

```
cd crates/fretwire-tauri/ui
npm install
npm run dev            # → http://localhost:5173
```

When it can't find a Tauri runtime it routes every backend call to the mock, which implements the
full command surface: a setlist, the model catalog, split routing, and simulated live pushes from
the hardware. `fretwireMock.needsData()` then reload shows the first-run import screen.
See `crates/fretwire-tauri/ui/README.md`.

### Headless: serve mode

For a machine with no display — a Raspberry Pi with the pedal plugged in — `fretwire-serve` runs
the same editor as a small HTTP daemon and you open it in a browser instead of a window. It shares
the built frontend with the GUI, so build that first:

```
cd crates/fretwire-tauri/ui && npm install && npm run build && cd ../../..
cargo run -p fretwire-serve            # → http://127.0.0.1:8317/
```

A release build embeds the frontend, so the deliverable is one static binary to copy over — and
[Releases](https://github.com/john-baxter-dev/fretwire/releases) ship it prebuilt as
`fretwire-serve-<arch>-linux-musl.tar.gz`, x86-64 and arm64, alongside the CLI and the MCP server
(`fretwire-mcp-<arch>-linux-musl.tar.gz`). Static, so they run on a Pi OS or any other distro as is.

**It binds loopback by default** — this is write access to your rig. The zero-setup way in from
another machine is a tunnel: `ssh -L 8317:127.0.0.1:8317 <host>`, then open
`http://127.0.0.1:8317/` locally. To bind wider (`--bind 0.0.0.0:8317`) the daemon requires a
token: it generates one on first use, keeps it in `~/.local/share/fretwire/serve-token`, and
prints the link to open — `http://<host>:8317/#token=…`. The link is the credential; the page
remembers it, so you paste it once per browser. Traffic is plain HTTP, so do this on a network you
trust (home Wi-Fi); elsewhere use the tunnel, a VPN such as Tailscale or WireGuard, or a TLS proxy
in front. `--token` / `FRETWIRE_SERVE_TOKEN` set the token explicitly (for a systemd unit).

Requests with an unexpected `Host`/`Origin` are refused (DNS rebinding reaches a local server from
any web page your browser visits), and a second concurrent browser is refused — the editor is
single-seat. The device session survives a tab refresh or a network blip (your undo history with
it) and the page re-attaches to it automatically on reload; after **5 minutes with no editor
connected** the daemon closes it cleanly and the pedal is standalone again. Details in
`docs/serve-mode.md`.

Files are yours, not the daemon's: in the browser, IRs upload from and download to the machine you
are sitting at, and a preset export is a download (with an option to save it on the daemon's disk
instead, for a backup that lives with the rig). The one exception is the first-run data import —
the HX Edit installer is about a gigabyte, so that names a path on the daemon's machine, and
`fretwire import-data` over SSH is the easy way to do it.

### AI assistants: the MCP server

`fretwire-mcp` exposes the editor to anything that speaks the Model Context Protocol over stdio —
Claude Code, Claude Desktop and the like. Not the whole command surface: a curated set of tools
that answer in plain text (a preset as a listing of its blocks and settings, a diff as the lines
that changed), because that is what an assistant reasons over. Half of them need no pedal: they
read fretwire export files and the model catalog. The POD Go numbers its models differently from
the HX family, so the catalog tools (`catalog_categories`, `catalog_models`, `model_params`) read
the connected pedal's catalog, or the one their optional `device` argument names (`"pod-go"` or
`"hx"`); with no pedal and no `device`, the HX family's, or the POD Go's if that is all you
imported. `backup_describe` and `backup_diff` go by the device each preset in the file came from.

```
cargo build --release -p fretwire-mcp                             # or the release tarball:
claude mcp add fretwire -- target/release/fretwire-mcp            # Claude Code
```

Releases ship it prebuilt too (`fretwire-mcp-<arch>-linux-musl.tar.gz`); point `claude mcp add`
at the unpacked binary instead.

The MCP server starts **read-only**. `--allow-writes` adds edit-buffer tools and
`backup_export`, which may navigate through presets and discard unsaved edits. `--allow-save`
also enables arbitrary preset saves. The separate `--allow-install` flag enables a guarded
Helix Floor workflow that saves only into slots with no stored preset. Tools appear only when
their capability is enabled. Firmware operations are outside Fretwire's scope.

Before enabling a write workflow, take a full device backup with `fretwire backup-device` or
**Back up device to file…** in the editor. A full backup includes presets, IRs and global settings.
To supply preset-only source files for the guarded installer, use the editor's setlist export or
`fretwire export-setlist`.

One pedal, one session at a time: each Claude Code session starts its own `fretwire-mcp`, and
whichever one connects first holds the USB interface — a second session's `device_connect` gets
"Device or resource busy" until the first runs `device_disconnect` (or exits). The same applies
to the GUI, the daemon and the CLI, which all claim the device the same way.

### Claude Code and Codex plugin

This repository also packages Fretwire's existing MCP server and shared Helix Floor workflow as
plugins for Claude Code and Codex. Start with the [plugin README](plugins/fretwire/README.md) for
marketplace installation and the [agent plugin guide](docs/agent-plugin.md) for local setup and
permissions.

After these changes are available on the upstream repository, install from either client with:

```sh
claude plugin marketplace add john-baxter-dev/fretwire
claude plugin install fretwire@fretwire-project

codex plugin marketplace add john-baxter-dev/fretwire
codex plugin add fretwire@fretwire-project
```

## Talking to a real device

Linux's default `uaccess` tags only `/dev/snd/*`, not the pedal's raw vendor USB node, so without
a udev rule every live command needs root. **The `.deb` and `.rpm` install the rule for you** — for
an AppImage or a source build, do it once:

```
cargo run -p fretwire-cli -- install-udev   # writes /etc/udev/rules.d/70-hxstomp.rules, reloads udev
```

It writes directly when run as root, otherwise re-runs the privileged steps through `sudo`
(`install-udev --print` just emits the rule if you'd rather install it by hand; the canonical copy
lives in `packaging/70-hxstomp.rules`). **Unplug and replug the device** afterward. Then:

```
cargo run -p fretwire-cli -- detect       # HX Stomp: present
cargo run -p fretwire-cli -- pull         # read the loaded preset (non-destructive)
```

The rule covers the HX Stomp (`0x4246`), the Helix Floor (`0x4248`), the Helix LT (`0x424a`), the HX Stomp XL (`0x4253`), the HX Effects (`0x4245`), the POD Go (`0x4247`), the POD Go Wireless (`0x424b`) and the Helix Rack (`0x4249`).

**Headless (SSH, a Raspberry Pi, a daemon):** the rule's `uaccess` grant is seat-based, so it only
covers a local desktop session. The rule also grants the `plugdev` group for exactly this case —
`install-udev` creates the group; join it with `sudo usermod -aG plugdev $USER` and log back in.

## Devices

| device | USB PID | status |
|---------|---------|--------|
| HX Stomp    | `0x4246` | **verified** — developed against one; every builder reproduces its own wire bytes |
| Helix Floor | `0x4248` | **verified** — ~70 logged sessions with a remote tester; two DSPs, eight setlists |
| Helix LT    | `0x424a` | **reads verified, edits untested** — surveyed on real hardware ([`docs/helix-lt.md`](docs/helix-lt.md)): handshake, preset read, setlists and preset browse all reconcile. No edit has been sent to one |
| HX Stomp XL | `0x4253` | **reported working** — an owner runs it, reads `01A`-`32D` (32 banks of 4) off its screen, and its handshake identifies it as `P36`. Two preset streams off one (issue #13) settle one DSP, four snapshots, eight footswitches and a 13-entry controller table; they are reads, so no edit builder has been checked against an XL and its setlist count is still unknown |
| HX Effects  | `0x4245` | **reported working** — an owner runs it and reports it works; that report is the whole of what we hold. Its `lsusb` line arrived first (issue #10), so `detect` finds one and the udev rule covers it. No capture and no logged session, and it is effects-only, so none of its preset geometry is assumed from a Stomp |
| POD Go      | `0x4247` | **verified** — an owner's captures, `.pgb` backup and hardware reports (issue #15) filled in every field: our edit builders reproduce its parameter, bypass, model-swap and footswitch-assignment bytes exactly, and they have driven one from the editor in both directions ([`docs/pod-go.md`](docs/pod-go.md)). It identifies as `P34`, has two setlists (`Factory`/`User`, 128 slots each, numbered `01A`-`32D`), and indexes its own symbol table, so it needs POD Go Edit's reference data imported, not HX Edit's. Its fixed chain means add/move/delete are not mapped |
| POD Go Wireless | `0x424b` | **verified** — its own USB id but the POD Go on the wire: it identifies as `P34` (handshake `P34Main` and the preset's `7 → 36`), so it takes the POD Go's reference data and builders. On an owner's unit (2026-10-18) a parameter set, a bypass and a model swap each read back exactly and a revert restored the preset byte-for-byte; reads, the IR slot scan and a full device backup ran on fw 1.21 and 2.50. Its `.pgb` gives device id `0x210008` (the POD Go's is `0x210007`); one DSP, four snapshots, `01A`-`32D` |
| Helix Rack  | `0x4249` | **verified** — surveyed by an owner on fw 3.80.0 ([`docs/helix-rack.md`](docs/helix-rack.md), issue #24): it identifies as the Floor's `P21`, so it takes the Floor's edit builders, and parameter edits on both DSPs, a bypass and a revert all worked on the unit. Handshake, preset read, setlists, preset browse and settings dump reconcile too. Two DSPs, eight snapshots, eight setlists of 128, numbered `01A`-`32D`. **On firmware older than 2.82 a Rack enumerates as `0x4242` instead** and is not listed, as no pre-2.82 Helix is |

An unverified device logs a caveat when opened, and is only picked after a verified one. Nothing in
the device table is guessed: a field we have not seen is `None`, and the editor falls back rather
than assuming it matches a sibling.

### Adding a device

The whole HX family shares the `MI_00` control protocol, so a new one is mostly a matter of knowing
it exists. If you have a device the table doesn't list, the one thing we cannot get without you is
its USB product ID:

```sh
lsusb -d 0e41:            # e.g. Bus 001 Device 007: ID 0e41:42xx Line 6 ...
```

Open an issue with that line. Adding it is a table entry plus a udev rule; it would start as
**untested**, and become **verified** once someone captures HX Edit talking to one.

## The reference data

The wire protocol edits by raw parameter index, so none of Line 6's data ever goes over the wire.
Decoding a preset into named blocks and parameters is another matter: the symbol table is the one
file fretwire cannot do without, so **`show-preset` and every live command need the reference data
imported first** — opening a session loads it, and fails without it. What still works untouched:
`detect`, `tree`, `decode-edit`, `show-backup` and `backup-show`, which read the raw stream and
never consult it. Importing is also what brings the DSP meter and control ranges. Import from
**your own** HX Edit installation (POD Go Edit for a POD Go, which indexes its own symbol table).
Nothing is redistributed: the data goes Line 6 → you → the tool, and never through us.

The GUI asks for it on first run. From the CLI:

```
fretwire import-data <path-to-HX-Edit-installer>   # .exe/.msi/.pkg/.dmg (unpacked with 7z)
fretwire import-data /path/to/res                  # a directory: no 7z required
```

A directory source is an HX Edit install's `res/` folder, or an installer you unpacked by any means
— including one copied off a Windows or macOS machine. It caches the files under
`~/.local/share/fretwire/data` (`$FRETWIRE_DATA_DIR` overrides), and both front ends load them from
there at runtime. Builds ship **no** Line 6 data.

**POD Go owners:** import **POD Go Edit** instead — the POD Go numbers its models differently, so
HX Edit's data would name every block wrongly. The import detects which editor you pointed it at and
files it separately (POD Go Edit lands in `data/pod-go/`), so if you own both pedals you can import
both and the tool picks the right one from whichever device you plug in.

## License

Dual-licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

## Disclaimer

fretwire is an **independent interoperability project** and is **not affiliated with, authorized,
endorsed, or sponsored by Line 6 or Yamaha Guitar Group**. "Line 6", "HX", "HX Stomp", and "HX Edit"
are trademarks of their respective owners and are used here only nominatively, to identify the
hardware fretwire interoperates with. No Line 6 software or data is included or distributed.

**THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED.** To the
maximum extent permitted by law, the authors and contributors accept **no liability** for any
damage, malfunction, data loss, or other harm to your device, your presets, or anything else
arising from the use of this software. **You assume all risk.** fretwire sends control-plane
messages of the same class the official editor uses and never transmits firmware/flash/DFU traffic
(`docs/safety.md`), but hardware interoperability recovered from observation is inherently uncertain
— **back up your device before writing to it, and understand the recovery path first.**
