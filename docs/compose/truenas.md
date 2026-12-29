# TrueNAS SCALE

Two ways. Neither has been run on a real TrueNAS yet (not tested).

## A. Catalog app (once the catalog lists it)

The app files are in [deploy/truenas/ix-dev/community/swiftly](../../deploy/truenas/ix-dev/community/swiftly) in the format of the
TrueNAS community apps. They are not submitted to the TrueNAS catalog yet, so for now you cannot pick Swiftly in Apps > Discover.
When it is listed: Apps > Discover Apps > Swiftly > Install, pick the media folder, done. The questions are the port,
the user and group id (default 568), the config and cache storage (default: managed by TrueNAS), the read-only media folder and an
optional Intel/AMD graphics chip.

## B. Custom App with YAML (not tested)

TrueNAS SCALE 24.10 and later: Apps > Discover Apps > Custom App > "Install via YAML".

1. Create a dataset for `config` and one for `cache`, and give the media dataset read access to the user you pick.
2. Paste [plain.yml](plain.yml). Replace the three volume lines with host paths of those datasets, and set `PUID` and `PGID`
   to the user and group ids that own the media (TrueNAS apps user: 568).
3. For an Intel or AMD chip add the `devices` block from [vaapi-qsv.yml](vaapi-qsv.yml).
4. Open `http://<truenas>:8096`. The setup key is the text in `config/setup-token` (open it in the dataset share);
   `README-FIRST.txt` next to it says the same.

## Hardening on TrueNAS

The Custom App path keeps every line of `plain.yml`. The catalog app is rendered by TrueNAS's own helper library; it sets
`no-new-privileges` itself, and the capabilities are listed in `app.yaml`. We could not confirm yet that the library can
mount the root filesystem read-only, so the catalog app may run without `read_only`.
