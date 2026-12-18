// The Globals panel shows one tempo field, as the Floor's menu does: lib/tempo.js.
//
//   npm test        (from crates/fretwire-tauri/ui)

import { activeTempo, panelRows } from "../src/lib/tempo.js";

let pass = 0, fail = 0;
const ok = (c, m) => { c ? pass++ : (fail++, console.error("FAIL:", m)); };

const row = (id, role, value) => ({ id, name: "Global BPM", role, value });
const floor = (scope) => [
  row(14, "tempo_scope", scope),
  row(15, "tempo_global", 125),
  row(16, "tempo", 120),
  row(27, null, false),
];
const ids = (rows) => rows.map((r) => r.id).join(",");

ok(ids(panelRows(floor(1))) === "14,16,27", "Per Preset shows the tempo in use (16)");
ok(ids(panelRows(floor(0))) === "14,16,27", "Per Snapshot shows the tempo in use (16)");
ok(ids(panelRows(floor(2))) === "14,15,27", "Global shows the stored global tempo (15)");
ok(ids(panelRows(floor(null))) === "14,16,27", "an unread scope shows the tempo in use");

const stomp = [row(14, "tempo_scope", 2), row(16, "tempo", 120)];
ok(panelRows(stomp) === stomp, "a table with no global tempo row is left alone");

ok(activeTempo(16, 15, 2) === 15, "Global picks the global id");
ok(activeTempo(16, 15, 1) === 16, "Per Preset picks the id in use");
ok(activeTempo(16, null, 2) === 16, "no global id: the id in use, whatever the scope");

console.log(`tempo: ${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
