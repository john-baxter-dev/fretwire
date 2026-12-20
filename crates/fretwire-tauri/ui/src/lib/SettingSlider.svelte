<script>
  // One continuous global setting as a slider — the Globals panel's counterpart of a block's
  // parameter slider. It moves the value as it is dragged and streams it to the pedal meanwhile
  // (`onPreview`), then writes the final value on release (`onWrite`). Frequencies move on a log
  // scale. Double-click puts it back to the pedal's factory value, where that is known.
  //
  // A `"choice"` whose options are an ordered scale of measurements (Mic In Gain: 0 dB, 9 dB … 60
  // dB) comes here too, as a **stepped** slider: one notch per option, the option's own label as
  // the readout — see `steppedScale` for which choices qualify.

  import { isLogSpan, toPos, fromPos } from "./livewrite.js";

  let { s, busy = false, onWrite, onPreview } = $props();

  const stepped = $derived(s.kind === "choice");
  const STEPS = $derived(stepped ? s.options.length - 1 : 1000);
  const log = $derived(!stepped && isLogSpan(s.min, s.max));
  let live = $state(null);
  const shown = $derived(live ?? Number(s.value));
  // Stepped: slider position = index into the options; the value written is that option's value.
  const indexOf = (v) => Math.max(0, s.options.findIndex(([o]) => o === v));

  const isOff = (v) => s.off != null && Math.abs(v - s.off) < 0.05;
  function text(v) {
    if (stepped) return s.options.find(([o]) => o === v)?.[1] ?? String(v);
    if (!Number.isFinite(v)) return String(s.value);
    if (isOff(v)) return "Off";
    const dp = s.step < 1 ? Math.min(3, Math.ceil(-Math.log10(s.step) - 1e-9)) : 0;
    const n = v.toFixed(dp).replace(/\.0+$|(\.\d*?)0+$/, "$1");
    const unit = s.unit ? ` ${s.unit}` : "";
    return `${s.unit === "dB" && v > 0 ? "+" : ""}${n}${unit}`;
  }

  function move(pos) {
    const v = stepped ? s.options[pos]?.[0] : fromPos(pos / STEPS, s.min, s.max, s.step, log);
    if (v == null || v === live) return;
    live = v;
    onPreview?.(s.id, v);
  }

  async function release() {
    if (live == null) return;
    const v = live;
    try {
      await onWrite?.(s.id, v);
    } finally {
      // Keep the dragged value on screen until the write's read-back has replaced the row.
      if (live === v) live = null;
    }
  }
</script>

<div class="ss">
  <input
    type="range"
    min="0"
    max={STEPS}
    step="1"
    disabled={busy && live == null}
    aria-label={s.name}
    aria-valuetext={text(shown)}
    value={stepped ? indexOf(shown) : Math.round(toPos(shown, s.min, s.max, log) * STEPS)}
    oninput={(e) => move(e.currentTarget.valueAsNumber)}
    onchange={release}
    ondblclick={() => s.default != null && onWrite?.(s.id, s.default)}
    title={s.default != null ? `Double-click to reset to ${text(s.default)}` : ""}
  />
  <output class:off={isOff(shown)} class:moved={s.default != null && Math.abs(shown - s.default) > 1e-6}>
    {text(shown)}
  </output>
</div>

<style>
  .ss {
    display: grid;
    grid-template-columns: minmax(120px, 1fr) 84px;
    align-items: center;
    gap: 8px;
  }
  input[type="range"] { width: 100%; accent-color: #5b8def; }
  output {
    font-variant-numeric: tabular-nums;
    text-align: right;
    color: #c9d1d9;
    font-size: 12px;
    white-space: nowrap;
  }
  output.off { color: #6b7280; }
  output.moved { color: #e6e9ef; }
</style>
