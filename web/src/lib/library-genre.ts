// The genre chips of the film and series pages: the URL carries one genre (`?genre=Drama`), a tap on the lit chip clears it.
import type { GenreCount } from './api/types';

/** The `?genre=` part of the page address; empty when no genre is picked. */
export const genreSearch = (genre: string): string => (genre ? `?genre=${encodeURIComponent(genre)}` : '');

/** The genre a tap on `name` leads to: the same one again clears the filter (names match without regard to case). */
export const toggleGenre = (current: string, name: string): string => (current.toLowerCase() === name.toLowerCase() ? '' : name);

/** Whether the chip for `name` is the lit one. */
export const isPicked = (current: string, name: string): boolean => !!current && current.toLowerCase() === name.toLowerCase();

/** The name as the server spells it when the address spelled it differently (`?genre=drama` lights "Drama"); an unknown one stays as typed. */
export function spelled(genres: GenreCount[], wanted: string): string {
  return genres.find((g) => g.name.toLowerCase() === wanted.toLowerCase())?.name ?? wanted;
}

/** The key loads, guards and caches use for a genre: the server matches without regard to case, so the spelling change when /genres arrives must not refetch. */
export const genreKey = (genre: string): string => genre.trim().toLowerCase();
