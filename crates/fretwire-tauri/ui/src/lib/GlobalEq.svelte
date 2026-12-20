<script>
  // The pedal's global EQ, drawn rather than tabulated. Five numbers in a table tell you nothing
  // about the shape they make; a curve tells you at a glance, and this EQ sits across the whole
  // instrument, so being able to see it matters more here than for any per-preset control.
  //
  // **The curve is indicative, not measured.** We know the *parameters* — three bands of
  // frequency/Q/gain at ids 190-198 and the two cut corners at 199/200 — because they were read off
  // the device. We have never observed the filter *shapes*, so the bands are drawn as textbook
  // analog peaking sections and the cuts as 12 dB/oct Butterworth corners. That is the honest way
  // to render known parameters through an unknown topology, and it is what the caption says.
  //
  // A band whose ids a device doesn't answer is skipped entirely rather than drawn at 0 dB, which
  // would read as a deliberate setting. Every id is answered on an HX Stomp; this is for the ones
  // we have not met.

  import { F_MIN, F_MAX, responseDb, fPos, fFromPos } from "./eqcurve.js";

  let { settings = [], busy = false, onWrite, onPreview } = $props();

  // Values being dragged right now, by id. They drive the readouts and the curve while the slider
  // moves (and stream to the pedal through `onPreview`); the release writes the final one, and the
  // entry is dropped once that write's read-back has replaced the row.
  let live = $state({});

  const at = (id) => settings.find((s) => s.id === id);
  const val = (id, dflt = 0) => {
    if (live[id] != null) return live[id];
    const s = at(id);
    return s && typeof s.value === "number" ? s.value : dflt;
  };
  const known = (id) => at(id) != null;

  // Ids, from docs/protocol.md — the EQ is 190-200, contiguous, three bands then the two cuts.
  const BANDS = [
    { name: "Low", freq: 190, q: 191, gain: 192 },
    { name: "Mid", freq: 193, q: 194, gain: 195 },
    { name: "High", freq: 196, q: 197, gain: 198 },
  ];
  const LOW_CUT = 199;
  const HIGH_CUT = 200;

  const available = $derived(settings.some((s) => s.id >= 190 && s.id <= 200));

  // --- geometry ---------------------------------------------------------------
  const W = 560, H = 190, PAD_L = 34, PAD_R = 10, PAD_T = 12, PAD_B = 22;
  const DB = 15;
  const plotW = W - PAD_L - PAD_R;
  const plotH = H - PAD_T - PAD_B;

  const x = (f) =>
    PAD_L + (Math.log10(Math.max(f, F_MIN) / F_MIN) / Math.log10(F_MAX / F_MIN)) * plotW;
  const y = (db) => PAD_T + ((DB - db) / (2 * DB)) * plotH;

  // The usual log-frequency grid: a line at every 1-9 step of each decade (20, 30 … 90, 100, 200 …),
  // the decades (100, 1k, 10k) stronger, and labels on the 1-2-5 steps.
  const GRID_F = [];
  for (let decade = 10; decade <= 10000; decade *= 10)
    for (let m = 1; m <= 9; m++) {
      const f = m * decade;
      if (f >= F_MIN && f <= F_MAX) GRID_F.push(f);
    }
  const MAJOR_F = new Set([100, 1000, 10000]);
  const LABEL_F = new Set([20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000]);
  const hz = (f) => (f >= 1000 ? `${f / 1000}k` : String(f));
  // The end labels sit inside the plot rather than being cut in half by its edge.
  const anchor = (f) => (f <= F_MIN ? "start" : f >= F_MAX ? "end" : "middle");

  // --- response (see eqcurve.js) ---

  // The pedal resets a setting when you push its knob in; these buttons are that gesture. `default`
  // is null for anything whose factory value we have never watched the pedal restore, and a null
  // default offers no button rather than resetting to zero.
  const dflt = (id) => at(id)?.default ?? null;
  const changed = (id) => {
    const d = dflt(id);
    return d != null && Math.abs(val(id, d) - d) > 1e-6;
  };
  const bandIds = (b) => [b.freq, b.q, b.gain].filter((id) => known(id));
  const bandChanged = (b) => bandIds(b).some(changed);
  const anyChanged = $derived(
    settings.some((s) => s.default != null && Math.abs(Number(s.value) - s.default) > 1e-6),
  );

  function reset(ids) {
    for (const id of ids) if (changed(id)) write(id, dflt(id));
  }

  // Off is judged on the value being *shown* — a cut being dragged in from its parked end must
  // stop counting as off the moment it moves, or the curve only appears on release.
  const isOff = (id) => {
    const s = at(id);
    return !s || s.off == null ? false : Math.abs(val(id, s.off) - s.off) < 0.05;
  };

  const curve = $derived.by(() => {
    if (!available) return "";
    const shape = {
      bands: BANDS.filter((b) => known(b.freq) && known(b.gain)).map((b) => ({
        freq: val(b.freq, 1000),
        q: val(b.q, 0.707) || 0.707,
        gain: val(b.gain, 0),
      })),
      lowCut: known(LOW_CUT) && !isOff(LOW_CUT) ? val(LOW_CUT, F_MIN) : null,
      highCut: known(HIGH_CUT) && !isOff(HIGH_CUT) ? val(HIGH_CUT, F_MAX) : null,
    };
    const pts = [];
    for (let i = 0; i <= 220; i++) {
      const f = F_MIN * Math.pow(F_MAX / F_MIN, i / 220);
      const db = Math.max(-DB, Math.min(DB, responseDb(f, shape)));
      pts.push(`${x(f).toFixed(1)},${y(db).toFixed(1)}`);
    }
    return "M" + pts.join("L");
  });

  // The factory curve, drawn faintly behind the live one so a change is visible as a shape rather
  // than as a number you have to remember. Only drawn when something actually differs.
  const stock = $derived.by(() => {
    if (!available || !anyChanged) return "";
    const shape = {
      bands: BANDS.filter((b) => known(b.freq) && known(b.gain) && dflt(b.gain) != null).map((b) => ({
        freq: dflt(b.freq) ?? val(b.freq, 1000),
        q: dflt(b.q) ?? 0.707,
        gain: dflt(b.gain) ?? 0,
      })),
      lowCut: dflt(LOW_CUT) != null && at(LOW_CUT)?.off !== dflt(LOW_CUT) ? dflt(LOW_CUT) : null,
      highCut: dflt(HIGH_CUT) != null && at(HIGH_CUT)?.off !== dflt(HIGH_CUT) ? dflt(HIGH_CUT) : null,
    };
    const pts = [];
    for (let i = 0; i <= 220; i++) {
      const f = F_MIN * Math.pow(F_MAX / F_MIN, i / 220);
      const db = Math.max(-DB, Math.min(DB, responseDb(f, shape)));
      pts.push(`${x(f).toFixed(1)},${y(db).toFixed(1)}`);
    }
    return "M" + pts.join("L");
  });

  // Bands whose gain ids a device doesn't answer: show the frequency as a marker, and say why there
  // is no handle, rather than drawing a flat band that looks deliberately set to zero. Empty on an
  // HX Stomp, which answers all eleven.
  const unpinned = $derived(BANDS.filter((b) => known(b.freq) && !known(b.gain)));

  // --- controls ---------------------------------------------------------------
  // Frequency sliders are log-positioned (see eqcurve.js); the pedal's own range for each is
  // unknown, so these span the audible band and the readout stays authoritative.

  // `input` moves the value on screen and streams it (throttled, in App.svelte); `change` — the
  // release — writes the final value, which is the authoritative one.
  const drag = (id, v) => {
    if (!known(id)) return;
    const n = Number(v);
    if (!Number.isFinite(n)) return;
    live[id] = n;
    onPreview?.(id, n);
  };
  // Not gated on `busy`: the panel is busy while *any* write is in flight, and dropping a release
  // because the previous one hadn't landed loses the user's value. Writes queue on the backend.
  async function write(id, v) {
    if (!known(id)) return;
    const n = Number(v);
    if (!Number.isFinite(n)) return;
    live[id] = n;
    try {
      await onWrite?.(id, n);
    } finally {
      if (live[id] === n) delete live[id];
    }
  }

  // The EQ's own on/off (id 203 — a flag). Not every device has been seen to answer it.
  const EQ_ON = 203;
  const eqOn = $derived(at(EQ_ON)?.value === true);

  // --- the graph is a control too ----------------------------------------------
  // Band points drag in frequency (across) and gain (up/down); the cut markers drag in frequency
  // only, and parking one at its end of the plot turns that cut off. Q follows the mouse wheel over
  // a point, a trackpad pinch (Safari's gesture events, or Chrome's ctrl+wheel) or a two-finger
  // pinch on a touchscreen — spreading widens the bell (lower Q), pinching narrows it. Everything
  // streams while it moves (`drag`) and is written on release (`write`), like the sliders below.
  const GAIN_MAX = 12;
  const Q_MIN = 0.1;
  const Q_MAX = 10;
  let svgEl = $state(null);
  let grab = $state(null); // { kind: "band", band } | { kind: "cut", id }
  let focusBand = $state(null); // the band the wheel / pinch adjusts
  const touches = new Map(); // pointerId -> {x, y}, for a two-finger pinch
  let pinch = null; // { band, d0, q0 }

  const fAt = (px) =>
    Math.round(F_MIN * Math.pow(F_MAX / F_MIN, Math.min(1, Math.max(0, (px - PAD_L) / plotW))));
  const gAt = (py) =>
    Math.round(Math.min(GAIN_MAX, Math.max(-GAIN_MAX, DB - ((py - PAD_T) / plotH) * 2 * DB)) * 10) / 10;
  const qClamp = (q) => Math.round(Math.min(Q_MAX, Math.max(Q_MIN, q)) * 100) / 100;

  function svgPoint(e) {
    const r = svgEl.getBoundingClientRect();
    return { px: ((e.clientX - r.left) * W) / r.width, py: ((e.clientY - r.top) * H) / r.height };
  }

  // The dot nearest the pointer, within reach — what the wheel and a pinch adjust. Hovering is
  // enough; no click needed.
  const REACH = 60;
  function bandNear(px, py) {
    let best = null;
    let bestD = REACH;
    for (const b of BANDS) {
      if (!known(b.freq) || !known(b.gain)) continue;
      const d = Math.hypot(x(val(b.freq, 1000)) - px, y(val(b.gain, 0)) - py);
      if (d < bestD) {
        best = b;
        bestD = d;
      }
    }
    return best;
  }

  function startBand(e, b) {
    e.preventDefault();
    focusBand = b;
    grab = { kind: "band", band: b };
    svgEl.setPointerCapture?.(e.pointerId);
  }

  function startCut(e, id) {
    e.preventDefault();
    grab = { kind: "cut", id };
    svgEl.setPointerCapture?.(e.pointerId);
  }

  function onDown(e) {
    if (e.pointerType === "touch") {
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (touches.size === 2) {
        const [a, c] = [...touches.values()];
        const mid = svgPoint({ clientX: (a.x + c.x) / 2, clientY: (a.y + c.y) / 2 });
        const b = grab?.kind === "band" ? grab.band : (bandNear(mid.px, mid.py) ?? focusBand);
        grab = null; // two fingers: a pinch, not a drag
        if (b && known(b.q)) pinch = { band: b, d0: Math.hypot(a.x - c.x, a.y - c.y), q0: val(b.q, 0.707) };
      }
    }
  }

  function onMove(e) {
    if (touches.has(e.pointerId)) touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pinch && touches.size === 2) {
      const [a, c] = [...touches.values()];
      const d = Math.hypot(a.x - c.x, a.y - c.y);
      if (pinch.d0 > 0) drag(pinch.band.q, qClamp(pinch.q0 / (d / pinch.d0)));
      return;
    }
    const { px, py } = svgPoint(e);
    if (!grab) {
      // Hover picks the dot the wheel / pinch will adjust (highlighted), or none when far from all.
      if (e.pointerType !== "touch") focusBand = bandNear(px, py);
      return;
    }
    if (grab.kind === "band") {
      drag(grab.band.freq, fAt(px));
      drag(grab.band.gain, gAt(py));
    } else {
      let f = fAt(px);
      // The cuts turn off by parking at their end of the range.
      if (grab.id === LOW_CUT && f <= F_MIN + 1) f = at(LOW_CUT)?.off ?? F_MIN;
      if (grab.id === HIGH_CUT && f >= F_MAX - 50) f = at(HIGH_CUT)?.off ?? F_MAX;
      drag(grab.id, f);
    }
  }

  function onUp(e) {
    touches.delete(e.pointerId);
    if (pinch && touches.size < 2) {
      const id = pinch.band.q;
      pinch = null;
      if (live[id] != null) write(id, live[id]);
    }
    if (!grab) return;
    const ids = grab.kind === "band" ? [grab.band.freq, grab.band.gain] : [grab.id];
    grab = null;
    for (const id of ids) if (live[id] != null) write(id, live[id]);
  }

  // Wheel and trackpad: Q of the band under the pointer (or the last one touched). The write waits
  // for the wheel to rest, so a flick is one write rather than forty.
  let wheelTimer = null;
  function onWheel(e) {
    const { px, py } = svgPoint(e);
    const b = bandNear(px, py);
    if (!b || !known(b.q)) return;
    e.preventDefault();
    focusBand = b;
    // ctrl+wheel is Chrome's trackpad pinch: spreading sends negative deltaY, like scrolling up.
    const k = e.ctrlKey ? 0.01 : 0.002;
    drag(b.q, qClamp(val(b.q, 0.707) * Math.exp(e.deltaY * k)));
    clearTimeout(wheelTimer);
    wheelTimer = setTimeout(() => live[b.q] != null && write(b.q, live[b.q]), 300);
  }

  // Safari's trackpad pinch arrives as gesture events, not wheels.
  let gesture = null;
  function onGestureStart(e) {
    // Safari's gesture events carry the pointer position; fall back to the hovered dot.
    const p = Number.isFinite(e.clientX) ? svgPoint(e) : null;
    const b = (p && bandNear(p.px, p.py)) ?? focusBand;
    if (!b || !known(b.q)) return;
    e.preventDefault();
    focusBand = b;
    gesture = { band: b, q0: val(b.q, 0.707) };
  }
  function onGestureChange(e) {
    if (!gesture) return;
    e.preventDefault();
    drag(gesture.band.q, qClamp(gesture.q0 / e.scale));
  }
  function onGestureEnd(e) {
    if (!gesture) return;
    e.preventDefault();
    const id = gesture.band.q;
    gesture = null;
    if (live[id] != null) write(id, live[id]);
  }

  // Non-passive listeners: `preventDefault` has to keep the page from scrolling or zooming.
  $effect(() => {
    if (!svgEl) return;
    const opts = { passive: false };
    svgEl.addEventListener("wheel", onWheel, opts);
    svgEl.addEventListener("gesturestart", onGestureStart, opts);
    svgEl.addEventListener("gesturechange", onGestureChange, opts);
    svgEl.addEventListener("gestureend", onGestureEnd, opts);
    return () => {
      svgEl.removeEventListener("wheel", onWheel, opts);
      svgEl.removeEventListener("gesturestart", onGestureStart, opts);
      svgEl.removeEventListener("gesturechange", onGestureChange, opts);
      svgEl.removeEventListener("gestureend", onGestureEnd, opts);
    };
  });

  const fmt = (v, dp = 1) =>
    Number.isInteger(v) ? String(v) : Number(v).toFixed(dp).replace(/\.?0+$/, "");
