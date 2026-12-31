# Plugins

A plugin is a small program that runs inside the server, closed in. It hears events, may talk to the addresses it names, and may do
a few checked things. Plugins of Jellyfin can not run here: they are .NET code inside Jellyfin's own process.

If your tool can listen on an address, a webhook is simpler ([API.md](API.md)).

**A plugin can:** hear the events of the webhooks, send requests to the addresses in its manifest, keep up to 1 MiB of its own, have
settings, mark the title of the event as watched, tag it, put it into a collection, and send a notification.

**A plugin can not:** read or write files, open a connection of its own, see the library or the people beyond what the event says,
reach another plugin or its settings, add pages or buttons, play or convert anything.

## Install

Settings > Connections > Plugins > Add plugin, administrators only. Plugins come from sources. Ours is there from the start and can
be removed; to add another one enter the address of its GitHub project or of its list. A source is asked only when you open one of
these pages.

Before the install you see what the plugin hears about, where it connects to, what it may do, which settings it asks for, and its
SHA-256. A new plugin is off:
fill in its settings and switch it on.

Updates come from the same source and are never installed by themselves. The question before an update shows what the new version
asks for on top. The switch, the settings and the store stay. A source that gives another file for a version it already had is
refused, and so is a file that asks for something else than the list says.

Whoever runs a source decides what is in it. The name of an author is only text. Install from sources you trust.

The list of plugins with their settings is part of every backup, the files in `plugins/` of the config folder are not. After a move
to another machine a plugin says that its file is missing; "Install again" on its page brings it back with its settings.

## Build your own

