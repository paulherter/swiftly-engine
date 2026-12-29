import qrcode from 'qrcode-generator';

/** A QR code as one SVG path (one square per dark module), so the page draws it without a canvas. */
export function qrPath(text: string): { size: number; path: string } {
  const q = qrcode(0, 'M');
  q.addData(text);
  q.make();
  const n = q.getModuleCount();
  let path = '';
  for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (q.isDark(r, c)) path += `M${c} ${r}h1v1h-1z`;
  return { size: n, path };
}
