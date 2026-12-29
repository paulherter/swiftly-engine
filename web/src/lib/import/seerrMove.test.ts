import { describe, expect, it } from 'vitest';
import { ApiError } from '../api/core';
import type { SeerrReport } from '../api/import';
import { hasWork, moveErrorText, problemText } from './seerrMove';

const c = { total: 0, created: 0, unchanged: 0, skipped: 0 };
const report = (o: Partial<SeerrReport> = {}): SeerrReport => ({
  dryRun: true, version: '2.7', users: { total: 0, matched: 0, byId: 0, byName: 0, unmatched: [], rightsSet: 0, rightsKept: 0, ownQuota: 0 },
  requests: { total: 0, created: 0, unchanged: 0, skippedNoUser: 0, skippedDuplicate: 0, byState: {} },
  servers: c, blocklist: c, issues: { ...c, comments: 0, commentsSkipped: 0 }, defaults: { rightsSet: false, quotaSet: false }, overrides: c, watchlist: c, sliders: c, notifications: c, problems: [], ...o
});

describe('seerr move', () => {
  it('says when Seerr refused the key', () => {
    expect(moveErrorText(new ApiError('server', 'seerr refused the api key', 'invalid'))).toMatch(/API(-Schlüssel| key)/);
  });
  it('knows an empty plan', () => {
    expect(hasWork(report())).toBe(false);
    expect(hasWork(report({ defaults: { rightsSet: true, quotaSet: false } }))).toBe(true);
    expect(problemText({ code: 'user_unmatched', subject: 'Kim' })).toContain('Kim');
  });
});
