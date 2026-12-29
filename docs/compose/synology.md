# Synology (Container Manager)

Five clicks, no SSH. Needs DSM 7.2 or newer with the Container Manager package installed.

1. **Folders.** File Station > `docker` > New folder `swiftly`, and inside it two folders: `config` and `cache`.
   Your movies, series and music stay where they are.
2. **User id.** Control Panel > User & Group > pick the user that owns your media > Edit > the id is shown in the details
   (on a default DSM install the first admin is `1026`, the group `users` is `100`). Keep these two numbers for step 4.
3. **Project.** Container Manager > Project > Create. Name `swiftly`, path `/docker/swiftly`, source "Create docker-compose.yml".
   Paste [plain.yml](plain.yml).
4. **Edit three things in the pasted text.** `PUID` and `PGID` from step 2; the three volume lines: use the full paths of
   your folders, for example `/volume1/docker/swiftly/config:/config`, `/volume1/docker/swiftly/cache:/cache` and
   `/volume1/video:/media:ro` (the media folder stays read-only). Then Next, Next, Done.
5. **Open it.** `http://<nas>:8096`. The setup key is the text in the file `setup-token` in your `config` folder: open it in
   File Station (right-click > Open with Text Editor). The file `README-FIRST.txt` next to it says the same.

## Intel graphics chip (optional)

Add the `devices` block from [vaapi-qsv.yml](vaapi-qsv.yml) in step 4. If `/dev/dri` does not exist on your model, it has no
graphics driver for containers: Swiftly then uses the processor, or no conversion at all while video conversion is off (the default).

## Ports

DSM itself uses 5000 and 5001. 8096 is free unless Jellyfin or Emby already run on the NAS. To run two servers side by
side, change the left side of the port line (`8097:8096`) and set `SWIFTLY_DISCOVERY=false` on one of them.

## Hardening

The file keeps `read_only`, `no-new-privileges` and `cap_drop: [ALL]` (with the few capabilities Swiftly needs for PUID/PGID).
Container Manager's Project view accepts all of them. If a DSM version refuses a line, remove only that line and tell us.

## Status

Tested on a Synology-type NAS with Intel (x86-64) through Docker Compose. The five clicks above were not yet walked through
by a second person. There is no Synology package (SPK); that comes later, if at all.
