// The tempo rows of a Globals listing, shown the way the pedal shows them.
//
// A Floor keeps its global tempo (role "tempo_global", id 15) apart from the preset's or current
// snapshot's (role "tempo", id 16), but its menu has one `Global BPM` field, which edits whichever
// of the two Tempo Select (role "tempo_scope") picks: 15 under Global, 16 otherwise. The panel
// does the same, so it shows one row. That row keeps its own id, so writes, live previews and pushes go to the id
// the pedal itself would change. A table with no "tempo_global" row (a Stomp) is left as it is.

/** Global, as the scope row's value. */
export const SCOPE_GLOBAL = 2;

/**
 * Which tempo id the scope picks: the global one under Global, the preset or snapshot one
 * otherwise.
 * `scope` is the scope row's value, or null if nobody has read it.
 */
export function activeTempo(tempoId, tempoGlobalId, scope) {
  return scope === SCOPE_GLOBAL && tempoGlobalId != null ? tempoGlobalId : tempoId;
}

/**
 * `rows` (a `settings_read` listing) with the tempo row the scope doesn't pick left out. The
 * scope comes from the listing's own "tempo_scope" row.
 */
export function panelRows(rows) {
  const tempo = rows.find((r) => r.role === "tempo");
  const global = rows.find((r) => r.role === "tempo_global");
  if (!tempo || !global) return rows;
  const scope = rows.find((r) => r.role === "tempo_scope")?.value;
  const shown = activeTempo(tempo.id, global.id, typeof scope === "number" ? scope : null);
  const hidden = shown === tempo.id ? global.id : tempo.id;
  return rows.filter((r) => r.id !== hidden);
}
