import { goto as kitGoto } from '$app/navigation';
import { resolve } from '$app/paths';
import { page } from '$app/state';
import { inSettings } from './here.svelte';

/** From one page of the settings to another: over the page behind them, if there is one. */
// eslint-disable-next-line svelte/no-navigation-without-resolve
export const goto = (to: string, { replace = false } = {}): Promise<void> => kitGoto(to, { replace, shallow: !inSettings(page.route.id) });

/** Away with them. The page behind is still there: only the address goes back to it. */
// eslint-disable-next-line svelte/no-navigation-without-resolve
export const shut = (): void => void (inSettings(page.route.id) ? kitGoto(resolve('/')) : kitGoto(page.url.href, { shallow: true }));
