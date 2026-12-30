# Contributing to Swiftly Engine

Thanks for helping. Swiftly Engine is a media server that people run at home: a server in Rust with its own web interface.

You do not have to be a programmer. This page leads you from nothing to your first pull request. One command does the work: `./dev`. Without anything after it, it lists what it can do. To only use the server, and not change it, take Docker as in the [README](README.md).

**You work with an AI tool?** Welcome, see [AI tools](#ai-tools).

**You only want to fix a text or report a bug?** That needs no build: [Texts](#texts), [Reporting bugs](#reporting-bugs).

## From zero to your first pull request

### 1. Get the code

Open a terminal. Install the two programs that everything starts with:

| System | Copy this line |
|---|---|
| Fedora | `sudo dnf install -y git python3` |
| Ubuntu, Debian, Mint | `sudo apt update && sudo apt install -y git python3` |
| Arch | `sudo pacman -S --needed git python` |
| Mac | `xcode-select --install` |
| Windows | see below: the server runs in Ubuntu inside Windows |

**Windows, once:** right-click PowerShell in the Start menu, choose "Run as administrator", type `wsl --install` and restart the computer. (If it only prints a help text, type `wsl --install -d Ubuntu` instead.) Then open **Ubuntu** from the Start menu and choose a name and a password when it asks. Everything else on this page happens in that Ubuntu window, beginning with the line for Ubuntu above; the pages of the server open in your normal browser.

Then get the code and go into its folder. All commands on this page run there.

```bash
git clone https://github.com/paulherter/swiftly-engine.git
cd swiftly-engine
```

### 2. See what is missing

```bash
./dev doctor
```

It looks at your computer and installs nothing. For each missing program it shows the line that installs it, for your system. Copy those lines, then run it again until it says "Everything is there".

### 3. Start the server

```bash
./dev run
```

It makes a small test film, builds the web interface and the server and starts everything. **The first start takes long,** from a few minutes to half an hour, because every library is built once. Later starts take seconds.

When the terminal says "is ready", open <http://localhost:8096> in the browser and sign in as `dev` with the password `only-for-testing`. The film is under Movies. `Ctrl+C` in the terminal stops the server. All settings, accounts and pictures of this server are in `target/dev`; to start from nothing, stop it and delete that folder.

### 4. Change something and see it

Leave the server running and open a second terminal in the same folder. First a branch, a place for your change, then the web interface that shows changes at once:

```bash
git switch -c films
./dev web
```

Open <http://localhost:5173> and sign in again. Now open the file `web/src/lib/i18n/index.ts` in any text editor and search for `Filme: 'Movies'`:

```ts
Filme: 'Movies',
```

Change `'Movies'` to `'Films'` and save the file. The menu of the page in the browser changes at once (if your browser is set to German, it shows "Filme" before and after). That is all there is to it: change a file, look at it, change it again. This one was only for practice, so stop `./dev web` with `Ctrl+C` and put it back:

```bash
git restore .
```

A change to the server itself, in `crates/`, shows after `Ctrl+C` and `./dev run`. [What is where](#what-is-where) helps you find the file, and [Pick a task](#pick-a-task) has ideas.

### 5. Check it

```bash
./dev check
./dev test
```

`check` takes seconds and looks at design, components and the layout of the code. For everything it finds it says what to do. `test` runs only the tests that belong to your change; the first time it builds them, which takes from a few minutes to a quarter of an hour.

### 6. Open the pull request

Save your change with one line that says what it does:

```bash
git add -A
git reset -q crates/engine-web/dist/index.html
git commit -m "Menu: Films"
```

The second line leaves out a file that `./dev run` builds; it does not belong in your change.

Then send it. The easiest way is the program [GitHub CLI](https://cli.github.com): `gh auth login` once, then

```bash
gh pr create --web
```

It makes your own copy of the project on GitHub ("fork"), uploads your branch and opens the form in the browser. Without it: press **Fork** on GitHub, upload your branch to your fork and open the pull request there.

Fill in the form. A picture before and after helps most; `./dev picture settings/libraries before` saves two of a page, wide and as on a phone, while `./dev run` and `./dev web` are open. "I could not try it in Safari" is a good answer. GitHub runs the same checks; for a first pull request a maintainer has to start them.

## What is where

| You want to change | Look here |
|---|---|
| a text | `web/src/lib/i18n/` |
| a page of the web interface | `web/src/routes/`, its parts in `web/src/lib/` |
| buttons, rows, colors that all pages share | [COMPONENTS.md](COMPONENTS.md) lists them, [DESIGN.md](DESIGN.md) says how to use them |
| what the server answers to the web interface and the apps | `crates/engine-api-swiftly/` |
| libraries, titles, playback: the rules | `crates/engine-core/` |

More in [the start page](docs/contributing/START.md#where-things-are) and [DEVELOPING.md](DEVELOPING.md).

## Pick a task

- **No idea yet?** [Small tasks for the start](https://github.com/paulherter/swiftly-engine/issues?q=is%3Aopen+label%3A%22good+first+issue%22). Are there none, take something that annoys you, or ask on [Discord](https://discord.gg/MeGwfv3UwN).
- **Fix a bug:** [the bug guide](.agents/skills/fix-a-bug/SKILL.md).
- **Build something new:** for a new page or a new behavior open an issue first, so nobody works twice on the same thing; a small addition needs none. Then [the feature guide](.agents/skills/add-a-feature/SKILL.md). When it is finished, let someone else go through [the review list](.agents/skills/review-a-feature/SKILL.md).
- **Make something faster:** [the speed guide](.agents/skills/make-it-faster/SKILL.md).

A few rules cannot be seen in the code. They are in [the start page](docs/contributing/START.md#rules-the-code-does-not-show), one screen long.

## AI tools

AI tools are welcome here, and so is work done entirely by hand; both use the same commands and get the same review. Whoever sends a change has run and tested it and can explain what it does. Give your tool [docs/contributing/START.md](docs/contributing/START.md) first: it leads to the guides in [.agents/skills](.agents/skills) and to the design rules in [DESIGN.md](DESIGN.md).

## If it does not start

`./dev doctor` finds missing programs by itself. The words on the left are what the terminal or the browser says.

| You see | Do |
|---|---|
| "missing: npm" or another program | `./dev doctor` prints the line that installs it |
| "Node.js … is too old" | The same: `./dev doctor` prints the line for a newer one |
| "Port 8096 is in use" | Another server runs on this computer, maybe Jellyfin: `SWIFTLY_PORT=8097 ./dev run`, then open port 8097 |
| "The settings folder /config is not writable." | You started the server by hand, without its settings. Use `./dev run` |
| "The web interface is not built in this binary." | The same: `./dev run` builds it first |
| "could not find `Cargo.toml`" or "./dev: No such file or directory" | You are not in the folder of the code: `cd swiftly-engine` |
| "cargo: command not found" | Rust is missing, or this terminal is older than Rust: open a new one |
| "rustc … is not supported by the following packages" | This is the Rust of your distribution. Install Rust with [rustup](https://rustup.rs); the right version then comes by itself |
| Titles have no posters and plots | That is right for a build of your own: it has no key for TMDB. You can enter one in the settings |
| "No space left on device" | Free about 10 GB. `cargo clean` empties `target/`, the test server too |

Something else? Ask in an [issue](https://github.com/paulherter/swiftly-engine/issues/new/choose) or on [Discord](https://discord.gg/MeGwfv3UwN), with the last twenty lines of the terminal and the name of your system.

## How pull requests are merged

1. **Open the pull request against `main`.** `main` always has the code of the newest version: each one is published here as one commit. Say what changes
   and why, and link the issue if there is one. For a first contribution GitHub may wait until a maintainer starts the checks.
2. **A maintainer reads and tests it.** Your branch is applied to the current development state, built and tested, and you hear what we found. Not every
   change fits, which is why asking first helps.
3. **Small fixes are made on your branch.** Please leave **"Allow edits by maintainers"** on. A maintainer then adds them as one separate commit on top of
   yours; your own commits stay as they are.
4. **The merge happens on GitHub,** with a merge commit, so your commits keep your name and you show up as a contributor. Nothing is copied by hand.
5. **It ships with the next version,** and the pull request or issue gets a "Fixed in" note that names it.

If a pull request touches a path that is not part of the public repository, we say so in the review and ask you to leave it out.

## Guidelines

- Keep a change focused on one thing and explain the reason in the pull request.
- Add or update tests with the code. Do not weaken a test or a check in the same change it judges.
- Do not copy code from other media servers. Describe the behavior you need in the issue instead.

Please also read the [Code of Conduct](CODE_OF_CONDUCT.md). Report security problems privately, as described in [SECURITY.md](SECURITY.md).

## Texts

The web interface speaks English and German and follows the language of the browser, unless the person chose one. All texts are in `web/src/lib/i18n/`, a few small files by area.

**Format.** One entry per text: `'<key>': '<English>',`. The key is the German wording and also what German readers see. In a page it is used as `t('<key>')`. Something in braces, like `{name}` or `{n}`, is filled in later and must stay exactly as it is. A word after `|` at the end of a key tells two meanings of one word apart and is never shown.

**Fix an English text.** Search for the wrong words in `web/src/lib/i18n/`, change the right side of the line, open a pull request. No build needed.

**Fix a German text.** The key itself changes, so change it in the file and in every place that uses it: `grep -rn "<the text>" web/src`. Or open an issue with the better wording, and we do it.

**Add a text.** Use `t('…')` in the page and add the English line to the file of its area. You write no German? Put a plain German-looking key or the English words on both sides and say so in the pull request. `npm run check` in `web/` finds a text without its English line.

More languages are not possible yet. If you would like one, say so in an issue.

## Reporting bugs

Open an issue; the form asks for the version, the app or browser, what you did and what happened. For an app that does not work with the server there is a form of its own. Lines from the log help most. Remove tokens, addresses and private paths first.

## License

By contributing you agree that your contribution is licensed under the [Mozilla Public License 2.0](LICENSE), like the rest
of the project.

### Design files

The Swiftly design files are licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/): you may use, change and share them, also commercially, if you credit "Swiftly" with a link to https://swiftlyplayer.com and say what you changed. This covers `DESIGN.md` and the design files published with the project.

**Not included** are the Swiftly name, the logo, the app icons and the looks; they stay protected ([trademarks](https://github.com/paulherter/swiftly-player/blob/main/TRADEMARKS.md)). The code, including the components and tokens, stays under the Mozilla Public License 2.0. The typeface and the icons keep their own licenses.

By contributing to the design files you agree that your contribution is
licensed under CC BY 4.0 too. The Swiftly name, the logo, the app icons and
the looks are not part of that license and stay protected, also where a
contribution shows or changes them.
