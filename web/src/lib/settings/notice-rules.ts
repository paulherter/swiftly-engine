// What a person may set for their notices: a few topics, each with the events the server keeps behind it.
import type { NoticePref } from '../api/notices';
import { t } from '../i18n';
import type { SignName } from '../parts/Sign.svelte';

/** `here`: aloud once it is there, the steps before that only in the bell. `own`: a mixture of before, kept until the topic is changed. */
export type Say = 'on' | 'here' | 'bell' | 'off' | 'own';
type How = 'both' | 'bell' | 'alert' | 'off';
const howOf = (p: NoticePref): How => (p.inbox ? (p.alert ? 'both' : 'bell') : p.alert ? 'alert' : 'off');

export type NoticeTopic = {
  id: 'mine' | 'episodes' | 'problems' | 'asked' | 'reported' | 'version';
  n: SignName;
  title: string;
  /** the events that are said aloud by themselves */
  loud: string[];
  /** the ones that only stand in the bell by themselves */
  quiet?: string[];
};
export type NoticeGroup = { title?: string; rows: NoticeTopic[] };

/** The topics for this person: nothing about requests or problems where the server has none. Requests for films and for music share theirs. */
export function noticeGroups({ admin, requests, music = false }: { admin: boolean; requests: boolean; music?: boolean }): NoticeGroup[] {
  const asks = requests || music;
  const own: NoticeTopic[] = [{ id: 'episodes', n: 'series', title: t('Neue Folgen'), loud: ['new_episode'] }];
  if (asks)
    own.unshift({
      id: 'mine',
      n: 'requests',
      title: t('Meine Anfragen'),
      loud: ['request_available', 'music_request_available', 'delete_request_done', 'delete_request_declined'],
      quiet: ['request_approved', 'request_declined', 'request_failed', 'music_request_approved', 'music_request_declined', 'music_request_failed']
    });
  if (requests) own.push({ id: 'problems', n: 'bubble', title: t('Gemeldete Probleme'), loud: ['issue_resolved'], quiet: ['issue_comment'] });
  if (!admin) return [{ rows: own }];
  const boss: NoticeTopic[] = [{ id: 'version', n: 'reload', title: t('Neue Version'), loud: ['update_available'] }];
  if (requests) boss.unshift({ id: 'reported', n: 'report', title: t('Neue Probleme'), loud: ['issue_created'] });
  if (asks) boss.unshift({ id: 'asked', n: 'requests', title: t('Neue Anfragen'), loud: ['request_pending', 'music_request_pending', 'delete_request_pending'] });
  return [{ rows: own }, { title: t('Als Administrator'), rows: boss }];
}

const of = (r: NoticeTopic, prefs: NoticePref[], names = [...r.loud, ...(r.quiet ?? [])]) => prefs.filter((p) => names.includes(p.event)).map(howOf);
/** What a topic says now; null = this server knows none of its events. */
export function sayOf(r: NoticeTopic, prefs: NoticePref[]): Say | null {
  const all = of(r, prefs);
  if (!all.length) return null;
  const every = (list: How[], how: How) => list.every((x) => x === how);
  if (every(all, 'both')) return 'on';
  if (every(all, 'bell')) return 'bell';
  if (every(all, 'off')) return 'off';
  // As the server has it for everybody who never changed anything.
  if (r.quiet && every(of(r, prefs, r.loud), 'both') && every(of(r, prefs, r.quiet), 'bell')) return r.id === 'mine' ? 'here' : 'on';
  return 'own';
}
/** What is sent for a topic: only events this server knows. */
export const prefsFor = (r: NoticeTopic, s: Exclude<Say, 'own'>, prefs: NoticePref[]): NoticePref[] =>
  prefs
    .filter((p) => r.loud.includes(p.event) || r.quiet?.includes(p.event))
    .map(({ event }) => ({ event, inbox: s !== 'off', alert: s === 'on' || (s === 'here' && r.loud.includes(event)) }));

/** The values a topic can have. A mixture of before stands there as long as it is one. */
export const says = (r: NoticeTopic, now: Say): [Say, string][] => [
  ...(now === 'own' ? [['own', t('Eigene')] as [Say, string]] : []),
  ...((r.id === 'mine' ? [['on', t('Alle Schritte')], ['here', t('Wenn es da ist')]] : [['on', t('An')]]) as [Say, string][]),
  ['bell', t('Nur Glocke')],
  ['off', t('Aus')]
];
