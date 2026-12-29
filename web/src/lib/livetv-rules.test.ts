import { describe, expect, it } from 'vitest';
import type { LiveGuide } from './api/admin';
import { ApiError } from './api/core';
import { t } from './i18n';
import { ago, guideChains, healthLine, liveError, sourceLabel, sourceState, stillReading, channelNotes, guideProblem, readError, sourceProblem } from './livetv-rules';

const g = (id: string, fallbackOf: string | null, position: number): LiveGuide => ({
  id, name: id, source: 'https://x.test/a.xml', refreshMinutes: 360, lastOk: null, lastError: null, programs: 0, preset: null, fallbackOf, position, minChannels: 1
});

describe('live tv rules', () => {
  it('chains fallbacks under their primary in the server order', () => {
    const chains = guideChains([g('b2', 'a', 2), g('a', null, 0), g('c', null, 0), g('b1', 'a', 1)]);
    expect(chains.map((c) => c.primary.id)).toEqual(['a', 'c']);
    expect(chains[0].fallbacks.map((f) => f.id)).toEqual(['b1', 'b2']);
    expect(chains[1].fallbacks).toEqual([]);
  });
  it('shows only the host of an address and never a query', () => {
    expect(sourceLabel('https://user:pw@epg.example.org:8443/a.xml?token=1')).toBe('epg.example.org:8443');
    // As the server sends it.
    expect(sourceLabel('https://epg.example.org:8443/…')).toBe('epg.example.org:8443');
    expect(sourceLabel('/config/livetv/list.m3u')).toBe('list.m3u');
    expect(sourceLabel('preset:oeffentlich-rechtlich')).toBe(t('Eingebaute Liste'));
  });
  it('words the time since a read', () => {
    const now = 10_000_000_000;
    expect(ago(now - 5_000, now)).toBe(t('gerade eben'));
    expect(ago(now - 5 * 60_000, now)).toBe(t('vor {n} Min.', { n: 5 }));
    expect(ago(now - 3 * 3_600_000, now)).toBe(t('vor {n} Std.', { n: 3 }));
    expect(ago(now - 72 * 3_600_000, now)).toBe(t('vor {n} Tagen', { n: 3 }));
  });
  it('tells pending, ok and error rows apart and keeps the server error line', () => {
    expect(sourceState(null, null, 1).kind).toBe('pending');
    expect(sourceState(1, null, 2).kind).toBe('ok');
    expect(sourceState(1, 'the playlist did not answer', 2)).toEqual({ kind: 'error', text: 'the playlist did not answer' });
  });
  it('sums the health counts and says nothing when nothing is known', () => {
    expect(healthLine({ ok: 15, dead: 1, geo: 2, unknown: 0, checkedAt: 1, notes: [] })).toBe(`${t('{n} antworten', { n: 15 })} · ${t('{n} antworten nicht', { n: 1 })} · ${t('{n} nur in Deutschland', { n: 2 })}`);
    expect(healthLine({ ok: 0, dead: 0, geo: 0, unknown: 0, checkedAt: null, notes: [] })).toBe('');
  });
  it('knows a source that is still being read', () => {
    expect(stillReading([{ lastOk: null, lastError: null }])).toBe(true);
    expect(stillReading([{ lastOk: 1, lastError: null }, { lastOk: null, lastError: 'x' }])).toBe(false);
  });
  it('does not wait for a fallback that was never needed', () => {
    expect(stillReading([{ ...g('a', null, 0), lastOk: 1 }, g('b', 'a', 1)])).toBe(false);
    expect(stillReading([g('a', null, 0), g('b', 'a', 1)])).toBe(true);
  });
  it('says that a source does not answer only when it does not', () => {
    const says = (error: string, text: string) => expect(readError(error)).toBe(t(text));
    says('not reachable: error sending request', 'Antwortet nicht');
    says('the server answered 502', 'Antwortet nicht');
    says('the server answered 401', 'Zugang abgelehnt');
    says('the server answered 404', 'Adresse nicht gefunden');
    says('the file does not exist', 'Datei nicht gefunden');
    says('the playlist has no channels', 'Enthält keine Sender');
    says('the guide is older than 24 hours', 'Enthält kein aktuelles Programm');
    says('this is not an XMLTV file', 'Nicht lesbar');
    says('task failed', 'Hat nicht geklappt');
  });
  it('says that a guide was read and has nothing current', () => {
    expect(guideProblem({ ...g('a', null, 0), lastOk: 1, programs: 0 })).toBe(t('Enthält kein aktuelles Programm'));
    expect(guideProblem({ ...g('a', null, 0), lastOk: 1, programs: 3 })).toBe('');
    // Not read yet, and a fallback nobody needed.
    expect(guideProblem({ ...g('a', 'b', 1), lastOk: null, programs: 0 })).toBe('');
  });
  it('words failures', () => {
    expect(liveError(new ApiError('offline', 'x'))).toBe(t('Keine Verbindung. Versuch es gleich noch mal.'));
    // Never the English note of the server.
    expect(liveError(new ApiError('server', 'source: the source address is not allowed'))).toBe(t('Diese Adresse geht nicht.'));
    expect(liveError(new ApiError('server', 'source: the file does not exist'))).toBe(t('Datei nicht gefunden'));
    expect(liveError(new ApiError('server', 'source: use an address starting with http:// or https://, or a full file path'))).toBe(t('Die Adresse beginnt mit http:// oder https://.'));
    expect(liveError(new ApiError('server', 'source: use the address of the tuner, like 192.168.1.50'))).toBe(t('Trag die Adresse des Tuners ein, zum Beispiel 192.168.1.50.'));
    // A changed source is read before it is saved: the reason, and that nothing changed.
    const kept = (why: string) => t('{why}. Es bleibt alles, wie es war.', { why });
    expect(liveError(new ApiError('server', 'source: the server answered 401'))).toBe(kept(t('Zugang abgelehnt')));
    expect(liveError(new ApiError('server', 'source: not reachable: error sending request'))).toBe(kept(t('Antwortet nicht')));
    expect(liveError(new ApiError('server', 'source: the playlist has no channels'))).toBe(kept(t('Enthält keine Sender')));
    expect(liveError(new ApiError('server', 'source: the guide has nothing current'))).toBe(kept(t('Enthält kein aktuelles Programm')));
    expect(liveError(new ApiError('server', 'source: this tuner is there already'))).toBe(t('Diesen Tuner gibt es schon.'));
    expect(liveError(new ApiError('server', 'source: the whole address is needed, not the shortened one'))).toBe(t('Gib die ganze Adresse ein.'));
    expect(liveError(new Error('boom'))).toBe(t('Das hat nicht geklappt. Versuch es noch mal.'));
  });
});

describe('the page in the settings', () => {
  const tuner = (...notes: [string, string][]) => ({ health: { ok: 0, dead: 0, geo: 0, unknown: 0, checkedAt: null, notes: notes.map(([name, note]) => ({ name, note, health: 'dead' })) } });
  it('says one note once, with every channel it is about', () => {
    const rows = channelNotes([tuner(['A', 'SD only'], ['B', 'SD only']), tuner(['A', 'SD only'], ['C', 'Silent'])]);
    expect(rows.map((r) => [r.note, r.names])).toEqual([['SD only', ['A', 'B']], ['Silent', ['C']]]);
  });
  it('takes an address or a file of the server', () => {
    expect(sourceProblem('http://192.0.2.10:5004')).toBeUndefined();
    expect(sourceProblem('/config/tv.m3u')).toBeUndefined();
    expect(sourceProblem('example.com/tv.m3u')).toBeTruthy();
    expect(sourceProblem('hdhomerun:192.0.2.10')).toBeUndefined();
    expect(sourceProblem('hdhomerun:192.0.2.10', true)).toBeTruthy();
  });
});
