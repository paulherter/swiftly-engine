# Switching from Jellyfin to Swiftly

This is the order of the day. The details of each import source are in [MIGRATION.md](MIGRATION.md).

## What works today, and what does not

- **Works:** the database file of Jellyfin 10.11 and 12.x, and a running Jellyfin of any version through its address and an API key.
- **Not tested:** Jellyfin 10.7, 10.8 and 10.9 database files. 10.10 keeps its data in two files (`jellyfin.db` and
  `library.db`); the importer reads them, tested only with files from a fresh 10.10.7 test server. For older versions use
  the running-server way.
- **Passwords** come over with the database file. A running server does not hand them out, so the first sign-in of each
  person asks the old server whether the password is right (for 90 days after the move). Let it run until everybody has signed in.
- **Jellyfin apps are supported.** Apps that talk to the normal Jellyfin API work with Swiftly; the table below names the
  ones that were run against it. Apps that show Jellyfin's own web interface instead of their own screens (the official
  Android app, Jellyfin Media Player) do not work, because Swiftly does not serve that web interface.
- **Music in the browser is hidden in this beta.** Music apps are not affected.
- **Devices stay signed in** when you import from the data folder: every device used in the last 90 days goes on without a new
  sign-in, and Sonarr, Radarr and other programs keep their key. Swiftly stores only a fingerprint of each token. From a
  running server the keys of the programs come over, the devices sign in again once: Jellyfin does not hand their tokens out.

## 1. Before

1. Back up Jellyfin's data folder (`config` and `data`).
2. Write down the Jellyfin version, its port and the address your apps use.
3. Write down which apps you use. Look them up in the table in step 5.

## 2. Stop Jellyfin

Stop it before Swiftly starts on the same port. Never run both with the same server id (step 3) at once: apps and Seerr
get confused.

## 3. Start Swiftly on the same port

Use the [Compose file](compose/plain.yml). It listens on 8096, like Jellyfin. If Jellyfin must keep running for a while,
publish `8097:8096` instead and switch back later. Then apps with the old address need a new one.

Two things make the apps keep their saved server:

- **Same server id.** Apps remember a server by its id. The import from the data folder takes it over by itself, at once and
  without a restart, as long as no app has signed in to Swiftly before. So import first, then open the apps.
  - By hand: `SWIFTLY_SERVER_ID=<the id>` in the Compose file for the very first start, or
    `PUT /swiftly/v1/admin/server-id` with `{"serverId": "<the id>"}` as the administrator. Jellyfin keeps the id in `data/device.txt`.
  - Once an app has signed in, the id stays (`409 server_id_locked`). An id never changes under running apps.
  - If you start Jellyfin again later, two servers share one id. Do not run both.
- **Discovery.** Port 7359/udp lets apps on your network find the server. If a Jellyfin on the same host still answers
  there, set `SWIFTLY_DISCOVERY=false`.

## 4. Import

1. You do not have to set up libraries. The wizard asks "Coming from Jellyfin?" right after the first account and takes over
   the libraries of Jellyfin: names, kinds, folders, language and who may see which. Your folders may be mounted under other
   paths than before; Swiftly recognises them by their titles and asks only for those it does not find.
2. Choose your way:
   - Jellyfin 10.10, 10.11 or 12.x: mount the data folder read-only at `/import/jellyfin` and open the import in the
     web (first-run setup, or Settings > Connections > Move from another server). Mount the whole folder, not only the database: the language of a library is in
     `root/default/<library>/options.xml`, the server's language in `config/system.xml`.
   - Any version, still running: enter its address and an API key (Jellyfin: Dashboard > API Keys) in
     the first-run setup, or later in Settings > Connections > Move from another server.
3. The first-run setup shows a preview, first of the libraries, then of the people. The settings page shows how many people there are and which
   libraries come, and the full report afterwards. Nothing is written until you confirm. In between Swiftly
   reads your titles once; the page waits for it.
4. From the data folder, people keep their Jellyfin password (the report counts them). From a running Jellyfin too, as
   long as it still runs at their first sign-in. When a person had none, give them access with an invite link (Settings > People > the person > New invitation link).
   Who was hidden on Jellyfin's sign-in page (often everybody but the first person) is not in the list here either: they
   choose "Someone else" and type their name, or you show them with Settings > People > the person > Show on the sign-in page.
5. If somebody could not see everything in Jellyfin, a child for example, look through the titles the report names for them. A
   film that was moved and renamed may not be recognised as the hidden one:
   [the two cases](MIGRATION.md#moving-to-swiftly-engine).

## 5. Apps

"Run" means the app was started against a real Swiftly and played a file. "Replay" means only its requests were checked
in tests. Details: [LIMITATIONS.md](LIMITATIONS.md).

| App | Status | On first start |
|---|---|---|
| Swiftly Player 1.2.0 or newer | iPhone simulator, and Linux against a test server; other devices not checked | [Connect Swiftly Player](CONNECT-SWIFTLY-PLAYER.md) |
| Findroid | Run | Open the address, sign in again |
| Streamyfin | Run | Open the address, sign in again |
| Finamp | Run | Open the address, sign in again |
| Feishin | Run | Add the server, sign in again |
| Kodi with JellyCon | Run (films; a music track did not start) | Add the server, sign in again |
| Swiftfin | Replay only | Not guaranteed |
| Infuse | Replay only | Not guaranteed |
| Symfonium | Replay only | Not guaranteed |
| Official Android app, Jellyfin Media Player | Not supported (they load Jellyfin's web interface) | Use another app |
| Jellyfin app on Samsung and LG TVs | Not yet | Use another device |

With the same address and an import from the data folder, apps go on where they were. Otherwise "sign in again" holds:
most apps keep the saved server and ask for the password once.
Apps that find the server by itself (discovery) may need a manual address.

## 6. Seerr, Radarr, Sonarr

Point each one at `http://<host>:8096`. A container name such as `http://jellyfin:8096` no longer works. Their keys
from Jellyfin keep working after the import; a new one comes from Settings > Connections > Keys for programs. Seerr's linked people stay linked, because every imported person keeps the old
Jellyfin user id. See [MIGRATION.md](MIGRATION.md#seerr-and-other-request-tools) for Radarr and Sonarr.

## 7. Roll back

The import never writes to Jellyfin. To go back: stop Swiftly, start Jellyfin again. Watched marks made in Swiftly after the
move are not copied back.
