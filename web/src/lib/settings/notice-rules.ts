// What a person may set for their notices: which rows there are, and the four values a row can have.
import type { NoticePref } from '../api/notices';
import { t } from '../i18n';
import type { SignName } from '../parts/Sign.svelte';

export type Say = 'both' | 'bell' | 'alert' | 'off';
export const SAYS = (): [Say, string][] => [['both', t('Glocke und Hinweis')], ['bell', t('Nur Glocke')], ['alert', t('Nur Hinweis')], ['off', t('Aus')]];
export const sayOf = (p: Pick<NoticePref, 'inbox' | 'alert'>): Say => (p.inbox ? (p.alert ? 'both' : 'bell') : p.alert ? 'alert' : 'off');
export const prefOf = (event: string, s: Say): NoticePref => ({ event, inbox: s === 'both' || s === 'bell', alert: s === 'both' || s === 'alert' });

export type NoticeRow = { event: string; n: SignName; title: string; /** the same about music: it follows this row */ also?: string };
export type NoticeGroup = { title: string; rows: NoticeRow[] };
/** The groups for this person: nothing about requests or problems where the server has none. Requests for films and for music share their rows. */
export function noticeGroups({ admin, requests, music = false }: { admin: boolean; requests: boolean; music?: boolean }): NoticeGroup[] {
  const asks = requests || music;
  const all: (NoticeGroup | false)[] = [
    asks && {
      title: t('Deine Anfragen'),
      rows: [
        { event: 'request_approved', also: 'music_request_approved', n: 'check', title: t('Freigegeben') },
        { event: 'request_available', also: 'music_request_available', n: 'playO', title: t('Jetzt da') },
        { event: 'request_declined', also: 'music_request_declined', n: 'close', title: t('Abgelehnt') },
        { event: 'request_failed', also: 'music_request_failed', n: 'warnO', title: t('Fehlgeschlagen') }
      ]
    },
    {
      title: asks ? t('Außerdem') : t('Mitteilungen'),
      rows: [
        { event: 'new_episode', n: 'series', title: t('Neue Folge') },
        ...(requests ? [{ event: 'issue_comment', n: 'bubble', title: t('Antwort auf ein Problem') } as const, { event: 'issue_resolved', n: 'check', title: t('Problem gelöst') } as const] : [])
      ]
    },
    admin && {
      title: t('Als Administrator'),
      rows: [
        ...(asks ? [{ event: 'request_pending', also: 'music_request_pending', n: 'requests', title: t('Neue Anfrage') } as const] : []),
        ...(requests ? [{ event: 'issue_created', n: 'report', title: t('Problem gemeldet') } as const] : []),
        { event: 'update_available', n: 'reload', title: t('Neue Version') }
      ]
    }
  ];
  return all.filter((g): g is NoticeGroup => !!g);
}
