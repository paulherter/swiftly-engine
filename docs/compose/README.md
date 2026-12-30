# Compose files and templates

Pick `plain.yml` or `hardened.yml`, save it as `docker-compose.yml`, change the user and the media path, and run `docker compose up -d`. `vaapi-qsv.yml` and `nvidia.yml` are not complete files: copy their lines into the one you picked. The image is `ghcr.io/paulherter/swiftly-engine:beta`; for a fixed version write its number instead of `beta` (for example `:0.1.0-beta.1`). Then open `http://<host>:8096`.
The first start writes a one-time setup token to `config/setup-token`, and a note `config/README-FIRST.txt` next to it that says where it is. Open the token file in your file manager (or run `docker compose exec swiftly-engine cat /config/setup-token`) and enter it on the setup page; see the [README](../../README.md#first-setup).

The files in this folder, and the ones under `deploy/` listed below, are written by `python3 scripts/gen-templates.py` from the one spec `deploy/templates/spec.yml`. Do not edit them by hand: change the spec and run the script again. The tests named below ran with images we built ourselves.

| File | For | Tested on |
|---|---|---|
| [plain.yml](plain.yml) | Any Docker host; starts as root for a moment to apply `PUID`/`PGID`, then drops it | Synology-type NAS with Intel (x86-64) |
| [hardened.yml](hardened.yml) | Strictest setup: the container never has root, you set `user:` | Started with these flags (read-only root, `user: 1000:1000`, all capabilities dropped, no new privileges): healthy, process runs as 1000. With rootless Podman add `userns_mode: keep-id` (or run `podman unshare chown` on the config folder); `chown 1000:1000` alone only works for Docker |
| [caddy.yml](caddy.yml) | Use outside your home: with Caddy for HTTPS in front, on the network of the host. Docker on Linux | Not yet tested as a whole |
| [vaapi-qsv.yml](vaapi-qsv.yml) | Intel Quick Sync and AMD VAAPI: adds `/dev/dri` | Intel Quick Sync on the NAS above; AMD not yet tested |
| [nvidia.yml](nvidia.yml) | NVIDIA cards (NVENC) with the NVIDIA Container Toolkit | Not yet tested; the encoder settings are covered by argument tests only |
| [unraid-swiftly-engine.xml](unraid-swiftly-engine.xml) | Unraid Docker template | Not yet tested |
| [deploy/portainer/templates.json](../../deploy/portainer/templates.json) with [stack.yml](../../deploy/portainer/stack.yml) | Portainer: App Templates URL (type 3 stack from this repository). Fill in the media folder, PUID and PGID; config and cache are named volumes | Not tested |
| [deploy/casaos/docker-compose.yml](../../deploy/casaos/docker-compose.yml) | CasaOS: custom install or app store (`x-casaos` block, data under `/DATA/AppData`, media from `/DATA/Media`) | Not tested on CasaOS; not submitted to any app store |
| [deploy/umbrel/](../../deploy/umbrel) | Umbrel: `umbrel-app.yml` and compose with `app_proxy` for a community app store | Not tested on Umbrel; the official store also wants the image pinned by digest; not submitted. No `read_only`/`cap_drop`/`no-new-privileges` yet, unclear whether Umbrel allows them |
| [synology.md](synology.md) | Synology Container Manager, five clicks without SSH | Compose file tested on a Synology-type NAS; the click path not yet walked through by a second person |
| [ugreen.md](ugreen.md) | UGREEN UGOS Pro Docker project, same file | Not tested (no device) |
| [truenas.md](truenas.md) with [deploy/truenas/ix-dev/community/swiftly](../../deploy/truenas/ix-dev/community/swiftly) | TrueNAS SCALE: Custom App with YAML, and the files for a catalog app | Not tested on TrueNAS; not submitted to the catalog; the catalog validator has not been run |

For graphics chips see [HARDWARE.md](../HARDWARE.md).

On Unraid, what the server says is under **Logs** (click the container, then Logs), not under **Console**: that is a command line inside the
container. For an update: Docker > Check for Updates, then "apply update" at the container.

"Tested" means it was started and played a file on that setup. Untested files follow the same image and the same options as
the tested one, but may need a small change. Tell us what you had to change in an issue.

## Ports

| Port | Use | Needed |
|---|---|---|
| 8096/tcp | Web interface and both APIs | Yes |
| 7359/udp | Lets apps on the same network find the server | No. Needs host networking or a published port, and a host firewall (ufw, a NAS firewall) must allow 7359/udp from your local network. The line under `ports` is `- "7359:7359/udp"`. With a published port also set `SWIFTLY_PUBLISHED_URL` to the address the apps should use (`http://192.168.1.10:8096`): a container does not know it, and without it the server does not answer. Set `SWIFTLY_DISCOVERY=false` to turn it off, for example when a Jellyfin on the same host already answers there |

## Folders

| In the container | Holds | Notes |
|---|---|---|
| `/config` | Database, nightly backups, settings, setup token | Back this folder up. Put it on a local disk, not on a network share |
| `/cache` | Pictures, subtitles, scrub previews, converted copies | Has size limits and can be deleted; pictures are made or fetched again by themselves after the next start or scan |
| `/media` | Your files | Mount it read-only |

To watch in the app: [Connect Swiftly Player](../CONNECT-SWIFTLY-PLAYER.md).

## Outside your home

Never open the port of the server (8096) directly to the internet, not in the router and not in its IPv6 firewall. Put Caddy or another
reverse proxy with HTTPS in front: [caddy.yml](caddy.yml) has both, [the FAQ](../FAQ.md#can-i-use-it-outside-my-home) explains it.

The server has to see the real address of a visitor to know who is at home. It does with Docker on Linux, with `ports:` as in `plain.yml`
(visitors by IPv4) or with `network_mode: host` as in `caddy.yml` (IPv4 and IPv6). Docker Desktop (Windows, Mac), rootless Docker and
rootless Podman replace it with an address of their own. Use them at home only, and give every account a password.
