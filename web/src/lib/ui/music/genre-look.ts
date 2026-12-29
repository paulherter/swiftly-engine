import type { SignName } from '../../parts/Sign.svelte';

/** A genre always has the same colour, on every device (app: GenreLook.swift): FNV-1a over its lowercased name, ten tones. */
export function genreTone(name: string): number {
  let hash = 2_166_136_261;
  for (const byte of new TextEncoder().encode(name.toLowerCase())) hash = Math.imul(hash ^ byte, 16_777_619) >>> 0;
  return hash % 10;
}

const signs: [RegExp, SignName][] = [
  [/hörbuch|audiobook|lesung/, 'book'],
  [/soundtrack|score|film|movie|musical|anime|game/, 'film'],
  [/podcast|talk|comedy|hip.?hop|rap|trap|grime|live|konzert|concert/, 'mic'],
  [/r&b|rnb|soul|funk|disco|love|liebe/, 'heart'],
  [/kinder|kids|disney|party|hits|pop/, 'sparkle'],
  [/metal|rock|punk|grunge|hardcore/, 'speaker']
];
/** The sign that fits, large and quiet behind the name. */
export const genreSign = (name: string): SignName => signs.find(([r]) => r.test(name.toLowerCase()))?.[1] ?? 'music';
