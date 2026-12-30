## What and why

<!-- What changes for the person who uses or runs the server, and why. One topic. Link the issue: Fixes #12 -->

## Pictures

<!-- For anything you can see: before and after, the same page, for each window size you looked at. Test server content only. -->

| | Before | After |
|---|---|---|
| Wide window | | |
| Phone width | | |

## Tried on

<!-- Seen: you ran it and looked. Leave the rest open; "I have none" is a fine answer. Delete the rows your change does not reach. -->

| | Seen | Not tested |
|---|---|---|
| Server on Linux | | |
| Server on a Mac | | |
| Chrome or Edge | | |
| Firefox | | |
| Safari | | |
| A real phone | | |
| An app that uses the changed route (which one?) | | |

## How it is built

- Shared components used:
- New component, and why no existing one fits:
- New or changed routes, fields or settings keys:
- Test that covers it, or why there is none:

## Checklist

- [ ] `./dev check` is green, and I ran `./dev test`.
- [ ] Server changed: `bash scripts/ci.sh` passes (on a Mac: except for the two tests named in `DEVELOPING.md`).
- [ ] Web interface changed: `npm run check` and `npm run build` pass in `web/`, and `crates/engine-web/dist/index.html` is not in the commit.
- [ ] Tests are added or updated for the changed behavior; none is weakened.
- [ ] The API only grew, and saved data stays compatible (no renamed routes, fields, keys or columns).
- [ ] No new outside service, and no new dependency without a license that fits.
- [ ] `CHANGELOG.md` or the docs are updated when users notice the change (`ROADMAP.md` is kept by the maintainers).
- An AI tool helped: yes / no
- [ ] I, the person who sends this, have read every changed line.
- [ ] "Allow edits by maintainers" is on.

By contributing you agree to the license terms in [CONTRIBUTING.md](../CONTRIBUTING.md#license).
