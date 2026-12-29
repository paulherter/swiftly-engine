import { mount, tick, unmount } from 'svelte';
import Toast from './Toast.svelte';
import type { SignName } from './Sign.svelte';

let last: (() => void) | null = null;
let turn = 0;

/** Says shortly that something was done. A new line takes the place of the old one. */
export async function toast(text: string, n: SignName = 'tick') {
  const mine = ++turn;
  // A sheet that closes with what it did takes everything inside it along: the line comes after it is gone.
  await tick();
  if (mine !== turn) return;
  last?.();
  const done = () => {
    if (last !== done) return;
    last = null;
    void unmount(line);
  };
  const line = mount(Toast, { target: document.querySelector('dialog[open]') ?? document.body, props: { text, n, done } });
  last = done;
}
