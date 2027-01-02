// What the server decided for a film and why, in one line.
import type { PlayDecision } from '../api/admin';
import { t } from '../i18n';

const METHOD: Record<string, string> = { original: 'Original', repacked: 'Neu verpackt', sound_converted: 'Ton-Transcoding', picture_converted: 'Transcoding', premade: 'Kleinere Kopie', refused: 'Nicht abgespielt' };
/** Why the film was not simply taken as it is, or was. */
const WHY: Record<string, string> = {
  no_limit: 'Passt so',
  fits_limit: 'Passt durch die Leitung',
  bitrate_too_high: 'Zu viel Datenrate',
  bitrate_unknown: 'Datenrate der Datei unbekannt',
  container_unsupported: 'Gerät kann das Dateiformat nicht',
  video_codec_unsupported: 'Gerät kann das Videoformat nicht',
  video_format_unsupported: 'Gerät kann das Videoformat nicht',
  audio_codec_unsupported: 'Gerät kann das Tonformat nicht',
  audio_format_unsupported: 'Gerät kann das Tonformat nicht',
  resolution_too_high: 'Bild ist zu groß für das Gerät',
  hdr_unsupported: 'Gerät kann kein HDR',
  audio_track_selected: 'Andere Tonspur gewählt',
  subtitle_extraction: 'Untertitel kommt aus der Datei',
  subtitle_burn_in: 'Untertitel steht im Bild',
  not_probed: 'Datei noch nicht untersucht',
  playback_failed: 'Lief im Browser nicht als Original',
  unknown: 'Grund unbekannt'
};
/** Why the server did not convert although it was needed. */
const BLOCK: Record<string, string> = {
  transcoding_off: 'Transcoding ist aus',
  transcoding_not_allowed: 'die Person darf kein Transcoding',
  no_transcoder: 'auf dem Server fehlt ffmpeg',
  dolby_vision_unconvertible: 'dieses Dolby Vision geht nicht',
  app_refuses_transcoding: 'die App will kein Transcoding',
  app_takes_no_stream: 'die App nimmt keinen Stream',
  no_device_profile: 'die App sagt nicht, was sie kann',
  no_free_slot: 'alle Plätze waren belegt'
};
const word = (list: Record<string, string>, k: string) => (Object.hasOwn(list, k) ? t(list[k]) : k);
const upper = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** What ran. */
export const ran = (d: Pick<PlayDecision, 'method' | 'originalTaken'>): string => (d.originalTaken ? t('Original') : word(METHOD, d.method));

/** Why, in one sentence. A word this page does not know yet is shown as it is. */
export function why(d: Pick<PlayDecision, 'reasons' | 'originalTaken'>): string {
  if (d.originalTaken) return t('App hat trotzdem das Original geholt');
  const block = d.reasons.find((r) => Object.hasOwn(BLOCK, r));
  const main = d.reasons.find((r) => !Object.hasOwn(BLOCK, r));
  if (block && main) return t('{why}, aber {block}', { why: word(WHY, main), block: word(BLOCK, block) });
  return block ? upper(word(BLOCK, block)) : main ? word(WHY, main) : '';
}
/** Who, with which app, and why. */
export const decisionLine = (d: PlayDecision): string => [d.user, d.app, why(d)].filter(Boolean).join(' · ');