You need [Rust](https://rustup.rs) and Python 3. Any other language works too if it can make a plain WebAssembly module without WASI.

1. Get WebAssembly for Rust, and the template:

   ```sh
   rustup target add wasm32-unknown-unknown
   git clone --depth 1 https://github.com/paulherter/swiftly-engine
   mkdir -p my-things/plugins/files
   cp -r swiftly-engine/plugins/template my-things/hello
   cp swiftly-engine/plugins/make-list.py my-things/
   cd my-things
   ```

2. Say who it is in `hello/manifest.json`: another `id` (`hello-kim`), `name`, `author` and `about`. The template hears `playback_stop`
   and sends a notification to whoever saw a title to the end.

3. Change what it does in `hello/src/lib.rs`. `on_event` runs once for every event. `hello/src/swiftly.rs` holds the few lines between
   you and the server; leave it as it is.

4. Build it:

   ```sh
   RUSTFLAGS="--remap-path-prefix=$HOME=~" cargo build --release --target wasm32-unknown-unknown --manifest-path hello/Cargo.toml
   cp hello/target/wasm32-unknown-unknown/release/my_plugin.wasm plugins/files/hello-kim-0.1.0.wasm
   ```

   `RUSTFLAGS` keeps the name of your home folder out of the file.

### Test it

Start a server of your own with `SWIFTLY_PLUGINS_DEV_DIR` set to the folder with the `.wasm` file (in a container: the path inside
it). "Add plugin" then shows a source "Development" with every `.wasm` file of that folder. Install yours, switch it on, watch a film
to the end. What `swiftly::log` writes is on the page of the plugin. After a new build open the page again: it offers the update, also
with the same version. Do not set this on a server other people use.

### Publish it

1. Write the list: `python3 make-list.py plugins "Kim's plugins"`. It reads every file in `plugins/files` and makes `plugins/index.json`.
2. Push `plugins/` to a public GitHub repository. Its address is your source: `https://github.com/kim/my-things`. Any other place works
   too; then the source is the address of `index.json`. It has to be public and HTTPS, never in a home network, and without a `?`.
   Another branch or commit is a source of its own: the address of its `index.json` on GitHub.
3. For a new version raise `version` in the manifest, build, give the file a new name, write the list again. Never change a file that
   is out: servers refuse it.

`plugins/` of this repository is a source like that. `new-by-year` and `milestones` are in its list; `watched-films` is an example that
sends requests to an address from its settings.

### The manifest

JSON in the custom section `swiftly.manifest` of the file, so that the SHA-256 covers it too. The template puts it there.

| Field | |
|---|---|
| `api` | `1` |
| `id` | 3 to 40 of `a-z`, `0-9`, `-`, `_`, a letter first. It never changes: an update has the same |
| `name`, `author` | shown before the install. Letters of one script in every word, digits and a few signs. "Swiftly" and words like "Server" are taken, for a source too |
| `version` | one to four numbers with dots, `1.2.0` |
| `about`, `aboutDe?` | what it does, in one sentence |
| `events` | at least one, the names from [API.md](API.md), section "Webhooks out". `item_added` comes for every single film here |
| `hosts` | public names it connects to (`api.example.com`, also `api.example.com:8443`), HTTPS only; or `setting:<key>`, the address an administrator enters in that setting. It may be in the home network; one that was public when it was entered has to stay public. Never the server itself (`localhost`). At most 10 |
| `rights` | `played`, `tags`, `collections`, `notify` |
| `settings` | at most 20 of `{key, label, labelDe?, kind, required?}`; `kind` is `text`, `number`, `switch`, `url` or `secret` |

A field the server does not know is refused. A manifest with a higher `api` is refused as made for a newer server.

### What the module has

It exports `memory`, `alloc(len) -> pointer` and `on_event(pointer, len) -> 0 or an error number`. It imports two functions of
`swiftly` and nothing else:

- `call(pointer, len) -> length`: a request as JSON; the length of the answer comes back.
- `take(pointer, len) -> length`: copies the answer into the memory of the plugin.

Every event gets a fresh instance. What has to last goes into the store. The event is the body of a webhook as described in
[API.md](API.md).

| Request | Answer (`{"ok": true, ...}`) |
|---|---|
| `{"op": "log", "level": "info", "text": "..."}` (`info`, `warn`, `error`) | |
| `{"op": "settings"}` | `settings`: the values by key, secrets and addresses in full |
| `{"op": "kv_get", "key": "..."}` | `value`: a text or `null` |
| `{"op": "kv_set", "key": "...", "value": "..."}`, `{"op": "kv_delete", "key": "..."}` | |
| `{"op": "http", "request": {"method", "url", "headers", "body"}}` | `status`, `contentType`, `body` |
| `{"op": "action", "action": {"type": "..."}}` | |

The actions: `mark_played`, `mark_unplayed` (right `played`); `add_tag`, `remove_tag` with `tag` (right `tags`); `add_to_collection`,
`remove_from_collection` with `collection`, the name (right `collections`); `notify` with `text` (right `notify`).

An action never names a person or a title. It is always the person and the title of the event:

- `mark_played` works for that person alone, and only if they may see the title.
- A tag that decides what somebody may see (parental controls) can not be added or removed. A tag of a plugin stands beside the
  others and locks nothing; only one a plugin added can be removed. It can hide a title for somebody, and it never opens one,
  until a person adds the same tag.
- A collection is visible to everybody who may see its titles.
- `notify` goes to the person of the event, or to the administrators when it is about nobody. It stands under the name of the plugin.

A refusal is `{"ok": false, "error": "<word>"}`, for example `not_understood`, `right_missing`, `host_not_allowed`, `address_not_valid`,
`header_not_allowed`, `unreachable`, `answer_too_large`, `store_full`, `too_many`, `no_user`, `no_item`, `not_found`, `not_allowed`,
`not_possible`. New words may come; treat one you do not know as a failure.

## Limits

| | |
|---|---|
| File | 4 MiB; 1 MiB of code in at most 5,000 functions, 64 KiB and 1,000 variables each, 50 parameters and one result; not very many branches and variables together; 200 types, 100 globals, 100 pieces of data |
| Memory | 64 MiB |
| Own computing | 5 seconds per event, and about a billion instructions; 5 minutes per hour, after that events are dropped |
| One event with all waiting | 30 seconds |
| Requests to the outside | 10 per event, 10 seconds and 1 MiB each way, no redirects |
| Tags | 10 of plugins on one title |
| Actions | 20 per event; per hour 20 messages, 100 new collections and 10,000 changes in all |
| Calls to the server | 1000 per event; 50 lines of log |
| Store | 1 MiB; written only when `on_event` returned 0 |
| Waiting events | 256; more are dropped, and the page of the plugin says so. New titles of a large scan wait for up to half an hour |
| Plugins | 20; two compute at the same time |

There are no files, no network of its own, no clock, no random numbers and no threads. After three failures in a row (a crash, a
limit, or an `on_event` that did not return 0) the server switches the plugin off, says why on its page, and the administrators
see it among the problems of the server. The same happens when the server itself ended while it was starting the plugin, or three
times in a row during an event of it, and when the folder of the plugins can not be written to.

### The list of a source

`index.json` is `{"api": 1, "name": "...", "plugins": [...]}`, at most 1 MiB and 200 plugins. Every entry has the fields of the manifest
without `settings`, and `file` (an address, whole or as seen from the list) and `sha256`. Entries that are wrong are left out. The
manifest in the file has the last word: it has to say the same.

## For the server's API

Administrators only, `/swiftly/v1`:

- `GET /admin/plugins`: `{plugins: [...]}`. Secrets and addresses never come back.
- `GET /admin/plugins/catalog`: `{sources: [{id, name, address, own, error, plugins}]}`. Every plugin has a `state`: `new`, `installed`,
  `update`, `too_new`, `changed`, `elsewhere` (installed from another source) or `invalid`. Lists count as read for ten minutes;
  `?fresh=true` asks again.
- `POST /admin/plugins/sources {address}`, `DELETE /admin/plugins/sources/{id}`. At most 10. What was installed from one stays.
- `POST /admin/plugins/check {source, plugin}`: gets the file and says what it is and asks for, with `ticket` and `sha256`; for an update
  also `replaces.more`, what it asks for on top. Installs nothing.
- `POST /admin/plugins {ticket, sha256}` installs exactly that file. A ticket is good once and for 15 minutes.
- `PATCH /admin/plugins/{id} {enabled?, settings?}`: `null` empties a setting, one that is not named stays.
- `DELETE /admin/plugins/{id}` removes the plugin, its settings and its store.
