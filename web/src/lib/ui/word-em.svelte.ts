// How wide the longest word of a name is, in em: a card without a picture sets its name as large as that word allows.
let pen: CanvasRenderingContext2D | null | undefined;
let fonts = $state(0);
if (typeof document !== 'undefined') void document.fonts?.load('600 100px Onest').then(() => (fonts += 1), () => undefined);

export function wordEm(name: string): number {
  void fonts; // measured again once the font is there
  pen ??= typeof document === 'undefined' ? null : document.createElement('canvas').getContext('2d');
  const wide = (word: string) => {
    if (!pen) return word.length * 0.6;
    pen.font = '600 100px Onest, sans-serif';
    return pen.measureText(word).width / 100;
  };
  return Math.max(0.5, ...name.replace(/-/g, '- ').split(/\s+/).map(wide)) + 0.02;
}