</script>

{#if !available}
  <div class="eq-empty">This device did not answer the global EQ ids.</div>
{:else}
  <div class="eq">
    <svg
      bind:this={svgEl}
      viewBox={`0 0 ${W} ${H}`}
      class="plot"
      class:grabbing={grab != null}
      role="application"
      aria-label="Global EQ response — drag a point for frequency and gain, scroll or pinch for Q"
      onpointerdown={onDown}
      onpointermove={onMove}
      onpointerup={onUp}
      onpointercancel={onUp}
      onpointerleave={() => !grab && !pinch && (focusBand = null)}
    >
      <defs>
        <linearGradient id="eqfill" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="#5b8def" stop-opacity="0.28" />
          <stop offset="100%" stop-color="#5b8def" stop-opacity="0" />
        </linearGradient>
      </defs>

      <rect x={PAD_L} y={PAD_T} width={plotW} height={plotH} class="bg" />

      {#each GRID_F as f (f)}
        <line x1={x(f)} y1={PAD_T} x2={x(f)} y2={PAD_T + plotH} class="grid" class:major={MAJOR_F.has(f)} />
        {#if LABEL_F.has(f)}
          <text x={x(f)} y={H - 7} class="tick" text-anchor={anchor(f)}>{hz(f)}</text>
        {/if}
      {/each}
      {#each [-12, -6, 6, 12] as db (db)}
        <line x1={PAD_L} y1={y(db)} x2={PAD_L + plotW} y2={y(db)} class="grid" />
        <text x={PAD_L - 6} y={y(db) + 3} class="tick" text-anchor="end">{db > 0 ? "+" : ""}{db}</text>
      {/each}
      <line x1={PAD_L} y1={y(0)} x2={PAD_L + plotW} y2={y(0)} class="zero" />
      <text x={PAD_L - 6} y={y(0) + 3} class="tick" text-anchor="end">0</text>

      {#if stock}<path d={stock} class="stock" />{/if}
      <path d={`${curve}L${PAD_L + plotW},${y(-DB)}L${PAD_L},${y(-DB)}Z`} class="fill" />
      <path d={curve} class="curve" />

      {#each [LOW_CUT, HIGH_CUT] as id (id)}
        {#if known(id) && !isOff(id)}
          <line x1={x(val(id, F_MIN))} y1={PAD_T} x2={x(val(id, F_MIN))} y2={PAD_T + plotH} class="cut" />
        {/if}
        {#if known(id)}
          <!-- The cut's handle stays on the plot when the cut is off (parked at its end), so it can
               be dragged back in. -->
          {@const cx = isOff(id) ? (id === LOW_CUT ? x(F_MIN) : x(F_MAX)) : x(val(id, F_MIN))}
          <rect
            x={cx - 4}
            y={PAD_T + plotH - 14}
            width="8"
            height="12"
            rx="2"
            class="cuthandle"
            class:off={isOff(id)}
          />
          <!-- The whole line is the handle: a full-height strip around it. -->
          <rect
            x={cx - 8}
            y={PAD_T}
            width="16"
            height={plotH}
            class="hit cuthit"
            role="slider"
            tabindex="-1"
            aria-label={id === LOW_CUT ? "Low cut" : "High cut"}
            aria-valuenow={val(id, F_MIN)}
            onpointerdown={(e) => startCut(e, id)}
          />
        {/if}
      {/each}
      {#each BANDS as b (b.name)}
        {#if known(b.freq) && known(b.gain)}
          <circle
            cx={x(val(b.freq, 1000))}
            cy={y(val(b.gain, 0))}
            r="5"
            class="handle"
            class:focus={focusBand === b}
          />
          <!-- A bigger invisible target than the dot, so it is easy to catch with a finger. -->
          <circle
            cx={x(val(b.freq, 1000))}
            cy={y(val(b.gain, 0))}
            r="14"
            class="hit"
            role="slider"
            tabindex="-1"
            aria-label={`${b.name} band`}
            aria-valuetext={`${fmt(val(b.freq, 1000), 0)} Hz, ${fmt(val(b.gain, 0))} dB, Q ${fmt(val(b.q, 0.707), 2)}`}
            aria-valuenow={val(b.gain, 0)}
            onpointerdown={(e) => startBand(e, b)}
          />
          <text x={x(val(b.freq, 1000))} y={y(val(b.gain, 0)) - 10} class="hlabel" text-anchor="middle">
            {b.name}
          </text>
        {/if}
      {/each}
      {#each unpinned as b (b.name)}
        <line x1={x(val(b.freq, 1000))} y1={PAD_T} x2={x(val(b.freq, 1000))} y2={PAD_T + plotH} class="unpinned" />
        <text x={x(val(b.freq, 1000))} y={PAD_T + 11} class="hlabel dim" text-anchor="middle">{b.name}</text>
      {/each}
    </svg>

    <div class="caption">
      {#if known(EQ_ON)}
        <button
          class="eq-switch"
          class:on={eqOn}
          aria-pressed={eqOn}
          disabled={busy}
          onclick={() => write(EQ_ON, eqOn ? 0 : 1)}
          title="Global EQ on the pedal's outputs"
        >Global EQ {eqOn ? "On" : "Off"}</button>
      {/if}
      <span>
        Indicative shape: the parameters are read from the pedal, the filter topology is not
        something we have observed.{#if anyChanged}
          The faint line is the factory curve.{/if}
      </span>
      {#if anyChanged}
        <button
          class="reset all"
          disabled={busy}
          onclick={() => reset(settings.map((s) => s.id))}
          title="Set every EQ parameter back to the pedal's factory value"
        >Reset EQ</button>
      {/if}
    </div>

    <div class="rows">
      {#each BANDS as b (b.name)}
        {#if known(b.freq)}
          <div class="band">
            <div class="bname">
              {b.name}
              {#if bandChanged(b)}
                <button class="reset" disabled={busy} onclick={() => reset(bandIds(b))}>Reset</button>
              {/if}
            </div>
            <label class="ctl">
              <span>Freq</span>
              <input
                type="range" min="0" max="1" step="0.001"
                value={fPos(val(b.freq, 1000))}
                oninput={(e) => drag(b.freq, Math.round(fFromPos(e.currentTarget.value)))}
                onchange={(e) => write(b.freq, Math.round(fFromPos(e.currentTarget.value)))}
              />
              <output class:moved={changed(b.freq)}>{fmt(val(b.freq, 1000), 0)} Hz</output>
            </label>
            {#if known(b.gain)}
              <label class="ctl">
                <span>Gain</span>
                <input
                  type="range" min="-12" max="12" step="0.1"
                  value={val(b.gain, 0)}
                  oninput={(e) => drag(b.gain, e.currentTarget.value)}
                  onchange={(e) => write(b.gain, e.currentTarget.value)}
                />
                <output class:moved={changed(b.gain)}>{fmt(val(b.gain, 0))} dB</output>
              </label>
              <label class="ctl">
                <span>Q</span>
                <input
                  type="range" min="0.1" max="10" step="0.01"
                  value={val(b.q, 0.707)}
                  oninput={(e) => drag(b.q, e.currentTarget.value)}
                  onchange={(e) => write(b.q, e.currentTarget.value)}
                />
                <output class:moved={changed(b.q)}>{fmt(val(b.q, 0.707), 3)}</output>
              </label>
            {:else}
              <div class="pending">
                This device did not answer ids {b.q}/{b.gain}, so the band's Q and gain are unknown
                and it is left out of the curve rather than drawn flat.
              </div>
            {/if}
          </div>
        {/if}
      {/each}

      <div class="band cuts">
        <div class="bname">
          Cuts
          {#if [LOW_CUT, HIGH_CUT].some(changed)}
            <button class="reset" disabled={busy} onclick={() => reset([LOW_CUT, HIGH_CUT])}>Reset</button>
          {/if}
        </div>
        {#each [{ id: LOW_CUT, label: "Low cut" }, { id: HIGH_CUT, label: "High cut" }] as c (c.id)}
          {#if known(c.id)}
            <label class="ctl">
              <span>{c.label}</span>
              <input
                type="range" min="0" max="1" step="0.001"
                value={fPos(val(c.id, F_MIN))}
                oninput={(e) => drag(c.id, Math.round(fFromPos(e.currentTarget.value)))}
                onchange={(e) => write(c.id, Math.round(fFromPos(e.currentTarget.value)))}
              />
              <output class:off={isOff(c.id)} class:moved={changed(c.id)}>
                {isOff(c.id) ? "Off" : `${fmt(val(c.id, F_MIN), 0)} Hz`}
              </output>
            </label>
          {/if}
        {/each}
        <div class="pending">
          The cuts have no separate enable: they turn off by parking at their end of the range.
        </div>
      </div>
    </div>
  </div>
{/if}

<style>
  .eq { padding: 4px 0 8px; }
  .eq-switch {
    flex: none;
    padding: 3px 10px;
    border-radius: 4px;
    border: 1px solid #3a4150;
    background: #22262e;
    color: #9aa3b2;
    font: inherit;
    font-size: 12px;
    cursor: pointer;
    white-space: nowrap;
  }
  .eq-switch.on { background: #5b8def; border-color: #5b8def; color: #0d1117; }
  .eq-switch:disabled { opacity: 0.5; cursor: default; }
  .plot { width: 100%; height: auto; display: block; }
  .bg { fill: #12151a; stroke: #2b303a; }
  .grid { stroke: #191d23; stroke-width: 1; }
  .grid.major { stroke: #2f3642; }
  .zero { stroke: #3a4150; stroke-width: 1; }
  .tick { fill: #6b7280; font-size: 9px; }
  .curve { fill: none; stroke: #5b8def; stroke-width: 2; stroke-linejoin: round; }
  .fill { fill: url(#eqfill); stroke: none; }
  .handle { fill: #5b8def; stroke: #cddcff; stroke-width: 1.5; pointer-events: none; }
  .handle.focus { stroke: #ffffff; stroke-width: 2.5; }
  .hit { fill: transparent; cursor: grab; }
  .cuthit { cursor: ew-resize; }
  .hit:focus { outline: none; }
  .plot { touch-action: none; user-select: none; -webkit-user-select: none; }
  .plot.grabbing, .plot.grabbing .hit { cursor: grabbing; }
  .cuthandle { fill: #b0793f; pointer-events: none; }
  .cuthandle.off { fill: #4b5563; }
  .hlabel { fill: #c9d1d9; font-size: 9px; }
  .hlabel.dim { fill: #6b7280; }
  .unpinned { stroke: #6b7280; stroke-width: 1; stroke-dasharray: 3 3; }
  .cut { stroke: #b0793f; stroke-width: 1; stroke-dasharray: 2 3; }
  .caption {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    color: #6b7280;
    font-size: 11px;
    margin: 6px 2px 10px;
  }
  .caption span { flex: 1; }
  .stock {
    fill: none;
    stroke: #6b7280;
    stroke-width: 1;
    stroke-dasharray: 4 3;
  }
  .reset {
    background: none;
    border: 1px solid #3a4150;
    border-radius: 4px;
    color: #8b93a3;
    font-size: 10px;
    padding: 1px 6px;
    margin-left: 8px;
    cursor: pointer;
  }
  .reset:hover:not(:disabled) { color: #e6e9ef; border-color: #5b8def; }
  .reset:disabled { opacity: 0.5; cursor: default; }
  .reset.all { margin: 0; white-space: nowrap; }
  .ctl output.moved { color: #cddcff; }
  .rows { display: flex; flex-direction: column; gap: 10px; }
  .band {
    border: 1px solid #262b34;
    border-radius: 6px;
    padding: 8px 10px;
    background: #171a20;
  }
  .bname {
    font-size: 11px;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: #8b93a3;
    margin-bottom: 5px;
  }
  .ctl {
    display: grid;
    grid-template-columns: 58px 1fr 78px;
    align-items: center;
    gap: 8px;
    font-size: 12px;
    padding: 2px 0;
  }
  .ctl span { color: #8b93a3; }
  .ctl output {
    text-align: right;
    color: #e6e9ef;
    font-variant-numeric: tabular-nums;
  }
  .ctl output.off { color: #8b93a3; }
  input[type="range"] { width: 100%; accent-color: #5b8def; }
  input[type="range"]:disabled { opacity: 0.5; }
  .pending { color: #6b7280; font-size: 11px; margin-top: 4px; }
  .eq-empty { padding: 24px 0; text-align: center; color: #8b93a3; }
</style>
