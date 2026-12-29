import { v1 } from '../api/client';
import { shelvesInBrowser } from './shelves';

const KEY = 'swiftly.books';
function stored(): boolean {
  if (!shelvesInBrowser) return false;
  try {
    return sessionStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

/** Whether this person has a books library (the nav entry "Bücher"). Until the server answered, the last known value of this tab counts, so the entry does not flash. */
class BooksFlag {
  available = $state(stored());
  async refresh() {
    if (!shelvesInBrowser) return;
    try {
      this.available = (await v1.libraries()).some((l) => l.kind === 'books');
      sessionStorage.setItem(KEY, this.available ? '1' : '0');
    } catch {
      /* offline or private mode: keep what is known */
    }
  }
}
export const booksFlag = new BooksFlag();
