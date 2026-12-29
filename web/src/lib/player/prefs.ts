// What the user chose for playback (Jellyfin's user configuration): subtitle mode, the two language wishes and the
// next-episode auto play. One function reads it, so the source can switch from the Jellyfin user to the Swiftly
// `/swiftly/v1/me/settings` route without touching the player.
import { api } from '../api/core';

export type SubtitleMode = 'Default' | 'Always' | 'OnlyForced' | 'None' | 'Smart';
export type PlayPrefs = {
  subtitleMode: SubtitleMode;
  /** Wished subtitle language ("de", "deu", "German"); empty = none. */
  subtitleLanguage: string;
  audioLanguage: string;
  /** Jellyfin's "PlayDefaultAudioTrack": the file's default audio wins over the language wish. */
  playDefaultAudio: boolean;
  autoPlayNext: boolean;
};

/** When nothing can be read: the Jellyfin defaults, and the next episode keeps starting (the behaviour before the setting existed). */
export const DEFAULT_PREFS: PlayPrefs = { subtitleMode: 'Default', subtitleLanguage: '', audioLanguage: '', playDefaultAudio: false, autoPlayNext: true };

const MODES: SubtitleMode[] = ['Default', 'Always', 'OnlyForced', 'None', 'Smart'];

/** The first of these keys that holds a value, in either spelling (PascalCase of Jellyfin, camelCase of the Swiftly API). */
function pick(o: Record<string, unknown>, key: string): unknown {
  const camel = key.charAt(0).toLowerCase() + key.slice(1);
  return o[key] ?? o[camel];
}

/** Turns the answer of either source into prefs; anything missing or odd falls back to the default. */
export function normalizePrefs(raw: unknown): PlayPrefs {
  if (!raw || typeof raw !== 'object') return DEFAULT_PREFS;
  let o = raw as Record<string, unknown>;
  // `/Users/Me` nests it, the Swiftly route may nest it under `playback`.
  for (const k of ['Configuration', 'configuration', 'playback']) {
    const inner = o[k];
    if (inner && typeof inner === 'object') o = { ...o, ...(inner as Record<string, unknown>) };
  }
  const mode = String(pick(o, 'SubtitleMode') ?? '');
  const text = (k: string) => {
    const v = pick(o, k);
    return typeof v === 'string' ? v.trim() : '';
  };
  const flag = (k: string, fallback: boolean) => {
    const v = pick(o, k);
    return typeof v === 'boolean' ? v : fallback;
  };
  return {
    subtitleMode: MODES.find((m) => m.toLowerCase() === mode.toLowerCase()) ?? DEFAULT_PREFS.subtitleMode,
    subtitleLanguage: text('SubtitleLanguagePreference'),
    audioLanguage: text('AudioLanguagePreference'),
    playDefaultAudio: flag('PlayDefaultAudioTrack', DEFAULT_PREFS.playDefaultAudio),
    autoPlayNext: flag('EnableNextEpisodeAutoPlay', DEFAULT_PREFS.autoPlayNext)
  };
}

async function getJson(url: string): Promise<unknown> {
  const res = await fetch(url, { credentials: 'same-origin' });
  if (!res.ok) throw new Error(String(res.status));
  return res.json();
}

/**
 * The prefs of the signed-in user. First the Swiftly route (`/swiftly/v1/me/settings`), then the Jellyfin user
 * (`/Users/Me`, Configuration); when neither answers, the defaults. Never throws.
 */
export async function loadPlayPrefs(): Promise<PlayPrefs> {
  for (const url of [api('/me/settings'), new URL('../Users/Me', api('/')).href]) {
    try {
      return normalizePrefs(await getJson(url));
    } catch {
      /* try the next source */
    }
  }
  return DEFAULT_PREFS;
}
