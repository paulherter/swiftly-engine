import type { LibraryFilter, Sorting } from '../library-rules';

/** The order and the filter a person picked for the libraries: they stay while the page is open, also on the way back from a title. */
class ShelfState {
  sort = $state<Sorting>('latest');
  turned = $state(false);
  /** the random order that stays while the page is open; picking it again rolls anew */
  seed = $state(1);
  filter = $state<LibraryFilter>('all');
}
export const shelf = new ShelfState();
