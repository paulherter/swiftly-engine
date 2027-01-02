// The name is known from the tile: the page opens at once, and what it shows is on its way since the pointer came.
import { warmArtist } from '#lib/pages';

export const load = ({ params }: { params: { id: string } }) => warmArtist(params.id);
