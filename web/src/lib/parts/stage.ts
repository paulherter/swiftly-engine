/** Where a window or a menu is put: into the open dialog of its button, else into the page with a size of its own (the settings), so it is as large as what it stands on. */
export const stage = (from?: Element | null): Element => from?.closest('dialog') ?? document.querySelector('.s-full') ?? document.body;
