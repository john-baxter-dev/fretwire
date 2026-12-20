// Stream a value to the pedal while a slider is dragged, the way the block sliders do: latest-wins,
// at most one send per `ms`, so the change is heard as a ramp rather than one jump on release. The
// gesture still ends with an ordinary write, which is the authoritative one — previews are
// fire-and-forget and their failures are ignored.
//
// Global settings have no edit buffer, so a "preview" here is a real write; that is fine, because
// the release writes the same final value anyway.

export const PREVIEW_MS = 60;

export function livePreviewer(send, ms = PREVIEW_MS) {
  const latest = new Map();
  const timers = new Map();
  const inflight = new Map();
  function push(id, value) {
    latest.set(id, value);
    if (timers.has(id)) return;
    const pump = () => {
      if (!latest.has(id)) {
        timers.delete(id);
        return;
      }
      const v = latest.get(id);
      latest.delete(id);
      const sent = Promise.resolve(send(id, v)).catch(() => {});
      inflight.set(id, sent);
      timers.set(id, setTimeout(pump, ms));
    };
    pump();
  }
  // The final value is about to be written: drop anything still queued for this id, and resolve
  // once the last preview already sent has landed — so the final write cannot be overtaken by an
  // older value.
  function settle(id) {
    latest.delete(id);
    return inflight.get(id) ?? Promise.resolve();
  }
  return { push, settle };
}

// Sliders over a frequency span move on a log scale (the EQ's do too): position 0..1 <-> value.
export const isLogSpan = (min, max) => min > 0 && max / min >= 10;
export const toPos = (v, min, max, log) =>
  log ? Math.log(v / min) / Math.log(max / min) : (v - min) / (max - min);
export function fromPos(p, min, max, step, log) {
  const t = Math.min(1, Math.max(0, p));
  const raw = log ? min * Math.pow(max / min, t) : min + (max - min) * t;
  if (t === 0) return min;
  if (t === 1) return max;
  const snapped = Math.round((raw - min) / step) * step + min;
  return Math.round(Math.min(max, Math.max(min, snapped)) * 1e4) / 1e4;
}
