---
name: every-device
description: Make a change to Swiftly Engine right for every browser, window size and app. Shows which file is which page, the two layouts, what to try in Chrome, Firefox and Safari, on phone, tablet and desktop, how the API may change without breaking the apps, and how to report what could not be tested. Use for anything visible, and when a route, field or type of the API changes.
---

# Every device

The server has two sides: its own web interface, which runs in every browser and size, and the API, which apps on other devices use. A change must be right on both.

## What your computer can try

| Computer | Server | Web interface | Safari |
|---|---|---|---|
| Linux | yes | yes | no |
| Mac | yes, two known test failures | yes | yes |
| Windows | in WSL | yes | no |

You do not need all of them. **Try what you have and write the rest down as not tested.** Never write "works in" for something you did not see.

## The same page

| Page | Browser | Server |
|---|---|---|
| Start | `web/src/routes/+page.svelte` | `crates/engine-core/src/library.rs` |
| Library | `web/src/routes/library/[kind]/+page.svelte`, `web/src/lib/ui/Shelf.svelte` | `crates/engine-core/src/library.rs` |
| Film, series | `web/src/routes/item/[id]/+page.svelte`, `web/src/lib/title/TitlePage.svelte` | `crates/engine-core/src/library.rs` |
| Player | `web/src/routes/play/[id]/+page.svelte`, `web/src/lib/player/` | `crates/engine-core/src/plan.rs`, `crates/engine-core/src/play.rs` |
| Search | `web/src/routes/search/+page.svelte` | `crates/engine-core/src/library.rs` |
| Collections, playlists | `web/src/routes/collections/+page.svelte`, `web/src/routes/playlists/+page.svelte` | `crates/engine-core/src/collections.rs`, `crates/engine-core/src/playlists.rs` |
| Requests | `web/src/routes/requests/+page.svelte` | `crates/engine-api-swiftly/src/requests.rs`, `crates/engine-requests/` |
| Live TV | `web/src/routes/livetv/+page.svelte` | `crates/engine-core/src/livetv.rs` |
| Music | `web/src/routes/music/+page.svelte`, `web/src/lib/ui/music/` | `crates/engine-api-swiftly/src/music_api.rs` |
| Sign-in, first setup | `web/src/routes/login/+page.svelte`, `web/src/routes/setup/+page.svelte` | `crates/engine-core/src/accounts.rs`, `crates/engine-api-swiftly/src/setup.rs` |
| Settings | `web/src/lib/settings/pages.ts`, `web/src/routes/settings/` | `crates/engine-core/src/settings.rs`, `crates/engine-api-swiftly/src/admin.rs` |
| Navigation | `web/src/lib/nav.svelte.ts`, `web/src/lib/ui/SideNav.svelte`, `web/src/lib/ui/Topbar.svelte` | – |

## Windows and browsers

There are two layouts with one step at 760 px ([DESIGN.md](../../../DESIGN.md), section 11). Try:

| What | How | Look for |
|---|---|---|
| Phone | 390 × 844 and 320 wide in the device view of the browser | cut words, sideways scrolling, a button under the tab bar |
| The step | 759 and 760 wide | something missing on one side |
| Wide | 1280 × 800, and as large as your screen allows | very long lines, empty space, sizes that differ from the neighbour page |
| Zoom | 200 % | cut or unreachable buttons |
| Keyboard | only Tab, Enter, Esc and the arrows | no focus ring, a dead end, focus lost after closing |
| Finger | the touch mode of the device view, better a real phone | something that needs hover, a target below 44 |
| Reduced motion | the setting of the system, or of the browser's developer tools | movement that is still there |
| Safari | a Mac, iPhone or iPad | glass without blur, pages that jump under the address bar, playback |

A real phone reaches `npm run dev` only when you open it to your network; do that in your own network only and stop it afterwards. The device view is enough for most changes.

Layouts may differ for one of two reasons: **input** (thumb or pointer) and **window size**. "It was easier" is not one.

## The apps

Swiftly Player and Swiftly Music use `/swiftly/v1`; Jellyfin, Seerr and OpenSubsonic apps use the other routes. People update the server and the apps on different days, so **old apps meet the new server and new apps meet the old server**.

- **Only add.** No route, field or value disappears, changes its name, its type or its meaning. A field that was always there stays there.
- **A new value in a list** (a kind, a state) is safe only where the type has an unknown case in `crates/swiftly-proto`. Look there first.
- **Something new gets a name** in `features()` in `crates/engine-api-swiftly/src/lib.rs`. An app asks `GET /system` for it and hides what is missing. The browser does the same: with a getter like `deleteTitle` in `web/src/lib/state/features.svelte.ts`, or by leaving the card out when the call fails. `features.on('…')` is only for the hidden features listed there.
- **A new field in a request is optional**, and leaving it out means what happened before.
- The contract is written down in [CLIENT-CONTRACT.md](../../../docs/CLIENT-CONTRACT.md) and [API.md](../../../docs/API.md), and frozen in `tests/openapi/swiftly-v1.json`. The difference of the frozen file in your pull request must only have added lines.
- **Jellyfin routes** answer like the original, including odd spellings and empty fields. `tests/compat/` holds recorded calls of real apps; the tests play them back. Never change a recording to make a test green.

```
cargo test -p engine-api-swiftly --test it
cargo test -p engine-api-jellyfin --test it
```

Does the change need something in an app as well? Finish the server first, name the feature in the pull request, and open a separate one in the repository of the app.

## Report it

In the pull request: which windows and browsers you saw, which apps you tried against your server, and what you did not touch.
