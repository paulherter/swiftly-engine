// A film in several files (cd1, cd2): the plan lists the parts, the player shows one film. Everything on screen counts
// over the whole film; only the picture itself knows the place inside the running file. Pure.
import type { PlanPart } from '#lib/api/types';

/** Where the file starts inside the film, in ms (0 for a film in one file). */
export const partBase = (parts: PlanPart[], fileId: string | undefined): number => parts.find((p) => p.fileId === fileId)?.offsetMs ?? 0;

/** Length of the whole film in ms; 0 while the length of a part is not known. */
export function wholeMs(parts: PlanPart[]): number {
  const last = parts.at(-1);
  return last && parts.every((p) => p.durationMs > 0) ? last.offsetMs + last.durationMs : 0;
}

/** The file that holds the place `ms` of the film, and the place inside it. A part of unknown length is never passed. */
export function partAt(parts: PlanPart[], ms: number): { fileId: string; atMs: number } | null {
  let at = parts[0];
  if (!at) return null;
  for (const p of parts.slice(1)) {
    if (at.durationMs <= 0 || ms < p.offsetMs) break;
    at = p;
  }
  return { fileId: at.fileId, atMs: Math.max(0, Math.round(ms - at.offsetMs)) };
}

/** The part that follows when `fileId` has ended; none after the last one and for a film in one file. */
export function partAfter(parts: PlanPart[], fileId: string | undefined): PlanPart | undefined {
  const n = parts.findIndex((p) => p.fileId === fileId);
  return n < 0 ? undefined : parts[n + 1];
}
