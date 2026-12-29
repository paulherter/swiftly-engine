// Only films and series have a wall of their own: any other word in the address (`/library/photos`) leads home.
import { redirect } from '@sveltejs/kit';
import { resolve } from '$app/paths';

export function load({ params }: { params: { kind: string } }) {
  if (params.kind !== 'movies' && params.kind !== 'series') redirect(307, resolve('/'));
}
