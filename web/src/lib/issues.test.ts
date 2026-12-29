import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import { canComment, canDelete, canSetStatus, cleanMessage, issueAccess, issueSub, issuesAny, reportBody, sortIssues, tmdbOf, ISSUE_MAX, type Issue } from './issues';

const base: Issue = { id: 'a', kind: 'tv', tmdbId: 1, title: 'T', type: 'audio', status: 'open', season: 0, episode: 0, userId: 'me', userName: 'Me', createdAt: 1, updatedAt: 1, comments: [] };

describe('access', () => {
  it('reads the perm bits', () => {
    expect(issueAccess(undefined)).toEqual({ create: false, view: false, manage: false });
    expect(issueAccess(4_194_304)).toEqual({ create: true, view: false, manage: false });
    expect(issueAccess(2_097_152)).toEqual({ create: false, view: true, manage: false });
    expect(issueAccess(1_048_576)).toEqual({ create: true, view: true, manage: true });
  });
  it('shows the pages for any issue right', () => {
    expect(issuesAny(issueAccess(0))).toBe(false);
    expect(issuesAny(issueAccess(2_097_152))).toBe(true);
  });
});

describe('report', () => {
  it('a movie never carries a season', () => {
    expect(reportBody('movie', 5, 'video', 'x', 2, 3)).toMatchObject({ season: 0, episode: 0 });
  });
  it('an episode needs its season', () => {
    expect(reportBody('tv', 5, 'audio', 'x', 0, 3)).toMatchObject({ season: 0, episode: 0 });
    expect(reportBody('tv', 5, 'audio', 'x', 2, 3)).toMatchObject({ season: 2, episode: 3 });
    expect(reportBody('tv', 5, 'audio', 'x', 2, Number.NaN)).toMatchObject({ season: 2, episode: 0 });
  });
  it('trims the message and refuses empty or too long', () => {
    expect(cleanMessage('  hi ')).toBe('hi');
    expect(cleanMessage('  ')).toBeNull();
    expect(cleanMessage('a'.repeat(ISSUE_MAX + 1))).toBeNull();
    expect(cleanMessage('😀'.repeat(ISSUE_MAX))).not.toBeNull();
  });
  it('finds the TMDB number', () => {
    expect(tmdbOf({ Tmdb: '603' })).toBe(603);
    expect(tmdbOf({ Imdb: 'tt1' })).toBeNull();
    expect(tmdbOf({ Tmdb: 'x' })).toBeNull();
    expect(tmdbOf(undefined)).toBeNull();
  });
});

describe('rows', () => {
  it('names type and place', () => {
    expect(issueSub({ type: 'video', season: 0, episode: 0 })).toBe(t('Bild'));
    expect(issueSub({ type: 'audio', season: 2, episode: 0 })).toBe(`${t('Ton')} · ${t('Staffel {s}', { s: 2 })}`);
    expect(issueSub({ type: 'subtitles', season: 2, episode: 5 })).toBe(`${t('Untertitel')} · ${t('Staffel {s}, Folge {e}', { s: 2, e: 5 })}`);
  });
  it('lists open first, newest change on top', () => {
    const l = sortIssues([{ ...base, id: 'r', status: 'resolved', updatedAt: 9 }, { ...base, id: 'o1', updatedAt: 2 }, { ...base, id: 'o2', updatedAt: 5 }]);
    expect(l.map((x) => x.id)).toEqual(['o2', 'o1', 'r']);
  });
});

describe('who may do what', () => {
  const user = issueAccess(4_194_304);
  const viewer = issueAccess(2_097_152);
  const mgr = issueAccess(1_048_576);
  it('the reporter answers and settles their own', () => {
    expect(canComment(base, 'me', user)).toBe(true);
    expect(canSetStatus(base, 'other', user)).toBe(false);
  });
  it('a viewer only reads', () => {
    expect(canComment(base, 'other', viewer)).toBe(false);
    expect(canDelete(base, 'other', viewer)).toBe(false);
  });
  it('a manager does everything', () => {
    expect(canSetStatus(base, 'x', mgr)).toBe(true);
    expect(canDelete({ ...base, comments: [{ id: 'c', userId: 'y', userName: '', message: '', createdAt: 1, updatedAt: 1 }] }, 'x', mgr)).toBe(true);
  });
  it('the reporter deletes only while nobody else wrote', () => {
    const c = (u: string) => ({ id: u, userId: u, userName: '', message: 'm', createdAt: 1, updatedAt: 1 });
    expect(canDelete({ ...base, comments: [c('me')] }, 'me', user)).toBe(true);
    expect(canDelete({ ...base, comments: [c('me'), c('mgr')] }, 'me', user)).toBe(false);
  });
});
