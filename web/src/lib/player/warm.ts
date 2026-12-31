import { probeCaps } from './caps';

/** What every film needs and no title decides: what this browser plays, and the hls.js file. Asked for once, however often this runs. */
export function warmPlayer(): void {
  void probeCaps();
  void import('hls.js').catch(() => {});
}
