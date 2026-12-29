// Problem reports ("Probleme"): the built-in requests service's issue routes.
import { call, qs } from './core';
import type { Issue, IssueStatus } from '../issues';

export const issuesApi = {
  issues: (status?: IssueStatus) => call<{ issues: Issue[]; total: number }>('GET', `/requests/issues${qs({ status, limit: 200, sort: 'modified' })}`).then((r) => r.issues),
  reportIssue: (body: { kind: 'movie' | 'tv'; tmdbId: number; type: string; message: string; season: number; episode: number }) => call<Issue>('POST', '/requests/issues', body),
  commentIssue: (id: string, message: string) => call<Issue>('POST', `/requests/issues/${id}/comments`, { message }),
  resolveIssue: (id: string) => call<Issue>('POST', `/requests/issues/${id}/resolve`),
  reopenIssue: (id: string) => call<Issue>('POST', `/requests/issues/${id}/reopen`),
  deleteIssue: (id: string) => call<{ deleted: boolean }>('DELETE', `/requests/issues/${id}`)
};
