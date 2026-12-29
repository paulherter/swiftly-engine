<script lang="ts">
  // The server settings lived here before. Notices, bookmarks and the guide still point at these addresses.
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import { movedTo } from '#lib/settings/pages';
  $effect(() => {
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    void goto('#' + movedTo(page.params.rest ?? '') + page.url.hash.replace(/^#[^?]*/, ''), { replace: true });
  });
</script>
