// The settings sliders' live writes (src/lib/livewrite.js): throttled latest-wins previews, a
// final write that waits for the last preview in flight, and the slider position maths.
//
//   npm test        (from crates/fretwire-tauri/ui)

import { livePreviewer, isLogSpan, toPos, fromPos } from "../src/lib/livewrite.js";

let pass = 0, fail = 0;
const ok = (c, m) => { c ? pass++ : (fail++, console.error("FAIL:", m)); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// A drag of 20 moves in 100 ms sends far fewer than 20 writes, and the last value sent is the last
// value dragged to.
const sent = [];
let landed = 0;
const p = livePreviewer(async (id, v) => { sent.push([id, v]); await sleep(5); landed++; }, 30);
for (let i = 1; i <= 20; i++) { p.push(7, i); await sleep(5); }
await sleep(80);
ok(sent.length >= 2 && sent.length <= 6, `throttled to a handful of writes, got ${sent.length}`);
ok(sent[sent.length - 1][1] === 20, `the last preview is the last value, got ${sent.at?.(-1)}`);

// settle() drops a queued value and waits for the one already sent.
sent.length = 0; landed = 0;
p.push(9, 1); p.push(9, 2);
const before = sent.length;
await p.settle(9);
ok(before === 1 && landed >= 1, "settle waits for the in-flight preview");
await sleep(50);
ok(sent.length === 1, "the queued value was dropped, not sent after the final write");

// Position maths: linear for dB, log for a frequency span, ends exact, steps snapped.
ok(!isLogSpan(-60, 18) && isLogSpan(19.9, 400), "log only for a positive span of a decade or more");
ok(fromPos(0, -60, 18, 0.1, false) === -60 && fromPos(1, -60, 18, 0.1, false) === 18, "ends are exact");
ok(Math.abs(fromPos(toPos(-6.3, -60, 18, false), -60, 18, 0.1, false) - -6.3) < 1e-9, "dB round trip");
const mid = fromPos(0.5, 19.9, 400, 0.1, true);
ok(Math.abs(mid - Math.sqrt(19.9 * 400)) < 0.1, `log midpoint is the geometric mean, got ${mid}`);

console.log(`livewrite: ${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
