# The Swiftly design language

How the web interface of Swiftly Engine looks, moves and speaks, and how to build something new that belongs. It is written for people and for AI tools. It is the same language as in the Swiftly apps; the names and values here are the ones of the browser. They come from the code of today's interface; where this page and the running interface differ, the interface is right, and please tell us.

- The components and where they are: [COMPONENTS.md](COMPONENTS.md)
- Building with them, step by step: `.agents/skills/use-the-design/SKILL.md`
- Motion in detail: `.agents/skills/motion/SKILL.md`

## 1. The idea

1. **The pictures are the color.** Posters and covers bring the color, everything around them stays dark and quiet.
2. **One interface in every window.** The same components, words and order. Only the frame changes: tab bar or sidebar.
3. **Plain wins.** One way to do a thing. No setting where the server can decide itself. No text that explains.
4. **Instant.** A press answers at once. Nothing makes the person wait for an animation.
5. **Never empty, never crowded.** Every page has something to say when there is nothing to show, and nothing on it that nobody misses.

When you are unsure, open the closest page that already exists and do what it does.

## 2. Before you draw

Follow this order. Most ideas end at step 2.

1. **Find the neighbour.** Which page today is most like yours? Open it in a wide window and at phone width. Copy its frame and order.
2. **Find the components.** Search [COMPONENTS.md](COMPONENTS.md) by what you need ("a row with a switch").
3. **Almost fits?** Add a mode or a property to the component, so everyone gets it.
4. **Really missing?** Make it a shared component in `web/src/lib/parts/` from the start, and say in the pull request why no existing one works.
5. **Check it** with `./dev check`.

Never build a second version of something inside a page.

## 3. Color

Swiftly is dark, always. There is no light mode. Colors are named by their job and are CSS variables, made from `design/tokens.json`.

| Name | Value | For |
|---|---|---|
| `--color-surface-base` | `#0A0A0B` | the page |
| `--color-surface-group` | `#131314` | a group of rows, a card |
| `--color-surface-control` | `#1A1A1C` | a field, a grey button |
| `--color-surface-raised` | `#232326` | something above a group |
| `--color-surface-pressed` | `#2C2C30` | the step under the finger |
| `--color-surface-window` | `#17181B` | the settings window |
| `--color-text-primary` | `#F5F5F7` | titles, row titles |
| `--color-text-secondary` | `#B4B4B9` | values, second lines |
| `--color-text-tertiary` | `#9A9A9C` | group headings, hints |
| `--color-text-on-glass` | `#FFFFFF` | text and icons on glass |
| `--color-text-on-primary` | `#061212` | text on white buttons |
| `--color-primary-fill` | `#FFFFFF` | the main button |
| `--color-accent-base` | `#50D5DA` | what is on, chosen or running |
| `--color-line-hair` | white 10 % | the line between two rows |
| `--color-overlay-hover` | white 6 % | a row under the pointer |
| `--color-status-warning` | `#E8833A` | what needs attention, or cannot be taken back |
| `--color-status-error` | `#EF6567` | something failed |

A step of white or black that has no job of its own is `var(--white-12)` or `var(--black-28)`; only the steps in `web/src/lib/tokens.generated.css` exist.

Rules:

- **Higher means lighter.** Depth comes from these steps, not from borders or shadows.
- **The accent shows a state**, never decoration: a switch that is on, the open area, progress, the chosen entry. The main button is white, not accent.
- **Success has no green.** The thing itself shows that it worked.
- Text on a picture stands on a soft dark fade that is part of the page, never on a box of its own.

## 4. Type

One typeface, **Onest**, shipped with the interface: `var(--font-family)`. No system font, no second typeface. The components already have the right style. Where you need one, take it by its job:

| Points, weight | For |
|---|---|
| 33 bold | the title of a main page |
| 20 semibold | the title over a row of tiles |
| 17 semibold | the main button, the title of a menu |
| 15 semibold | the title of a row, a small button |
| 17 regular | the value at the end of a row |
| 15 regular | running text, a chip |
| 13 regular | the title under a tile, a second line, the heading over a group of rows |

- Write points: `font-size: var(--p-15)`. In a wide window everything is drawn at 88 %, on a phone in full size; the variable does that. The settings window has its own smaller row, which the component brings.
- Everything is left-aligned. Only a status page (empty, error) is centered.
- A heading is never smaller or lighter than the text below it, except the quiet heading over a group of settings rows on a phone.
- Numbers that change (time, progress) use `font-variant-numeric: tabular-nums`, so nothing jumps.
- Rows grow in height, they do not cut the title.

## 5. Space and corners

