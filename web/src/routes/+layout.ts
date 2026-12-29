/** Longest wait for the typeface: a slow line shows the page in the system font instead of nothing. */
const FONT_WAIT_MS = 300;

// Inter is there before the first page is drawn; arriving later it moved the text under the finger (narrow screens).
export async function load(): Promise<void> {
  if (typeof document === 'undefined' || !document.fonts) return;
  await Promise.race([
    document.fonts.load('400 14px "Inter Variable"').catch(() => undefined),
    new Promise((done) => setTimeout(done, FONT_WAIT_MS))
  ]);
}
