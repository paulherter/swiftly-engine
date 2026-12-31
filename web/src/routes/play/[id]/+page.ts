import { warmPlayer } from '#lib/player/warm';

// A pointer that rests on a play button loads this page ahead (app.html, `preload-data`); what the first film waits for comes along.
export const load = () => warmPlayer();
