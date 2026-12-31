import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { ApiError } from '../api/core';
import type { DeleteAnswer, DeleteFile, DeletePart, DeletePreview } from '../api/types';
import { DELETE_CODES } from '../i18n/delete';
import { en, lang } from '../i18n';
import { aboutPicked, allFacts, blocked, brokeByChange, bySeason, deleteWord, filesOf, firstPicked, flipSeason, foldersOf, goneText, isChange, kindsText, lastWord, leftFiles, leftOver, missingText, openFiles, partFacts, partName, pickedAfterChange, refusal, report, scaleOf, sentence, sharedText, staying, stayText, staysOf, tickOf, unlisted, usable, versionName, versionsText } from './delete-rules';

const GB = 1024 ** 3;
const part = (id: string, more: Partial<DeletePart> = {}): DeletePart => ({ id, season: null, quality: 'hd', picture: 'hd', service: 'Radarr', way: 'radarr', files: 1, episodes: 0, bytes: GB, downloads: [], requests: 0, requestIds: [], possible: true, why: null, code: null, values: null, stays: [], list: [], ...more });
const file = (id: string, more: Partial<DeleteFile> = {}): DeleteFile => ({ id, path: `${id}.srt`, kind: 'subtitle', needsTick: false, bytes: 1, count: 1, onlyWith: null, ...more });
const preview = (kind: 'movie' | 'series', parts: DeletePart[], more: Partial<DeletePreview> = {}): DeletePreview => ({ fingerprint: 'f', item: { id: 'x', kind, title: 'X' }, running: false, possible: true, why: null, code: null, values: null, parts, ...more });
const season = (n: number, more: Partial<DeletePart> = {}) => part(`s${n}${more.quality ?? ''}`, { season: n, service: 'Sonarr', files: 4, episodes: 4, ...more });
const facts = (l: DeletePart[]) => partFacts(l, scaleOf(preview('series', l)));
/** The words of the language this run is in. */
const say = (de: string, english: string) => (lang === 'de' ? de : english);

