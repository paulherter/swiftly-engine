# One settings row or group, all files

First decide whose setting it is:

- **The server's:** one value for everybody, only administrators see it. Follow `playback.resume_from` ("In Continue watching from").
- **The person's own:** it follows the account to every device. Follow `autoSkipIntro` ("Skip intro").
- **Only this browser's** (a size, a volume): kept in the browser, no route. Rare; ask whether it should not follow the person.

`grep -rn "resume_from\|ResumeFrom\|resume-from" crates web/src docs` shows every place of the first one; do the same for your name.

## A setting of the server

| Step | File | What |
|---|---|---|
| 1 | `crates/engine-core/src/settings.rs` | the key: an entry in `Key`, its name, its default, its place in the list of all keys, and what values it accepts. The name is saved in people's databases and never changes again. Two tests in the same file list the keys; add yours |
| 2 | `crates/engine-core/src/play.rs`, or the file of your topic | reading it, and `set_…`: first `require_admin`, then check the value, save, write the audit line. And the place where it does something |
| 3 | `crates/engine-api-swiftly/src/resume_from.rs` | the route: `GET` answers the value and the possible choices, `PATCH` changes it. If a route for your topic exists, add a field there instead |
| 4 | `crates/engine-api-swiftly/src/lib.rs` | `mod` and one line in the list of routes, only for a new route |
| 5 | `crates/engine-api-swiftly/tests/it/security/v1_routes.txt` | `ADMIN` and the path, only for a new route |
| 6 | `web/src/lib/api/admin.ts` | the type and the two calls |

## A setting of the person

| Step | File | What |
|---|---|---|
| 1 | `crates/engine-core/src/accounts.rs` | the field in the answer and in what is accepted, with its default |
| 2 | `crates/engine-api-swiftly/tests/it/me_settings.rs` | the field in the test |
| 3 | `web/src/lib/api/me.ts` | the field in `MySettings` and in `MySettingsPatch` |

The route `/me/settings` exists. In the page read `v.<field>` and write `mine.save({ <field>: … })` from `web/src/lib/settings/mine.svelte.ts`; it shows the change at once and takes it back when the server refuses. Apps can read the field too, so write it into the API docs.

## A card that only shows something

No key and no migration. The steps:

1. A function in `crates/engine-core`: the right first (`require_admin`), then the answer. Anything that touches a media folder may hang, because it can be a network drive that is gone: open files through `on_share` in `crates/engine-core/src/safefile.rs`, give everything else a time limit, and leave out what does not answer.
2. A route with only `GET`, its line in `v1_routes.txt`, a test for the answer and one for somebody without the right.
3. The type and the call in `web/src/lib/api/admin.ts`.
4. `Cells` with one `Cell` for each thing. Load it together with the rest of the page, so nothing moves when it arrives. No answer means no card, not an error.

## The row

| File | What |
|---|---|
| the page, here `web/src/routes/settings/playback/+page.svelte` | the row, in the group where people look for it |
| `web/src/lib/settings/pages.ts` | the title in `rows` of that page, so the search in the settings finds it. A hit lights up only a row with exactly that title, not a group heading |
| `web/src/lib/i18n/settings.ts` | the English title and the words of the choices |

What the row looks like:

| You need | Write |
|---|---|
| on or off | `<Cell n="ffO" title={t('…')} on={value} onclick={…} />` |
| one of a list | `<Choice n="playO" title={t('…')} list={[['id', t('…')], …]} value={id} change={…} />` |
| a number on a scale | `Choice` with `level` |
| a text or an address | a `Cell` with the value that opens a `Form` |
| several of a list | a `Cell` that opens a `PickSheet` |
| a page of its own | a `Cell` with `href` and `end="go"` |
| a group | `<Cells title={t('…')}>` around the rows. A single group on a page needs no title |

- The title says everything. No line that explains, neither below the row nor as `foot`; a few older groups still have one, do not copy it. A second line (`sub`) may carry a fact.
- A long `value` beside a long title gets cut. Numbers next to names people chose go into `sub`.
- `badSub` or `badValue` turns it orange: this needs attention.
- `n` is the icon; take one that means the same elsewhere. All names: `web/src/lib/parts/signs.generated.json`.
- **Show the change at once.** Keep the old value, set the new one, call the server, and put the old one back with `toast(t('Das hat nicht geklappt'), 'warn')` when it fails. `choose()` in the playback page is the pattern.
- A row whose value is still on the way keeps its place, so nothing moves when it arrives.
- A row only administrators may see stands behind `session.user?.isAdmin`. The server checks it again.
- Something that cannot be taken back asks first: `ask()`.

## Tests

- One that changes the setting through the API and sees the **effect**, like `continue_watching_begins_where_the_administrator_says` in `crates/engine-api-swiftly/tests/it/handover.rs`. A setting that changes nothing is a bug.
- The same test shows that somebody who is no administrator is refused.
- `cargo test -p engine-core`, then `cargo test -p engine-api-swiftly --test it`. Then write the frozen copy of the API again as `.agents/skills/build-and-run/SKILL.md` says, and read the difference: only your route or field may be new. A route that answers free JSON shows no fields there, then nothing changes.
- A test that compares the whole answer of a route needs your new field. Adding it is not weakening the test. In a `PATCH` with several fields each one is optional; check all of them, then save.
- A test that moves the clock by weeks must sign in again afterwards. A second sign-in at the same time needs another device name.
- `npm run check` in `web/` finds a missing English text.

Then the docs: the route in [API.md](../../../../docs/API.md), a line in [CHANGELOG.md](../../../../CHANGELOG.md) under `## Unreleased` at the top; add that heading if it is missing.

Look at the row in a wide window (it is lower there and has no icon) and at 390 px, in English and in German, with the longest value chosen. The title may take two lines, not three.
