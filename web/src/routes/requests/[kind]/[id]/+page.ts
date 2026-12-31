// The address a title that is not here had before every title got the one page. Notices, bookmarks and the apps still know it.
import { redirect } from '@sveltejs/kit';
import { queryParam } from '#lib/format';
import { titleHref } from '#lib/title/outside';

export function load({ params, url }: { params: { kind: string; id: string }; url: URL }) {
  redirect(307, titleHref({ kind: params.kind === 'tv' ? 'tv' : 'movie', tmdbId: Number(params.id) || 0 }, queryParam(url, 'r')));
}
