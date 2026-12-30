---
name: add-a-feature
description: Add something new to Swiftly Engine - a settings switch or group, a settings page, a whole page, a row or button, a route of the API, a new text. Gives the order of work, the real files from the database to the browser and the tests that belong to it. Use for "I want to build", "add a setting, option, toggle, page, button or endpoint".
---

# Add a feature

## 1. Is it wanted?

- Look in the open issues and in [ROADMAP.md](../../../ROADMAP.md). A new page, a new route or a new behavior without an issue: let the person ask first. A small thing that makes something existing complete is fine, also when it needs a small route that only reads; say so in the pull request.
- **A setting is the last answer, not the first.** Can the server decide it? Then no setting.
- It brings no new outside service, and nothing leaves the person's network that did not before.

## 2. Where does it go?

Read from the top; the first line that fits decides. The pages are in `web/src/lib/settings/pages.ts`.

| Question | Place |
|---|---|
| Can the server decide it correctly by itself? | no setting |
| Is it only about one film, series, album or person? | the page or the menu of that one |
| Does each person choose it for themselves? | Appearance, Playback, Subtitles or Notifications |
| Is it about what is in the libraries and how it is read in? | Libraries |
| Is it about what one person may do? | People, on the page of that person |
| Is it about converting video, live TV or requests? | the page with that name |
| Does it connect the server to something outside? | Connections |
| Is it about the server itself: storage, backups, tasks? | System |

- Only administrators see a page about the server. What a person may not change is not there for them.
- One switch, one place. Never the same one twice.
- The name says what happens and does not sound like one that exists. No explaining text under it.
- Is a feature off, its rows and pages are not there.
- The default is what is right for someone who never opens the settings.

## 3. Plan it in six lines

Show this to the person before you build, in plain words. Nobody there to answer? Go on, and name in the pull request what you decided:

1. What the person sees and does.
2. The closest thing that exists today (page and file). You hide or change something? First find where it is drawn. It may not be there at all.
3. Which shared components it uses (`.agents/skills/use-the-design/SKILL.md`).
4. What the server decides and who may do it: everybody, or administrators only.
5. What the API gets that is new, and what an app that does not know it will see.
6. What changes for people who do not use it? The right answer is **nothing**: no longer wait, no extra request at every start, no more work for the server.

## 4. Build in this order

**Core → route → web call → page → texts → tests.** Build and look after each step.

### A switch, a choice or a group in the settings

Follow one that exists, step by step, with all files: [settings-card.md](references/settings-card.md).

### A new settings page

1. An entry in `allPages()` in `web/src/lib/settings/pages.ts`: path, title, icon, `server: true` for administrators only, and the names of its rows for the search. The test `web/src/lib/settings/pages.test.ts` knows every page; add yours.
2. The page at the same path: `web/src/routes/settings/<path>/+page.svelte`. The frame, the title and the way back come by themselves.
3. Content: `Wait` around `Cells` around `Cell` or `Choice`. Good patterns: `web/src/routes/settings/playback/+page.svelte` and `web/src/routes/settings/requests/limits/+page.svelte`. A page that only leads to others is one `Hub`.
4. Not a pattern: the pages below `web/src/routes/settings/music`. They are older.

### A new page that is not a setting

1. The closest page in the table of `.agents/skills/every-device/SKILL.md` is your pattern. Same frame, same order in the file.
2. Its call goes into `web/src/lib/api/`, with a type. Its state is **one** `Load` from `web/src/lib/state/load.ts`; `StateView` draws loading, empty, error and offline, with a `skeleton` in the shape of the content.
3. Rules (sorting, choosing, counting) go into a `.ts` file with a test beside it, like `web/src/lib/home-rules.ts`. If an app needs the same rule, it belongs into the server.
4. A main area gets a row in `web/src/lib/nav.svelte.ts`. That is rare: five areas are already a lot on a phone.

### A new route

1. The use case in `crates/engine-core`: it checks the right first (`require_admin`), then does the work. Data comes from `crates/engine-db`; a new column is a new file in `crates/engine-db/migrations/`, added to the list in `crates/engine-db/src/db.rs`.
2. The route in `crates/engine-api-swiftly/src/`, a small file like `crates/engine-api-swiftly/src/resume_from.rs`, entered in `crates/engine-api-swiftly/src/lib.rs`. Types that apps read are in `crates/swiftly-proto/src/v1.rs`.
3. Its class in `crates/engine-api-swiftly/tests/it/security/v1_routes.txt`: who may call it.
4. Only add. Will an app use it? Then it must be able to ask whether the server can do it: a name in `features()` in `crates/engine-api-swiftly/src/lib.rs`. A route only the browser uses needs none if the page copes with a failed call.
5. Describe it in [API.md](../../../docs/API.md), or in [CLIENT-CONTRACT.md](../../../docs/CLIENT-CONTRACT.md) if the Swiftly apps use it. Then write the frozen API again (command in `.agents/skills/build-and-run/SKILL.md`).
6. Errors have a fixed list of codes: [api-v1-errors.md](../../../docs/api-v1-errors.md). Use one of them.

### A new text

Use `t('…')` and add the English line to the file of its area in `web/src/lib/i18n/`. The rules are in [CONTRIBUTING.md](../../../CONTRIBUTING.md#texts), how texts should sound in [DESIGN.md](../../../DESIGN.md), section 10. The server sends codes and values, not sentences.

## 5. Finish

- `.agents/skills/break-the-ui/SKILL.md` for what can be seen, `.agents/skills/every-device/SKILL.md` for windows, browsers and apps.
- One line in [CHANGELOG.md](../../../CHANGELOG.md) under `## Unreleased` at the top (add the heading if it is missing) when people notice the change. The roadmap is kept by the maintainers: leave `ROADMAP.md` as it is and name its entry (`SE-…`) in the pull request.
- `./dev check`, then `./dev test`.
- `.agents/skills/review-a-feature/SKILL.md`: someone who did not build it looks at it.
- `.agents/skills/pull-request/SKILL.md`.
