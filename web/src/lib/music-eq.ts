// The equaliser: plain values and rules, no Web Audio in here (the player owns the graph), so they run in tests.
// Five bands: a low shelf, three peaks, a high shelf. "off" means no audio graph exists at all.

export const EQ_BANDS = [
  { hz: 60, type: 'lowshelf' },
  { hz: 230, type: 'peaking' },
  { hz: 910, type: 'peaking' },
  { hz: 3600, type: 'peaking' },
  { hz: 14000, type: 'highshelf' }
] as const;
export type EqBands = number[];
export const EQ_MIN_DB = -12;
export const EQ_MAX_DB = 12;
/** Width of the three peak filters (about one and a half octaves). */
export const EQ_Q = 0.9;

export const EQ_PRESETS = ['off', 'bass', 'treble', 'voice', 'loud', 'custom'] as const;
export type EqPreset = (typeof EQ_PRESETS)[number];

const FLAT: EqBands = [0, 0, 0, 0, 0];
export const PRESET_BANDS: Record<Exclude<EqPreset, 'custom'>, EqBands> = {
  off: FLAT,
  bass: [6, 4, 0, 0, 0],
  treble: [0, 0, 0, 4, 6],
  voice: [-2, -1, 3, 3, 0],
  loud: [5, 2, -1, 2, 4]
};

export interface EqChoice {
  preset: EqPreset;
  /** the five values of "Eigene" (kept when another preset is picked, so the sliders come back as they were) */
  custom: EqBands;
}
export const EQ_OFF: EqChoice = { preset: 'off', custom: FLAT };

export function cleanBand(v: unknown): number {
  const n = Number(v);
  return Number.isFinite(n) ? Math.min(EQ_MAX_DB, Math.max(EQ_MIN_DB, Math.round(n))) : 0;
}

export function cleanBands(v: unknown): EqBands {
  return EQ_BANDS.map((_, i) => cleanBand(Array.isArray(v) ? v[i] : 0));
}

/** A stored or typed value to a valid choice; anything odd is "off". */
export function cleanChoice(v: unknown): EqChoice {
  const o = (v && typeof v === 'object' ? v : {}) as { preset?: unknown; custom?: unknown };
  const preset = EQ_PRESETS.find((p) => p === o.preset) ?? 'off';
  return { preset, custom: cleanBands(o.custom) };
}

/** The dB of the five bands a choice sounds like. */
export function bandsOf(c: EqChoice): EqBands {
  return c.preset === 'custom' ? cleanBands(c.custom) : PRESET_BANDS[c.preset];
}

/** True when the choice changes the sound at all (a flat "Eigene" counts as off: no graph needed). */
export function isActive(c: EqChoice): boolean {
  return c.preset !== 'off' && bandsOf(c).some((g) => g !== 0);
}

/** Loudness to take off before the filters so boosted bands do not clip: the strongest boost, in dB (never positive). */
export function preampDb(bands: EqBands): number {
  return -Math.max(0, ...bands);
}

export const dbToGain = (db: number) => Math.pow(10, db / 20);

/** The lazy graph: `none` until the choice first changes the sound, then `ready` for good (an element can have only one source). */
export type GraphState = 'none' | 'ready' | 'failed';
export type GraphStep = 'nothing' | 'build' | 'update';

/** What to do when the choice changes: build the graph (first time it is wanted), update its filters, or leave everything alone. */
export function graphStep(state: GraphState, choice: EqChoice): GraphStep {
  if (state === 'failed') return 'nothing';
  if (state === 'none') return isActive(choice) ? 'build' : 'nothing';
  return 'update';
}