**Distances** are points: `var(--p-4)`, `var(--p-8)`, `var(--p-12)`, `var(--p-16)`, `var(--p-24)`. The number is the size on a phone. Only the steps in `web/src/lib/tokens.generated.css` exist. The side of the page is `var(--page-x)`. Between tiles 12.

Older pages use `--space-…`, `--radius-…` and `--size-…`. Leave them there, but take `--p-…` and `--r-…` for new code.

**Corners: three steps.**

| Corner | Name | For |
|---|---|---|
| 8 | `--r-s` | a small picture, and whatever stands inside a 16 |
| 16 | `--r-l` | a picture, a card, a row, a button with text |
| 24 | `--r-area` | a surface: a group of rows, a menu, a floating bar |

- **Inside is 8 less**, with 8 between: a row (16) in a menu (24).
- Corners are the soft kind: the class `s-c` with the variable `--r`, for example `style="--r: var(--r-l)"`.
- Fully round is only what is round today: icon buttons, chips, switches, people (`--radius-pill`).
- Fields (`--r-f`, 22) and sheets (`--r-sheet`) have their own names.

**Sizes:** a touch target is at least 44. A settings row is 52 high, the main button 52, a menu row 44.

## 6. Glass

Buttons over pictures, chips, floating bars and the menus of the player are glass. Ours is **flat**: a blur of what is behind, a dark tint, a hairline. No bulge, no shine, no light edge, no shadow under a button.

