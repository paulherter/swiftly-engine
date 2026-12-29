// Settings the server only takes as a whole. A page may have been open for days: what the server has by now is read right
// before, and only the change goes on top. One after the other, so that two quick changes both stay.
let last: Promise<unknown> = Promise.resolve();

export function changeWhole<T, R>(read: () => Promise<T>, write: (now: T) => Promise<R>): Promise<R> {
  const next = last.then(async () => write(await read()));
  last = next.catch(() => undefined);
  return next;
}
