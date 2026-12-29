/** Which part of the side bar a title page belongs to: the page of a series lights "Serien", the one of a film "Filme". */
class SectionState {
  kind = $state<'' | 'movies' | 'series'>('');
}
export const section = new SectionState();
