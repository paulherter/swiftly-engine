# UGREEN NAS (UGOS Pro)

Not tested. We have no UGREEN device here, so this guide follows UGREEN's own Docker app and the same file as every other
NAS. If a step looks different on your model, please tell us in an issue.

1. **Folders.** Files app > create `docker/swiftly/config` and `docker/swiftly/cache` in a shared folder. Your media stays where it is.
2. **Project.** Docker app > Project > Create > "Compose" (the wording differs a little between UGOS versions). Name it `swiftly`.
3. **Paste** [plain.yml](plain.yml).
4. **Edit the paths.** The three volume lines need the full paths of your folders, for example `/volume1/docker/swiftly/config:/config`,
   `/volume1/docker/swiftly/cache:/cache` and `/volume1/<media share>:/media:ro`. Set `PUID` and `PGID` to the user and group ids
   that own your media (a UGOS shell or the user details show them; many UGREEN systems use `1000`).
5. **Start it** and open `http://<nas>:8096`. The setup key is in the file `setup-token` in the `config` folder; `README-FIRST.txt` next to it explains it.

Graphics chip: add the `devices` block from [vaapi-qsv.yml](vaapi-qsv.yml) only if `/dev/dri` exists on your model.
All hardening lines of the file (`read_only`, `no-new-privileges`, `cap_drop`) are standard Compose and should work; not yet confirmed on UGOS.
