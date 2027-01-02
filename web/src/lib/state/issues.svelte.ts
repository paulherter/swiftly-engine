import { v1 } from '../api/client';
import { issueAccess, type IssueAccess } from '../issues';

const NONE: IssueAccess = { create: false, view: false, manage: false };

/** What this person may do with problem reports (from the `perm` bits of GET /requests/rights); nothing until known. */
class IssueRights {
  access = $state<IssueAccess>(NONE);
  ready = $state(false);
  /** May ask for titles; true while the server has not said otherwise. */
  request = true;
  private run: Promise<void> | null = null;
  /** Asks once per page load; `again` asks anew (after a sign-in change). */
  load(again = false): Promise<void> {
    if (again || !this.run) {
      this.run = v1.rights().then(
        (r) => {
          this.access = issueAccess(r.perm);
          this.request = r.request;
          this.ready = true;
        },
        () => {
          this.run = null;
        }
      );
    }
    return this.run;
  }
}
export const issueRights = new IssueRights();