- Use the parts that have it (`Round`, `Chip`, the player's `GlassButton` and `FullMenu`), or the class `s-glass`. Never write a `backdrop-filter` of your own; a test allows it only in the few files that make the glass.
- Glass only stands on something worth seeing through: a picture, content that scrolls. A group of rows is a plain lighter surface, and so are menus and sheets.
- Text and icons on it are pure white.
- With reduced transparency it becomes a solid surface. The class does that.

## 7. Icons and pictures

- Icons are the app's own set of outlines: `<Sign n="film" />`. The names are in `web/src/lib/parts/signs.generated.json`. Do not draw one, do not mix in another set.
- The open area has the filled version of its icon, the same name with `F` at the end.
- The same thing has the same icon everywhere: look what the neighbour page uses. Older pages use `Icon`; new code does not.
- Logos (Jellyfin, Plex, app stores) are the official ones, unchanged.
- Posters are 2:3, stills 16:9, music covers square, people round. A picture is never stretched and has no text on it.
- Pictures from the server go through `Art`, which asks for the right size. A missing picture is a quiet surface with an icon, never a broken image.

## 8. The light behind a page

Main pages have a soft light at the top, in the color of their first picture; the page of a title is tinted in the color of its picture. The page says which picture with `Glow` or `TitlePage`, the root layout draws it. A page does not paint a background of its own.

The apps let a person choose a look with another accent. The browser has no looks today. Write `var(--color-accent-base)` anyway, never the turquoise value.

## 9. Motion

Short springs without bounce, always interruptible. The full rules are in the motion skill. The core of it:

- What people do a hundred times a day does not animate. Keys never wait.
- Name the motion, never type a duration. The names in the browser: `var(--motion-press)`, `--motion-fade`, `--motion-select`, `--motion-menu`, `--motion-page`, `--motion-sheet`, `--motion-leave`. Each holds time and curve: `transition: opacity var(--motion-fade)`.
- A script takes the same names: `motion('page')` from `web/src/lib/parts/motion.ts`, and asks `calm()` for reduced motion.
- Leaving is faster than arriving. Only position, scale and opacity move.
- A press shows at once: 0.97 of the size, without a transition on the way in. Under the pointer a button or row gets lighter and keeps its size; only the picture of a tile grows by a hair.
- Hover only inside `@media (hover: hover)`, or it sticks on a phone.
- With "reduce motion", travel becomes a short fade.

## 10. Words

- **Short, plain, friendly.** Say what it is and what one can do. German says "du".
- **No explaining line** under a switch, a field, a button or a title. A second line in a row carries a fact (a server version, "2 of 5"), not help.
- An error says what happened and offers one way on ("The server does not answer." "Try again"). No apology, no joke, no code.
- An empty page: one sentence on what is missing, one button if there is something to do.
- Buttons are verbs or names, without a full stop. No exclamation marks, no emoji.
- English and German are written like a normal sentence, not Every Word Big.
- Every text goes through `t('…')` with an English line in `web/src/lib/i18n/`. Leave room: one language can be half again as long as the other. Never cut a word to make it fit.

## 11. Layouts

The apps have four layouts: phone, tablet, desktop, TV. The browser has two of them, with **one step at 760 px**.

| | Phone (below 760) | Wide window (760 and more) |
|---|---|---|
| Input | thumb | pointer and keyboard |
| Sizes | `--p-16` is 16 px | everything is drawn at 88 %, as in the desktop app: `--p-16` is 14.08 px |
| Main navigation | tab bar at the bottom | sidebar |
| Search | a tab | field at the top |
| Settings | pages one after another, over the whole screen | a window over the page with the areas on the left |
| A choice | a menu at the row, or a sheet from below | a menu at the button in the row |
| Side margin | `--page-x` (20) | `--page-x` (16) |

- A tablet gets the wide window. It has no pointer, so nothing may only work with hover.
- Ask for the width only in CSS: `@media (max-width: 759px)` and `@media (min-width: 760px)`. No third step.
- **Keyboard:** Tab reaches everything, the focus ring is always visible, Esc closes the top layer, and focus returns to what opened it. Arrows move inside menus, tabs and sliders. The shared parts do all of this.
- **Right click and long press** open the same menu, on tiles and rows (`hold`).
- Respect the safe areas on a phone and the browser's zoom up to 200 %.

## 12. Page frames

A page is content inside a frame. The frame owns the bars, the way back, the light behind the page, the margins and the scroll to the top.

| Page | Frame | Example |
|---|---|---|
| Every page | the root layout `web/src/routes/+layout.svelte`: top bar, sidebar or tab bar, light, player bar | – |
| Rows of tiles | `Rail` with `Tile` | `web/src/routes/+page.svelte` |
| A whole library | `Shelf` | `web/src/routes/library/[kind]/+page.svelte` |
| Film, series, collection, playlist, person | `TitlePage` | `web/src/routes/person/[id]/+page.svelte` |
| Album, artist, music playlist | `Page` with `Detail`, both in `web/src/lib/ui/music/` | `web/src/routes/music/album/[id]/+page.svelte` |
| Settings | listed in `web/src/lib/settings/pages.ts`; the frame comes by itself. Content is `Wait` with `Cells` and `Cell` | `web/src/routes/settings/playback/+page.svelte` |

The pages below `web/src/routes/settings/music` and the class names in `web/src/lib/settings/admin.css` are an older look. Do not copy them.

**Every page has five states** (`web/src/lib/state/load.ts`): loading (quiet placeholders in the shape of the content, never a spinner in the middle of a page), content, empty, error, offline. `StateView` draws all but the content. Content that is there stays while it refreshes.

**Order on a page:** what the person came for is at the top. Rows of tiles go from personal (continue watching) to general (recently added).

## 13. Right and wrong

| Not like this | Like this |
|---|---|
| a sentence under the switch that explains it | a title that needs no sentence |
| the browser's `<select>`, checkbox, `<dialog>` or `confirm()` | `Choice`, `Cell` with a switch, `Sheet`, `ask()` |
| a border or shadow around a card | the next lighter surface |
| a button in the accent color | the white main button, `side` for the second action |
| a new class for a button or a row | `Btn`, `Round`, `Cell`, `Row` with the mode you need |
| a spinner in the middle of the page | the quiet shape of the content (`skeleton`) |
| a corner of 10 because it looked good | 8, 16 or 24 |
| `16px`, `#50D5DA`, `.2s ease` typed in | `var(--p-16)`, `var(--color-accent-base)`, `var(--motion-fade)` |
| glass with shine or a drop shadow | the flat glass of the component |
| a new tile, "only for this page" | the shared tile with a mode |
| a third step for a width of 900 | the two layouts, with content that flows |
| an action that only shows on hover | the same action in the menu of a long press |
| centered text in a group | left, on the same line as its neighbours |
| a list that fades in one by one on every visit | content that is simply there |
| two words cut with "…" | a shorter word, or a second line |
| an empty page while something reloads | the old content until the new one is there |

## 14. If a value is missing

`web/src/lib/tokens.generated.css` is written from `design/tokens.json`, which the maintainers keep in step with the apps. Use the nearest name, and write in the pull request which one you miss and where. If a raw number is truly right (a drawing, a mask), say why on the same line or the line above: `/* design: allow <reason> */`.

## 15. License

The Swiftly design files are licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/): you may use, change and share them, also commercially, if you credit "Swiftly" with a link to https://swiftlyplayer.com and say what you changed. This covers `DESIGN.md` and the design files published with the project.

**Not included** are the Swiftly name, the logo, the app icons and the looks; they stay protected ([trademarks](https://github.com/paulherter/swiftly-player/blob/main/TRADEMARKS.md)). The code, including the components and tokens, stays under the Mozilla Public License 2.0. The typeface and the icons keep their own licenses.
