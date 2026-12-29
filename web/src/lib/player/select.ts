// Which audio and subtitle track starts, after Jellyfin's rules for the user's settings (its MediaStreamSelector as
// documented behaviour, written fresh). Pure: the page hands in the tracks it can show and the prefs.
import type { PlanStream } from '../api/types';
import type { PlayPrefs } from './prefs';

const ISO3: Record<string, string> = {
  deu: 'de', ger: 'de', german: 'de', deutsch: 'de', eng: 'en', english: 'en', englisch: 'en', fra: 'fr', fre: 'fr', french: 'fr', französisch: 'fr', spa: 'es', spanish: 'es', ita: 'it',
  italian: 'it', jpn: 'ja', japanese: 'ja', por: 'pt', portuguese: 'pt', rus: 'ru', russian: 'ru', zho: 'zh', chi: 'zh', chinese: 'zh', kor: 'ko', korean: 'ko', nld: 'nl', dut: 'nl',
  dutch: 'nl', pol: 'pl', polish: 'pl', tur: 'tr', turkish: 'tr', swe: 'sv', swedish: 'sv', dan: 'da', danish: 'da', nor: 'no', norwegian: 'no', fin: 'fi', finnish: 'fi'
};

/** A language in any spelling ("de", "deu", "ger", "de-DE", "German") as its two-letter code; '' when empty. */
export function langCode(raw: string | undefined | null): string {
  const v = (raw ?? '').trim().toLowerCase();
  if (!v) return '';
  const base = v.split(/[-_]/)[0];
  return ISO3[v] ?? ISO3[base] ?? base;
}
const same = (a: string | undefined, b: string | undefined) => !!langCode(a) && langCode(a) === langCode(b);

const forced = (s: PlanStream) => s.isForced === true;
const first = (l: PlanStream[]) => l[0];

/**
 * The audio track to start. A file default beats the language wish only when the user asked for "play default audio
 * track"; otherwise the wished language comes first (its default-flagged track before the others), then the file's default,
 * then the first. `undefined` = no audio tracks.
 */
export function defaultAudio(audios: PlanStream[], p: Pick<PlayPrefs, 'audioLanguage' | 'playDefaultAudio'>): number | undefined {
  if (!audios.length) return undefined;
  const dflt = audios.find((a) => a.isDefault);
  if (p.playDefaultAudio && dflt) return dflt.index;
  const wished = p.audioLanguage ? audios.filter((a) => same(a.language, p.audioLanguage)) : [];
  if (wished.length) return (wished.find((a) => a.isDefault) ?? first(wished)).index;
  return (dflt ?? first(audios)).index;
}

/**
 * The subtitle track to start, or null for none. `subs` = only the tracks the browser can show. `audioLanguage` = language of
 * the audio track that plays. Modes: None = never; OnlyForced = forced tracks (wished language first); Default = tracks the file
 * flags default or forced (wished language first); Smart = the wished language only when the audio is in another language
 * (else just forced ones in the audio language); Always = the wished language, full track before forced, else any.
 */
export function defaultSubtitle(subs: PlanStream[], p: Pick<PlayPrefs, 'subtitleMode' | 'subtitleLanguage'>, audioLanguage: string | undefined): number | null {
  if (!subs.length || p.subtitleMode === 'None') return null;
  const wish = p.subtitleLanguage;
  const inWish = (s: PlanStream) => (wish ? same(s.language, wish) : false);
  const pickFrom = (l: PlanStream[]): number | null => {
    const w = l.filter(inWish);
    const best = w.length ? w : wish ? [] : l;
    return best.length ? (best.find((s) => s.isDefault) ?? first(best)).index : null;
  };
  const full = subs.filter((s) => !forced(s));
  switch (p.subtitleMode) {
    case 'OnlyForced': {
      const f = subs.filter(forced);
      return pickFrom(f) ?? (f.length ? first(f).index : null);
    }
    case 'Default': {
      const d = subs.filter((s) => s.isDefault || forced(s));
      return pickFrom(d) ?? (d.length ? first(d).index : null);
    }
    case 'Smart': {
      // Audio the user understands (the wished language, or any when no wish): only forced lines in that language.
      const understood = !wish || !audioLanguage || same(audioLanguage, wish);
      if (understood) {
        const f = subs.filter((s) => forced(s) && same(s.language, audioLanguage));
        return f.length ? first(f).index : null;
      }
      return pickFrom(full) ?? pickFrom(subs.filter(forced));
    }
    case 'Always': {
      return pickFrom(full) ?? pickFrom(subs.filter(forced)) ?? (subs.find((s) => s.isDefault) ?? first(full.length ? full : subs)).index;
    }
  }
  return null;
}

/**
 * What a progress report says about the subtitle: its track, -1 when the viewer switched subtitles off, or nothing when none
 * runs without a choice (the server would keep a -1 as "off" for the whole title).
 */
export function subtitleReport(shown: number | null, switchedOff: boolean): number | undefined {
  return shown ?? (switchedOff ? -1 : undefined);
}
