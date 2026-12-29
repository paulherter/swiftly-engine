import { noticesApi } from '../api/notices';

/** The unread count of the bell. Asked on page load, when the tab comes back and once a minute; a failed ask keeps the old number. */
class NoticeCount {
  unread = $state(0);
  async refresh(): Promise<void> {
    try {
      this.unread = await noticesApi.unread();
    } catch {
      /* the bell stays as it was */
    }
  }
  set(n: number): void {
    this.unread = Math.max(0, n);
  }
}
export const noticeCount = new NoticeCount();
