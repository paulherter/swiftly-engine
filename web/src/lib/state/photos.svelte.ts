import { v1 } from '../api/client';
import { shelvesInBrowser } from './shelves';

const KEY = 'swiftly.photos';
function stored(): boolean {
  if (!shelvesInBrowser) return false;
  try {
    return sessionStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

/** Whether this person has a photo library (the nav entry "Fotos"). Until the server answered, the last known value of this tab counts, so the entry does not flash. */
class PhotosFlag {
  available = $state(stored());
  async refresh() {
    if (!shelvesInBrowser) return;
    try {
      this.available = (await v1.libraries()).some((l) => l.kind === 'photos');
      sessionStorage.setItem(KEY, this.available ? '1' : '0');
    } catch {
      /* offline or private mode: keep what is known */
    }
  }
}
export const photosFlag = new PhotosFlag();
