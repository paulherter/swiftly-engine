declare global {
  namespace App {
    interface PageState {
      /** The address changed under a page of the settings that stays what it is (settings/here.svelte.ts, `key`). */
      same?: string;
    }
  }
}
export {};