describe('the codes', () => {
  const table = readFileSync(new URL('../../../../docs/API.md', import.meta.url), 'utf8').split('<!-- delete codes -->')[1]!.split('<!-- /delete codes -->')[0]!;
  const rows = [...table.matchAll(/^\| `(\w+)` \| [^|]+ \| (.+?) \|$/gm)].map((m) => [m[1]!, m[2]!] as const);
  it('of the contract all have their German sentence and an English one with the same names', () => {
    expect(rows.length).toBe([...table.matchAll(/^\| `/gm)].length);
    expect(rows.length).toBeGreaterThan(40);
    expect(Object.fromEntries(Object.entries(DELETE_CODES).map(([c, [de]]) => [c, de]))).toEqual(Object.fromEntries(rows));
    const names = (s: string) => [...s.matchAll(/\{\w+\}/g)].map((m) => m[0]).sort();
    for (const [code, [de, english]] of Object.entries(DELETE_CODES)) {
      expect(english.length, code).toBeGreaterThan(5);
      expect(english, code).not.toBe(de);
      expect(names(english), code).toEqual(names(de));
      expect(en[de], code).toBe(english);
    }
  });
  it('fill in the names, seasons as words', () => {
    expect(sentence({ code: 'service_silent', values: { service: 'Radarr 4K' } }, null)).toBe(say('Radarr 4K antwortet nicht.', 'Radarr 4K is not answering.'));
    expect(sentence({ code: 'other_season', values: { seasons: [0, 2, 3] } }, null)).toContain(say('Specials, Staffel 2 und Staffel 3', 'Specials, Season 2 and Season 3'));
    expect(sentence({ code: 'delete_unfinished', values: { gone: 0, left: 3 } }, null)).toContain(': 0,');
  });
  it('say of a file that is left that it is there, never deleted alone', () => {
    expect(sentence({ code: 'version_left', values: { file: 'a.mkv' } }, null)).toBe(say('Gelöscht, aber „a.mkv“ liegt noch da. Zeigt die Mediathek die Datei nicht, lies sie neu ein.', 'Deleted, but “a.mkv” is still there. If the library does not show it, scan it again.'));
    expect(sentence({ code: 'file_place_unclear', values: { service: 'Radarr', file: 'a.mkv' } }, null)).toBe(say('Radarr nutzt für „a.mkv“ einen anderen Ordner. Deshalb wird nichts gelöscht.', 'Radarr uses another folder for “a.mkv”. So nothing is deleted.'));
  });
  it('that are new, or came without their names, show what the server wrote', () => {
    expect(sentence({ code: 'brand_new', values: null }, 'Etwas Neues.')).toBe('Etwas Neues.');
    expect(sentence({ code: 'service_gone', values: null }, 'Sonarr ist weg.')).toBe('Sonarr ist weg.');
    expect(sentence({ code: null, values: null }, null)).toBe('');
  });
  it('of a refusal say that nothing went; any other error stays as it is', () => {
    expect(refusal(new ApiError('server', 'x', 'delete_locked', 0, 400))).toMatch(/(freigegeben\. Es wurde nichts gelöscht\.|yet\. Nothing was deleted\.)$/);
    expect(refusal(new ApiError('server', 'Deshalb wird nichts gelöscht.', 'file_place_unclear', 0, 400)).match(/nichts gelöscht|nothing (is|was) deleted/gi)).toHaveLength(1);
    expect(refusal(new ApiError('server', 'not allowed', 'forbidden', 0, 403))).not.toMatch(/gelöscht|deleted/);
  });
  it('of a delete that runs already do not say that nothing went', () => {
    expect(refusal(new ApiError('server', 'x', 'delete_running', 0, 409))).toBe(say('Dieser Titel wird gerade gelöscht.', 'This title is being deleted right now.'));
  });
  it('of a file in another folder name both folders, once the server does', () => {
    const at = { service: 'Radarr', file: 'a.mkv', there: '/movies/A', here: '/media/films/A' };
    expect(foldersOf({ code: 'file_place_unclear', values: at })).toEqual([say('In Radarr: /movies/A', 'In Radarr: /movies/A'), say('In der Mediathek: /media/films/A', 'In the library: /media/films/A')]);
    expect(foldersOf({ code: 'file_place_unclear', values: { service: 'Radarr', file: 'a.mkv' } })).toEqual([]);
  });
});

describe('what is ticked', () => {
  it('a film starts with every part that can go, a series with none', () => {
    expect(firstPicked(preview('movie', [part('a'), part('b', { quality: '4k' }), part('c', { possible: false })]))).toEqual(['a', 'b']);
    expect(firstPicked(preview('series', [season(1), season(2)]))).toEqual([]);
  });
  it('from an open season that one is ticked, never one that is only asked for', () => {
    const d = preview('series', [season(1), season(2), season(2, { quality: '4k' }), season(3, { possible: false }), season(5, { files: 0, requests: 1 })]);
    expect(aboutPicked(d, { season: 2 })).toEqual(['s2', 's24k']);
    expect([3, 4, 5].map((season) => aboutPicked(d, { season }))).toEqual([[], [], []]);
    expect(aboutPicked(d, {})).toEqual([]);
  });
  it('from a request only its own quality is ticked, nothing when that has no files', () => {
    const show = preview('series', [season(1), season(2), season(2, { quality: '4k' }), season(3), season(3, { quality: '4k', files: 0, requests: 1 })]);
    expect([true, false].map((is4k) => aboutPicked(show, { season: 2, is4k }))).toEqual([['s24k'], ['s2']]);
    expect(aboutPicked(show, { season: 3, is4k: true })).toEqual([]);
    const film = preview('movie', [part('a'), part('b', { quality: '4k' })]);
    expect([true, false].map((is4k) => aboutPicked(film, { is4k }))).toEqual([['b'], ['a']]);
    expect(aboutPicked(film, {})).toEqual(['a', 'b']);
    expect(aboutPicked(preview('movie', [part('a')]), { is4k: true })).toEqual([]);
  });
  it('a season takes its normal and its 4K part, not one that can not go, and gives both back', () => {
    const l = [season(1), season(1, { quality: '4k' }), season(1, { id: 'no', possible: false })];
    expect(flipSeason(l, ['z'])).toEqual(['z', 's1', 's14k']);
    expect(flipSeason(l, ['z', 's1'])).toEqual(['z']);
  });
  it('after a change nothing stays ticked, not even what looks exactly as before', () => {
    const before = preview('series', [season(1), season(2), season(3)]);
    const now = preview('series', [season(1), season(2, { files: 5 }), season(3, { possible: false })]);
    expect(pickedAfterChange(before, now, ['s1', 's2', 's3'])).toEqual([]);
    const film = preview('movie', [part('a'), part('b', { quality: '4k' })]);
    expect(pickedAfterChange(film, film, ['a', 'b'])).toEqual([]);
    expect(pickedAfterChange(film, preview('movie', [part('a')]), ['a', 'b'])).toEqual([]);
  });
  it('the one version of a film stays ticked after a change, a version that was not ticked never gets a tick', () => {
    const film = preview('movie', [part('a'), part('b', { quality: '4k' })]);
    expect(pickedAfterChange(preview('movie', [part('a')]), preview('movie', [part('a', { files: 2, bytes: 2 * GB })]), ['a'])).toEqual(['a']);
    expect(pickedAfterChange(film, preview('movie', [part('a', { files: 2 })]), ['b'])).toEqual([]);
    expect(pickedAfterChange(film, preview('movie', [part('a', { files: 2 }), part('b')]), ['a'])).toEqual([]);
    expect(pickedAfterChange(preview('movie', [part('a')]), preview('movie', [part('a', { possible: false })]), ['a'])).toEqual([]);
  });
  it('a season is ticked, half ticked or not', () => {
    const l = [season(1), season(1, { quality: '4k' })];
    expect([[], ['s1'], ['s1', 's14k']].map((p) => tickOf(l, p))).toEqual([false, 'mixed', true]);
    expect(tickOf([season(1), season(1, { id: 'no', possible: false })], ['s1'])).toBe(true);
  });
});

describe('the words', () => {
  it('of the button name what goes and how much', () => {
    const film = preview('movie', [part('a'), part('b', { quality: '4k', bytes: 9 * GB })]);
    expect(deleteWord(film, ['a', 'b'])).toBe(say('Beide Fassungen löschen · 10 GB', 'Delete both versions · 10 GB'));
    expect(deleteWord(film, ['b'])).toBe(say('4K-Fassung löschen · 9 GB', 'Delete 4K version · 9 GB'));
    expect(deleteWord(film, [])).toBe(say('Löschen', 'Delete'));
    const show = preview('series', [season(1), season(1, { quality: '4k' }), season(2), season(3)]);
    expect(deleteWord(show, ['s2'])).toBe(say('Staffel 2 löschen · 1 GB', 'Delete Season 2 · 1 GB'));
    expect(deleteWord(show, ['s14k'])).toBe(say('Staffel 1 · 4K löschen · 1 GB', 'Delete Season 1 · 4K · 1 GB'));
    expect(deleteWord(show, ['s1', 's14k'])).toBe(say('Staffel 1 löschen · 2 GB', 'Delete Season 1 · 2 GB'));
    expect(deleteWord(show, ['s1', 's14k', 's2'])).toBe(say('2 Staffeln löschen · 3 GB', 'Delete 2 seasons · 3 GB'));
    expect(deleteWord(show, ['s1', 's14k', 's2', 's3'])).toBe(say('Ganze Serie löschen · 4 GB', 'Delete whole series · 4 GB'));
  });
  it('name the version while the other one of a season stays, before and after', () => {
    const show = preview('series', [1, 2, 3].flatMap((n) => [season(n), season(n, { quality: '4k' })]));
    const gone = (ids: string[]) => goneText(show, { done: true, text: null, code: null, values: null, stays: [], requests: 0, downloads: 0, itemGone: false, gone: [], left: [], parts: show.parts.filter((p) => ids.includes(p.id)).map((p) => ({ id: p.id, season: p.season, quality: p.quality, files: 4, bytes: GB, left: 0, why: null, code: null, values: null })) });
    const words: [string[], string, string][] = [
      [['s14k', 's24k'], say('4K von 2 Staffeln löschen · 2 GB', 'Delete 4K of 2 seasons · 2 GB'), say('4K von 2 Staffeln gelöscht', '4K of 2 seasons deleted')],
      [['s1', 's2'], say('Normal von 2 Staffeln löschen · 2 GB', 'Delete normal version of 2 seasons · 2 GB'), say('Normal von 2 Staffeln gelöscht', 'Normal version of 2 seasons deleted')],
      [['s1', 's14k', 's24k'], say('3 Fassungen löschen · 3 GB', 'Delete 3 versions · 3 GB'), say('3 Fassungen gelöscht', '3 versions deleted')],
      [['s1', 's14k', 's2', 's24k'], say('2 Staffeln löschen · 4 GB', 'Delete 2 seasons · 4 GB'), say('2 Staffeln gelöscht', '2 seasons deleted')]
    ];
    for (const [ids, button, note] of words) expect([deleteWord(show, ids), gone(ids)]).toEqual([button, note]);
    // A version that can not go stays, too; and two versions of three are not the season, nor both of a film.
    const held = preview('series', [season(1), season(1, { quality: '4k', possible: false }), season(2)]);
    expect(deleteWord(held, ['s1', 's2'])).toBe(say('Normal von 2 Staffeln löschen · 2 GB', 'Delete normal version of 2 seasons · 2 GB'));
    const three = [season(1), season(1, { id: 'kids', service: 'Sonarr Kinder' }), season(1, { quality: '4k' })];
    expect(deleteWord(preview('series', [...three, season(2)]), ['s1', 'kids'])).toBe(say('2 Fassungen löschen · 2 GB', 'Delete 2 versions · 2 GB'));
    expect(deleteWord(preview('movie', three.map((p) => ({ ...p, season: null }))), ['s1', 'kids'])).toBe(say('2 Fassungen löschen · 2 GB', 'Delete 2 versions · 2 GB'));
  });
  it('never say the whole series while a season can not go', () => {
    const show = preview('series', [season(1), season(2), season(3, { possible: false })]);
    expect(deleteWord(show, ['s1', 's2'])).toBe(say('2 Staffeln löschen · 2 GB', 'Delete 2 seasons · 2 GB'));
  });
  it('tell two services with the same version apart', () => {
    const l = [season(1), season(1, { id: 'q', service: 'Sonarr Kinder' })];
    expect(partName(l[1], l)).toBe(say('Staffel 1 · Normal · Sonarr Kinder', 'Season 1 · Normal · Sonarr Kinder'));
    expect(versionName(l[0], l)).toBe('Normal · Sonarr');
  });
  it('of a part name the download that ends, and one line counts the files that stay, also the ones without names', () => {
    const p = part('a', { files: 0, bytes: 0, downloads: [{ name: 'x', bytes: 1, progress: 4 }], stays: [{ name: 'a', code: 'foreign', values: null, text: '' }, { name: '…', code: 'more', values: { files: 7 }, text: '' }] });
    expect(facts([p])).toBe(say('1 Download wird abgebrochen', '1 download is cancelled'));
    expect(stayText(staysOf([p]))).toBe(say('8 Dateien bleiben', '8 files stay'));
  });
  it('of a season are its episodes and its size, both versions together', () => {
    const l = [season(1), season(1, { quality: '4k', bytes: 9 * GB, files: 5 })];
    expect(facts(l)).toBe(say('4 Folgen · 10 GB', '4 episodes · 10 GB'));
    expect(versionsText(l)).toBe('Normal + 4K');
    expect(versionsText([season(1), season(1, { service: 'Sonarr Kinder' })])).toBe(say('2 Fassungen', '2 versions'));
    const show = [...l, season(2)];
    expect(allFacts(show, scaleOf(preview('series', show)))).toBe(say('8 Folgen · 11 GB', '8 episodes · 11 GB'));
  });
  it('before the button: the requests that go, and that there is no way back', () => {
    const end = say('Lässt sich nicht rückgängig machen.', 'This cannot be undone.');
    const word = (l: DeletePart[]) => lastWord(l, l);
    expect(word([part('a')])).toBe(end);
    expect(word([part('a', { requests: 1, requestIds: ['x'] })])).toBe(`${say('1 Anfrage wird mit entfernt.', '1 request will be removed, too.')} ${end}`);
    expect(word([part('a', { requests: 1, requestIds: ['x'] }), part('b', { requests: 1, requestIds: ['y'] })])).toBe(`${say('2 Anfragen werden mit entfernt.', '2 requests will be removed, too.')} ${end}`);
  });
  it('a request over two seasons counts once, and only when nothing of it is left', () => {
    const end = say('Lässt sich nicht rückgängig machen.', 'This cannot be undone.');
    const one = `${say('1 Anfrage wird mit entfernt.', '1 request will be removed, too.')} ${end}`;
    const all = [season(1, { requests: 1, requestIds: ['x'] }), season(2, { requests: 2, requestIds: ['x', 'y'] }), season(3)];
    const [a, b, c] = all as [DeletePart, DeletePart, DeletePart];
    expect(lastWord(all, all)).toBe(`${say('2 Anfragen werden mit entfernt.', '2 requests will be removed, too.')} ${end}`);
    expect(lastWord([a, b], [a, { ...b, requestIds: ['x'] }, c])).toBe(`${say('2 Anfragen werden mit entfernt.', '2 requests will be removed, too.')} ${end}`);
    expect(lastWord([a, { ...b, requestIds: ['x'] }], [a, { ...b, requestIds: ['x'] }, c])).toBe(one);
    // It goes on for season 2.
    expect(lastWord([a], all)).toBe(end);
    expect(lastWord([b], all)).toBe(one);
  });
  it('seasons stand in order, the specials last', () => expect(bySeason([season(2), season(0), season(1)]).map((g) => g.season)).toEqual([1, 2, 0]));
  it('why nothing can go: the reason, the reasons of the parts, or that there is nothing', () => {
    expect(blocked(preview('movie', [part('a')]))).toBe('');
    expect(blocked(preview('movie', [], { possible: false, code: 'title_empty', why: 'x' }))).toBe(say('Von diesem Titel ist nichts mehr da.', 'Nothing of this title is left.'));
    const no = { possible: false, code: 'files_unknown', values: { service: 'Sonarr' }, why: 'x' };
    expect(blocked(preview('series', [season(1, no), season(2, no)], { possible: false }))).toBe(say('Sonarr kennt diese Dateien nicht. Lösch sie im Ordner selbst.', 'Sonarr does not know these files. Delete them in the folder yourself.'));
    // The server gives the whole title the reason of its first part.
    const away = { possible: false, code: 'file_not_seen', values: { file: 'Zwei.mkv' }, why: 'x' };
    expect(blocked(preview('series', [season(1, no), season(2, away)], { ...no }))).toMatch(/Sonarr.*Zwei\.mkv/);
    expect(blocked(preview('series', [], { possible: false }))).toBe(say('Dazu gibt es nichts zu löschen.', 'There is nothing to delete here.'));
  });
});

describe('the list of files', () => {
  it('holds every entry of the chosen parts once, by path', () => {
    const [a, b] = [part('a', { list: [file('z'), file('x')] }), part('b', { list: [file('x'), file('y')] })];
    expect(filesOf([a, b]).map((f) => f.id)).toEqual(['x', 'y', 'z']);
    expect(filesOf([a]).map((f) => f.id)).toEqual(['x', 'z']);
    expect(filesOf([])).toEqual([]);
  });
  it('asks for no tick where one chosen part surely owns the file, in either order', () => {
    const [hd, uhd] = [part('hd', { list: [file('x', { needsTick: true })] }), part('4k', { list: [file('x')] })];
    expect(openFiles([hd]).map((f) => f.id)).toEqual(['x']);
    expect([openFiles([uhd]), openFiles([hd, uhd]), openFiles([uhd, hd])]).toEqual([[], [], []]);
    expect(openFiles([hd, { ...uhd, list: hd.list }])).toHaveLength(1);
  });
  it('of a file over several parts counts it only with all of them, tick or not', () => {
    const l = [file('d', { kind: 'video', onlyWith: ['s1', 's2'] }), file('e', { needsTick: true, onlyWith: ['s1', 's2'] })];
    const [a, b, c] = [season(1, { list: l }), season(2, { list: l }), season(3)];
    expect([filesOf([a]), filesOf([b, c]), openFiles([a, c])]).toEqual([[], [], []]);
    expect([filesOf([a, b]).map((f) => f.id), openFiles([a, b]).map((f) => f.id)]).toEqual([['d', 'e'], ['e']]);
    // Without the field it goes with its part.
    const { onlyWith: _, ...old } = file('o');
    expect(filesOf([season(1, { list: [old] })])).toHaveLength(1);
  });
  it('is one line by kind; an unknown kind is another file', () => {
    const l = [file('m', { kind: 'video' }), file('a'), file('b'), file('p', { kind: 'picture' }), file('t', { kind: 'picture', count: null, bytes: null }), file('n', { kind: 'nfo' }), file('o', { kind: 'other' }), file('u', { kind: 'brand_new' }), file('f', { kind: 'folder' }), file('c', { kind: 'constructor' })];
    expect(kindsText(l, [], true)).toBe(say('Film, 2 Untertitel, 1 Bild, Vorschaubilder, 1 NFO-Datei, 4 andere Dateien', 'Movie, 2 subtitles, 1 picture, Preview pictures, 1 NFO file, 4 other files'));
    expect(kindsText(l.slice(0, 1), [], false)).toBe(say('1 Video', '1 video'));
    // Of another season, and it goes without a tick: the short line names it.
    const info = (i: number) => file(`i${i}`, { kind: 'season_info', path: `Season 0${i}/season.nfo` });
    expect(kindsText([l[0]!, l[1]!, info(2), info(3)], [season(1, { episodes: 8 })], false)).toBe(say('8 Folgen, 1 Untertitel, 2 Staffel-Infos', '8 episodes, 1 subtitle, 2 season infos'));
    expect(kindsText([info(2)], [], false)).toBe(say('1 Staffel-Info', '1 season info'));
    expect(kindsText([l[0]!, { ...l[0]!, id: 'm2' }], [], true)).toBe(say('2 Videos', '2 videos'));
    expect([missingText(1), missingText(2)]).toEqual([say('Noch 1 Datei anhaken', '1 file left to tick'), say('Noch 2 Dateien anhaken', '2 files left to tick')]);
  });
  it('calls the videos what the rows above call them', () => {
    const v = (n: number) => Array.from({ length: n }, (_, i) => file(`v${i}`, { kind: 'video' }));
    expect(kindsText([...v(8), file('a')], [season(1, { episodes: 8 })], false)).toBe(say('8 Folgen, 1 Untertitel', '8 episodes, 1 subtitle'));
    // Two versions of an episode are one episode, two episodes in one file are two.
    expect(kindsText(v(2), [season(1, { id: 'a', episodes: 1 }), season(1, { id: 'b', quality: '4k', episodes: 1 })], false)).toBe(say('1 Folge', '1 episode'));
    expect(kindsText(v(1), [season(1, { episodes: 2 })], false)).toBe(say('2 Folgen', '2 episodes'));
    expect(kindsText(v(2), [season(0, { episodes: 0 })], false)).toBe(say('2 Videos', '2 videos'));
    expect(kindsText(v(2), [part('hd'), part('4k')], true)).toBe(say('2 Fassungen', '2 versions'));
    // A version in two files is not two versions.
    expect(kindsText(v(3), [part('hd', { files: 2 }), part('4k')], true)).toBe(say('3 Videos', '3 videos'));
    expect(kindsText(v(2), [part('hd', { files: 2 })], true)).toBe(say('2 Videos', '2 videos'));
  });
  it('that is not there locks everything instead of falling over', () => {
    const old = { ...part('a'), list: undefined };
    const d = usable(preview('movie', [old, part('b')]));
    expect([d.possible, d.parts]).toEqual([false, []]);
    expect(blocked(d)).toBe(say('Dieser Server zeigt noch nicht, welche Dateien mitgehen. Aktualisier ihn erst.', 'This server does not show yet which files go with it. Update it first.'));
    // A part that can not go anyway keeps its reason, and with a list everything stays as it came.
    const shut = preview('movie', [{ ...old, possible: false, code: 'hidden' }, part('b')]);
    expect(usable(shut)).toEqual(shut);
  });
  it('never lets a tick confirm another film file', () => {
    const d = usable(preview('movie', [part('a', { list: [file('v', { path: 'B.mkv', kind: 'video', needsTick: true })] }), part('b', { list: [file('w', { kind: 'video' })] })]));
    expect(d.parts.map((p) => [p.possible, p.code])).toEqual([[false, 'file_beside_unsafe'], [true, null]]);
    expect(sentence(d.parts[0]!, null)).toContain('B.mkv');
    // An extra has a tick of its own, and only what the server calls one: the folder in its path says nothing here.
    const of = (more: Partial<DeleteFile>) => usable(preview('series', [part('s', { list: [file('x', { path: 'extras/B.mkv', kind: 'video', needsTick: true, ...more })] })])).parts[0]!.possible;
    expect([of({ extra: true }), of({ trailer: true }), of({ extra: false, trailer: false }), of({})]).toEqual([true, true, false, false]);
  });
  it('that changed is said with the name of the file, or without one when it is only missing', () => {
    const e = (values: Record<string, unknown> | null) => refusal(new ApiError('server', 'x Es wurde nichts gelöscht.', 'list_changed', 0, 409, values ?? undefined));
    expect(e({ file: 'n.srt' })).toBe(say('Im Ordner liegt jetzt etwas anderes als in der Liste: „n.srt“. Sieh sie dir noch mal an. Es wurde nichts gelöscht.', 'The folder no longer matches the list: “n.srt”. Take another look. Nothing was deleted.'));
    for (const v of [{ file: null }, null]) expect(e(v)).toBe(say('Im Ordner liegt jetzt etwas anderes als in der Liste. Es wurde nichts gelöscht.', 'The folder no longer matches the list. Nothing was deleted.'));
    expect(['list_changed', 'delete_changed', 'list_unconfirmed', 'service_gone', null].map(isChange)).toEqual([true, true, true, false, false]);
  });
});

describe('files that stay', () => {
  const both = (n: number) => ({ name: 'S01E06-S02E01.mkv', code: 'other_season', values: { seasons: [n] }, text: '' });
  it('a double episode is said at its season while the other one is not ticked', () => {
    const [a, b] = [season(1, { stays: [both(2)] }), season(2, { stays: [both(1)] })];
    expect(sharedText([a], [a])).toBe(say('1 Datei bleibt, darin steckt auch Staffel 2.', '1 file stays, it also holds Season 2.'));
    expect([sharedText([b], [a]), sharedText([a], [a, b]), sharedText([a], [])]).toEqual(['', '', '']);
  });
  it('stand there once, the ones without names added up', () => {
    const more = (files: number) => ({ name: '…', code: 'more', values: { files }, text: '' });
    const l = staysOf([season(1, { stays: [both(2), more(3)] }), season(2, { stays: [both(1), more(3)] })]);
    expect(l.map((s) => [s.name, s.values?.files])).toEqual([['S01E06-S02E01.mkv', undefined], ['…', 6]]);
  });
  it('a double episode of the same name in 4K is another file', () => {
    const l = [season(1, { stays: [both(2)] }), season(1, { quality: '4k', stays: [both(2)] }), season(2, { stays: [both(1)] }), season(2, { quality: '4k', stays: [both(1)] })];
    const chosen = l.slice(0, 3);
    expect(staying(chosen).length).toBe(1);
    expect(sharedText(l.slice(0, 2), chosen)).toBe(say('1 Datei bleibt, darin steckt auch Staffel 2.', '1 file stays, it also holds Season 2.'));
    expect(staying(l).length).toBe(0);
  });
  it('in the answer: a file over three seasons counts once, two files of one name count twice', () => {
    const of = (...seasons: number[]) => ({ name: 'S01E08-S03E01.mkv', code: 'other_season', values: { seasons }, text: 'x' });
    const left = { name: 'S01E09.mkv', code: 'unread', values: null, text: 'x' };
    const show = preview('series', [season(1, { stays: [of(2, 3)] }), season(2, { stays: [of(1, 3)] }), season(3, { stays: [of(1, 2)] })]);
    const line = (n: number) => ({ id: `s${n}`, season: n, quality: 'hd' as const, files: 4, bytes: GB, left: 0, why: null, code: null, values: null });
    const a: DeleteAnswer = { done: true, text: null, code: null, values: null, parts: [line(1), line(2)], stays: [of(2, 3), of(1, 3), left, left], requests: 0, downloads: 0, itemGone: false, gone: [], left: [] };
    expect(leftOver(show, a).map((s) => s.code)).toEqual(['other_season', 'unread', 'unread']);
    expect(goneText(show, a)).toBe(say('2 Staffeln gelöscht, 3 Dateien bleiben', '2 seasons deleted, 3 files stay'));
    // One the preview did not know is told, too.
    expect(leftOver(preview('series', [season(1), season(2)]), a)).toHaveLength(3);
  });
  it('a double episode goes along once every season in it is ticked, and never stands on both sides', () => {
    const list = [file('d', { path: 'S01E06-S02E01.mkv', kind: 'video', onlyWith: ['s1', 's2'] })];
    const [a, b] = [season(1, { stays: [both(2)], list }), season(2, { stays: [both(1)], list })];
    for (const one of [a, b]) expect([filesOf([one]).length, staying([one]).length]).toEqual([0, 1]);
    expect([filesOf([a, b]).map((f) => f.path), staying([a, b])]).toEqual([['S01E06-S02E01.mkv'], []]);
  });
});

describe('the answer', () => {
  const show = preview('series', [season(1), season(2), season(3)]);
  const line = (id: string, n: number, more: object = {}) => ({ id, season: n, quality: 'hd' as const, files: 4, bytes: GB, left: 0, why: null, code: null, values: null, ...more });
  const answer = (more: Partial<DeleteAnswer>): DeleteAnswer => ({ done: true, text: null, code: null, values: null, parts: [], stays: [], requests: 0, downloads: 0, itemGone: false, gone: [], left: [], ...more });
  it('names what is gone', () => {
    expect(goneText(show, answer({ itemGone: true, parts: [line('s1', 1), line('s2', 2), line('s3', 3)] }))).toBe(say('Serie gelöscht', 'Series deleted'));
    expect(goneText(show, answer({ parts: [line('s2', 2)] }))).toBe(say('Staffel 2 gelöscht', 'Season 2 deleted'));
    expect(goneText(show, answer({ parts: [line('s1', 1), line('s2', 2)] }))).toBe(say('2 Staffeln gelöscht', '2 seasons deleted'));
  });
  it('says that a file with an episode of another season is still there', () => {
    const both = { name: 'S01E06-S02E03.mkv', code: 'other_season', values: { seasons: [2] }, text: 'x' };
    expect(goneText(show, answer({ parts: [line('s1', 1)], stays: [both] }))).toBe(say('Staffel 1 gelöscht, 1 Datei bleibt', 'Season 1 deleted, 1 file stays'));
  });
  it('says of what was confirmed and still lies there, and of what went without being in the list', () => {
    const lies = { path: 'Subs/a.srt', kind: 'subtitle', code: 'left_there', values: null, text: 'Liegt noch da.' };
    const went = [{ path: 'a.mkv', kind: 'video', listed: true }, { path: 'b.srt', kind: 'subtitle', listed: false }];
    const a = answer({ parts: [line('s1', 1)], left: [lies], gone: went });
    expect([leftFiles(a), unlisted(a)]).toEqual([['Subs/a.srt'], ['b.srt']]);
    expect(goneText(show, a)).toBe(say('Staffel 1 gelöscht, 1 Datei liegt noch da, 1 Datei ist weg, die nicht in der Liste stand', 'Season 1 deleted, 1 file is still there, 1 file is gone that was not in the list'));
    expect(goneText(show, answer({ parts: [line('s1', 1)], gone: went.slice(0, 1) }))).toBe(say('Staffel 1 gelöscht', 'Season 1 deleted'));
  });
  it('does not call the film deleted while its other version lies in another library', () => {
    const film = preview('movie', [part('a'), part('b', { quality: '4k', picture: '4k' })]);
    const one = { ...line('a', 1), season: null };
    expect(goneText(film, answer({ itemGone: true, parts: [one] }))).toBe(say('Normale Fassung gelöscht', 'Normal version deleted'));
    expect(goneText(film, answer({ itemGone: true, parts: [one, { ...one, id: 'b' }] }))).toBe(say('Film gelöscht', 'Movie deleted'));
  });
  it('does not call the title deleted while another service still looks for it', () => {
    const film = preview('movie', [part('a'), part('b', { quality: '4k', files: 0, bytes: 0, watched: true, service: 'Radarr 4K' })]);
    expect(goneText(film, answer({ itemGone: true, parts: [{ ...line('a', 1), season: null }] }))).toBe(say('Normale Fassung gelöscht', 'Normal version deleted'));
    const next = preview('series', [season(1), season(2, { files: 0, episodes: 0, bytes: 0, watched: true })]);
    expect(goneText(next, answer({ itemGone: true, parts: [line('s1', 1)] }))).toBe(say('Staffel 1 gelöscht', 'Season 1 deleted'));
    expect(facts([next.parts[1]!])).toBe(say('In Sonarr noch angehakt', 'Still monitored in Sonarr'));
    expect(facts([season(1, { watched: true })])).not.toMatch(/sucht|looking/);
  });
  it('says that a service searches only while it does, and ends its tick by its name', () => {
    const empty = { files: 0, episodes: 0, bytes: 0, list: [], watched: true };
    const [here, five, six] = [season(1), season(5, empty), season(6, empty)];
    expect(facts([{ ...five, searching: true }])).toBe(say('Noch nichts da, Sonarr sucht danach', 'Nothing here yet, Sonarr is looking for it'));
    expect(facts([{ ...five, searching: true, requests: 1 }])).toBe(say('Nur angefragt', 'Only requested'));
    expect(facts([{ ...five, watched: false }])).toBe('');
    const show = preview('series', [here, five, six]);
    const off = say('In Sonarr abhaken', 'Stop monitoring in Sonarr');
    expect([deleteWord(show, ['s5']), deleteWord(show, ['s5', 's6'])]).toEqual([off, off]);
    expect(lastWord([five], show.parts)).toBe('');
    expect(goneText(show, answer({ parts: [line('s5', 5, { files: 0, bytes: 0 })] }))).toBe(say('In Sonarr abgehakt', 'No longer monitored in Sonarr'));
    // With files, a request or a download it is more than that.
    expect(deleteWord(show, ['s1', 's5'])).not.toBe(off);
    expect(deleteWord(preview('series', [here, { ...five, requests: 1 }]), ['s5'])).not.toBe(off);
    expect(lastWord([here, five], show.parts)).not.toBe('');
  });
  it('never says a season is gone while the file it shares with another one is there', () => {
    const both = (n: number) => ({ name: 'S01E02-S02E01.mkv', code: 'other_season', values: { seasons: [n] }, text: 'x' });
    const two = preview('series', [season(1, { stays: [both(2)] }), season(2, { files: 0, episodes: 0, bytes: 0, stays: [both(1)] })]);
    const why = { code: 'file_still_there', values: { file: 'S01E02-S02E01.mkv', service: 'Sonarr' }, why: 'x' };
    const first = line('s1', 1, { files: 1, left: 1, ...why });
    const l = report(two, answer({ done: false, stays: [both(2)], parts: [first, line('s2', 2, { files: 0, bytes: 0, left: 1, ...why })] }));
    expect(l[1]!.gone).toBe('');
    expect(l[1]!.left).toContain(say('Nicht weg: 1 Datei.', 'Not gone: 1 file.'));
    // A server that does not count it with season 2 names it among what stays.
    const old = report(two, answer({ done: false, stays: [both(2)], parts: [first, line('s2', 2, { files: 0, bytes: 0 })] }));
    expect(old[1]!.gone).toBe('');
    expect(old[1]!.left).toContain(say('Darin steckt auch Staffel 1', 'It also holds Season 1'));
  });
  it('that broke off names each part: gone, half gone, not gone', () => {
    const l = report(show, answer({ done: false, parts: [line('s1', 1), line('s2', 2, { files: 1, left: 3, code: 'service_gone', values: { service: 'Sonarr' }, why: 'x' }), line('s3', 3, { files: 0, bytes: 0, left: 4 })] }));
    expect(l.map((x) => [x.gone, x.left])).toEqual([
      [say('Weg: 4 Dateien · 1 GB', 'Gone: 4 files · 1 GB'), ''],
      [say('Weg: 1 Datei · 1 GB', 'Gone: 1 file · 1 GB'), say('Nicht weg: 3 Dateien. Sonarr antwortet nicht mehr.', 'Not gone: 3 files. Sonarr no longer answers.')],
      ['', say('Nicht weg: 4 Dateien.', 'Not gone: 4 files.')]
    ]);
  });
});

describe('the sizes', () => {
  const number = (text: string) => {
    const [, n = '0'] = /([\d.,]+) (?:GB|MB|TB)$/.exec(text) ?? [];
    return Number(lang === 'de' ? n.replaceAll('.', '').replace(',', '.') : n.replaceAll(',', ''));
  };
  it('of two versions add up on the button', () => {
    const film = preview('movie', [part('a', { bytes: 3_400_000_000 }), part('b', { quality: '4k', bytes: 18_000_000_000 })]);
    const amount = scaleOf(film);
    expect(film.parts.map((p) => amount([p]))).toEqual(lang === 'de' ? ['3,2 GB', '16,8 GB'] : ['3.2 GB', '16.8 GB']);
    expect(deleteWord(film, ['a', 'b'])).toBe(say('Beide Fassungen löschen · 20,0 GB', 'Delete both versions · 20.0 GB'));
  });
  it('from 1000 GB on are in TB with one decimal, below it as before', () => {
    const show = preview('series', [season(1, { bytes: 7987 * GB }), season(2, { bytes: 999.9 * GB }), season(3, { bytes: 1000 * GB })]);
    const amount = scaleOf(show);
    expect(show.parts.map((p) => amount([p]))).toEqual(lang === 'de' ? ['7,8 TB', '999,9 GB', '1,0 TB'] : ['7.8 TB', '999.9 GB', '1.0 TB']);
    expect(amount(show.parts)).toBe(say('9,8 TB', '9.8 TB'));
  });
  it('add up as they are read: versions to seasons, seasons to "Alle", and what is ticked to the button', () => {
    let seed = 7;
    const next = () => (seed = (seed * 48271) % 2147483647) / 2147483647;
    for (let round = 0; round < 400; round++) {
      const top = [2e8, 5e9, 6e10, 9e11][round % 4]!;
      const l = Array.from({ length: 1 + Math.floor(next() * 30) }, (_, i) => [season(i + 1, { bytes: Math.floor(next() ** 3 * top) }), ...(next() > 0.4 ? [season(i + 1, { quality: '4k', bytes: Math.floor(next() * top) })] : [])]).flat();
      const show = preview('series', l);
      const amount = scaleOf(show);
      const near = (whole: string, of: string[]) => {
        const say = `${whole} = ${of.join(' + ')}`;
        // Below 1000 GB everything adds up. Above, each number in TB is rounded to a tenth for itself.
        if (!/ TB$/.test(whole)) return expect(number(whole), say).toBeCloseTo(of.reduce((n, x) => n + number(x), 0), 5);
        const tb = (x: string) => (/ TB$/.test(x) ? number(x) : number(x) / 1024);
        const off = 0.05 * (1 + of.filter((x) => / TB$/.test(x)).length);
        expect(Math.abs(tb(whole) - of.reduce((n, x) => n + tb(x), 0)), say).toBeLessThan(off + 1e-6);
      };
      const rows = bySeason(l).map((g) => (near(amount(g.parts), g.parts.map((p) => amount([p]))), amount(g.parts)));
      near(allFacts(l, amount), rows);
      const picked = l.filter(() => next() > 0.5);
      if (picked.length) near(deleteWord(show, picked.map((p) => p.id)), picked.map((p) => amount([p])));
      expect(l.every((p) => (p.bytes > 0) === (number(amount([p])) > 0))).toBe(true);
    }
  });
});
