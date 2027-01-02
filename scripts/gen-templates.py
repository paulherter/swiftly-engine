#!/usr/bin/env python3
"""Writes every install template from deploy/templates/spec.yml (one source, no drift).

  python3 scripts/gen-templates.py           write the files
  python3 scripts/gen-templates.py --check   fail when a file on disk differs from the spec, or is not valid YAML/JSON/XML

Standard library only. The spec uses a small YAML subset that the reader below understands; when PyYAML
is installed, --check also proves that the reader and PyYAML see the same spec.
"""
import json, os, re, subprocess, sys, shutil
import xml.etree.ElementTree as ET
from xml.sax.saxutils import escape, quoteattr

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
SPEC = os.path.join(ROOT, "deploy/templates/spec.yml")
NOTE = "Generated from deploy/templates/spec.yml by scripts/gen-templates.py. Do not edit; change the spec."


# --- spec reader: maps by 2-space indent, `key: value`, `[a, b]`, `- item`; every value is a string ----------
def _scalar(v):
    v = v.strip()
    if v[:1] in "\"'" and v[-1:] == v[:1] and len(v) >= 2:
        return v[1:-1]
    m = re.search(r"\s#", v)
    return (v[: m.start()] if m else v).strip()


def read_spec(text):
    rows = []
    for raw in text.splitlines():
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        ind = len(raw) - len(raw.lstrip(" "))
        if ind % 2 or "\t" in raw[:ind]:
            raise ValueError(f"spec: indent must be 2 spaces: {raw!r}")
        rows.append((ind, raw.strip()))
    pos = 0

    def block(ind):
        nonlocal pos
        out = {}
        while pos < len(rows) and rows[pos][0] == ind:
            line = rows[pos][1]
            m = re.match(r"([A-Za-z0-9_]+):(?:\s+(.*))?$", line)
            if not m:
                raise ValueError(f"spec: cannot read {line!r}")
            key, val = m.group(1), m.group(2)
            pos += 1
            if val is None or val.strip() == "" or val.lstrip().startswith("#"):
                if pos < len(rows) and rows[pos][0] > ind:
                    out[key] = block(rows[pos][0])
                else:
                    out[key] = ""
            elif val.startswith("["):
                inner = val[1 : val.index("]")]
                out[key] = [_scalar(x) for x in inner.split(",") if x.strip()]
            else:
                out[key] = _scalar(val)
        if pos < len(rows) and rows[pos][0] > ind:
            raise ValueError(f"spec: unexpected indent at {rows[pos][1]!r}")
        return out

    return block(rows[0][0]) if rows else {}


# --- generated files -------------------------------------------------------------------------------------
def build(s):
    img = f"{s['image']}:{s['tag']}"
    st = s["stores"]
    port, dport = s["port"], s["discovery_port"]
    caps = ", ".join(s["caps_add"])
    grace = f"{s['stop_grace_seconds']}s"
    hard = f"""    read_only: true
    tmpfs:
      - /tmp
    security_opt:
      - no-new-privileges:true
    # Root is needed only for the first moments (PUID/PGID); then it is dropped for good.
    cap_drop: [ALL]
    # KILL: tini (root) must forward SIGTERM to the engine after it dropped to PUID, or a stop is unclean.
    cap_add: [{caps}]
    logging:
      driver: json-file
      options:
        max-size: "{s['log_max_size']}"
        max-file: "{s['log_max_files']}"
"""
    out = {}
    p = st["plain"]
    # The file people copy: it starts with what to do, not with where it comes from.
    out["docs/compose/plain.yml"] = f"""# Swiftly Engine: save this file as docker-compose.yml, change PUID, PGID and the media path, run `docker compose up -d`, open http://<host>:{port}.
# The tag `{s['tag']}` always is the newest {s['tag']}. For another image or a fixed version set SWIFTLY_IMAGE in a .env file.
services:
  {s['name']}:
    image: ${{SWIFTLY_IMAGE:-{img}}}
    restart: unless-stopped
    stop_grace_period: {grace}     # lets the database close cleanly
    environment:
      - PUID={p['puid']}              # the user that owns your files: `id -u` and `id -g`
      - PGID={p['pgid']}
      - TZ={s['timezone']}         # your time zone: background work runs at night
      # - SWIFTLY_SERVER_ID=...   # optional: take over Jellyfin's server id (see docs/SWITCH-FROM-JELLYFIN.md)
    ports:
      # For your home network only. Never open this port to the internet: put Caddy in front (caddy.yml).
      # Jellyfin used {port} too: stop it first, or use "8097:{port}" while both run.
      - "{port}:{port}"
      # Same server id as your old Jellyfin (data/device.txt)? Set SWIFTLY_SERVER_ID above, before the first start.
      # A Jellyfin on this host that still answers on {dport}/udp: set SWIFTLY_DISCOVERY=false.
    volumes:
      - ./config:/config
      - ./cache:/cache
      - {p['media']}:/media:ro
      # - /path/on/another/disk:/backups   # optional: every backup is also copied here
    # GPU (optional, Intel/AMD): the render group is added for you.
    # devices:
    #   - /dev/dri:/dev/dri
{hard}"""
    out["docs/compose/hardened.yml"] = f"""# {NOTE}
# Strictest variant: the container never has root. Run it as your own user with `user:`
# (PUID/PGID do nothing here). /config and /cache must already belong to that user:
#   mkdir -p config cache && chown {s['hardened_user']} config cache
services:
  {s['name']}:
    image: ${{SWIFTLY_IMAGE:-{img}}}
    restart: unless-stopped
    stop_grace_period: {grace}
    user: "{s['hardened_user']}"          # your uid:gid
    read_only: true
    cap_drop: [ALL]
    security_opt:
      - no-new-privileges:true
    environment:
      - TZ={s['timezone']}
    ports:
      # For your home network only. Never open this port to the internet: put Caddy in front (caddy.yml).
      - "{port}:{port}"
    volumes:
      - ./config:/config
      - ./cache:/cache
      - {p['media']}:/media:ro
      # - /path/on/another/disk:/backups   # optional: every backup is also copied here
    # GPU (optional): without root the render group is not added for you.
    # devices:
    #   - /dev/dri:/dev/dri
    # group_add:
    #   - "{s['hardened_render_group']}"                # `stat -c %g /dev/dri/renderD128`
    tmpfs:
      - /tmp
    logging:
      driver: json-file
      options:
        max-size: "{s['log_max_size']}"
        max-file: "{s['log_max_files']}"
"""
    out["docs/compose/caddy.yml"] = f"""# {NOTE}
# For use outside your home: Swiftly Engine with Caddy in front, which gets the HTTPS certificate by itself.
# For Docker on Linux. Both use the network of the host, so the real address of every visitor arrives, IPv4 and IPv6,
# and the server trusts a proxy on its own machine without further settings.
# 1. Save this file as docker-compose.yml, change PUID, PGID and the media path.
# 2. Put a file named Caddyfile next to it, with your own name instead of tv.example.org:
#      tv.example.org {{
#          reverse_proxy 127.0.0.1:{port}
#      }}
# 3. In the router, forward the ports 80 and 443 to this machine. Never forward {port}, and never open it in the
#    router's IPv6 firewall.
# At home, a device that comes with a public IPv6 address counts as outside. There use the IPv4 address of this machine:
# http://192.168.1.30:{port}, with your own numbers.
services:
  {s['name']}:
    image: ${{SWIFTLY_IMAGE:-{img}}}
    restart: unless-stopped
    stop_grace_period: {grace}
    network_mode: host         # listens on {port}; no `ports` lines here
    environment:
      - PUID={p['puid']}
      - PGID={p['pgid']}
      - TZ={s['timezone']}
    volumes:
      - ./config:/config
      - ./cache:/cache
      - {p['media']}:/media:ro
{hard}
  caddy:
    image: caddy:2
    restart: unless-stopped
    network_mode: host         # listens on 80 and 443
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - caddy-data:/data
      - caddy-config:/config
volumes:
  caddy-data:
  caddy-config:
"""
    out["docs/compose/vaapi-qsv.yml"] = f"""# {NOTE}
# Swiftly Engine with an Intel or AMD graphics chip (VAAPI, Intel Quick Sync).
# Start from plain.yml and add the device below. The render group is added for you when the container starts as root
# (PUID/PGID). With the hardened variant (`user:`), add `group_add` with the group id of /dev/dri/renderD128 instead:
#   stat -c %g /dev/dri/renderD128
# A new server tests the chip and switches video conversion on by itself. On a server that was running before, switch it on in
# Settings > Transcoding; what the chip can do is shown there too.
services:
  {s['name']}:
    devices:
      - /dev/dri:/dev/dri
"""
    out["docs/compose/nvidia.yml"] = f"""# {NOTE}
# Swiftly Engine with an NVIDIA card (NVENC). Needs the NVIDIA Container Toolkit on the host.
# Not yet tested on real NVIDIA hardware: the encoder setup is covered by argument tests only.
# Start from plain.yml, then add these lines to the service (never `privileged: true`):
services:
  {s['name']}:
    environment:
      - NVIDIA_DRIVER_CAPABILITIES=compute,video,utility
      - NVIDIA_VISIBLE_DEVICES=all
    deploy:
      resources:
        reservations:
          devices:
            - driver: nvidia
              count: all
              capabilities: [gpu, video, compute, utility]
    # Older compose versions: `runtime: nvidia` instead of the deploy block.
    # Unraid: add `--runtime=nvidia` under Extra Parameters.
# Consumer cards limit the number of parallel NVENC sessions; Settings > Transcoding says so when it is hit.
"""

    # Unraid
    u = st["unraid"]
    q = lambda v: quoteattr(str(v))

    def cfg(name, target, default, mode, desc, typ, disp, req, val=None):
        val = default if val is None else val
        return (f'  <Config Name={q(name)} Target={q(target)} Default={q(default)} Mode={q(mode)} Description={q(desc)} '
                f'Type={q(typ)} Display={q(disp)} Required={q(req)}>{escape(str(val))}</Config>\n')

    out["docs/compose/unraid-swiftly-engine.xml"] = (
        '<?xml version="1.0"?>\n'
        f'<!-- {NOTE} -->\n'
        f'<!-- Unraid template for {s["title"]}. Save it as /boot/config/plugins/dockerMan/templates-user/{s["name"]}.xml, then\n'
        f'     Docker > Add Container > pick "{s["name"]}". -->\n'
        '<Container version="2">\n'
        f'  <Name>{escape(s["name"])}</Name>\n'
        f'  <Repository>{escape(img)}</Repository>\n'
        f'  <Registry>{escape(s["repo"])}/pkgs/container/swiftly-engine</Registry>\n'
        '  <Network>bridge</Network>\n'
        '  <Privileged>false</Privileged>\n'
        f'  <Support>{escape(s["repo"])}/issues</Support>\n'
        f'  <Overview>{escape(s["overview"])}</Overview>\n'
        '  <Category>MediaServer:Video MediaServer:Music</Category>\n'
        f'  <WebUI>http://[IP]:[PORT:{port}]/</WebUI>\n'
        f'  <ExtraParams>--stop-timeout {s["stop_grace_seconds"]}</ExtraParams>\n'
        + cfg("Web UI", port, port, "tcp", "HTTP port", "Port", "always", "true")
        + cfg("Discovery (optional)", dport, dport, "udp",
              "Lets apps on the same network find the server. Leave it out when another Jellyfin already uses this port.",
              "Port", "advanced", "false")
        + cfg("Config", "/config", u["config"], "rw", "Database, backups and settings", "Path", "always", "true")
        + cfg("Cache", "/cache", u["cache"], "rw", "Images, subtitles, previews and converted copies", "Path", "always", "true")
        + cfg("Media", "/media", u["media"], "ro", "Your movies, series and music (read-only)", "Path", "always", "true")
        + cfg("PUID", "PUID", u["puid"], "", f"User that owns your files (Unraid: {u['puid']})", "Variable", "advanced", "false")
        + cfg("PGID", "PGID", u["pgid"], "", f"Group that owns your files (Unraid: {u['pgid']})", "Variable", "advanced", "false")
        + cfg("Time zone", "TZ", s["timezone"], "", "", "Variable", "advanced", "false")
        + cfg("Intel/AMD graphics (optional)", "/dev/dri", "", "", "Add the device /dev/dri to use hardware conversion",
              "Device", "advanced", "false")
        + '</Container>\n')

    # Portainer: the stack reads PUID, PGID, TZ, MEDIA_PATH from the template form; config and cache are named volumes.
    pt = st["portainer"]
    out["deploy/portainer/stack.yml"] = f"""# {NOTE}
# Portainer stack for the app template (deploy/portainer/templates.json). Portainer fills PUID, PGID, TZ and
# MEDIA_PATH from the template form; config and cache live in named volumes.
services:
  {s['name']}:
    image: ${{SWIFTLY_IMAGE:-{img}}}
    restart: unless-stopped
    stop_grace_period: {grace}
    environment:
      - PUID=${{PUID:-{pt['puid']}}}
      - PGID=${{PGID:-{pt['pgid']}}}
      - TZ=${{TZ:-{s['timezone']}}}
    ports:
      # For your home network only. Never open this port to the internet: put Caddy in front (docs/compose/caddy.yml).
      - "{port}:{port}"
    volumes:
      - swiftly-config:/config
      - swiftly-cache:/cache
      - ${{MEDIA_PATH:?set the media folder}}:/media:ro
{hard}volumes:
  swiftly-config:
  swiftly-cache:
"""
    tpl = {
        "version": "3",
        "templates": [{
            "type": 3,
            "title": s["title"],
            "description": s["overview"],
            "note": "Open http://&lt;host&gt;:%s after the start. The setup key is in the file setup-token in the config volume; "
                    "README-FIRST.txt next to it says how to read it." % port,
            "categories": ["media"],
            "platform": "linux",
            "logo": f"{s['raw_base']}/{s['icon']}",
            "repository": {"url": s["repo"], "stackfile": "deploy/portainer/stack.yml"},
            "env": [
                {"name": "MEDIA_PATH", "label": "Media folder on this host (mounted read-only)", "default": pt["media"]},
                {"name": "PUID", "label": "User id that owns your files", "default": pt["puid"]},
                {"name": "PGID", "label": "Group id that owns your files", "default": pt["pgid"]},
                {"name": "TZ", "label": "Time zone", "default": s["timezone"]},
            ],
        }],
    }
    out["deploy/portainer/templates.json"] = json.dumps(tpl, indent=2, ensure_ascii=False) + "\n"

    # CasaOS
    c = st["casaos"]
    out["deploy/casaos/docker-compose.yml"] = f"""# {NOTE}
name: {s['name']}
services:
  {s['name']}:
    image: {img}
    restart: unless-stopped
    stop_grace_period: {grace}
    environment:
      - PUID={c['puid']}
      - PGID={c['pgid']}
      - TZ={s['timezone']}
    ports:
      - "{port}:{port}"
    volumes:
      - {c['config']}:/config
      - {c['cache']}:/cache
      - {c['media']}:/media:ro
{hard}    x-casaos:
      envs:
        - container: PUID
          description:
            en_US: User id that owns your files
        - container: PGID
          description:
            en_US: Group id that owns your files
        - container: TZ
          description:
            en_US: Time zone
      ports:
        - container: "{port}"
          description:
            en_US: Web interface and apps
      volumes:
        - container: /config
          description:
            en_US: Database, backups and settings
        - container: /cache
          description:
            en_US: Images, subtitles, previews and converted copies
        - container: /media
          description:
            en_US: Your movies, series and music (read-only)
x-casaos:
  architectures:
    - amd64
    - arm64
  main: {s['name']}
  author: Swiftly
  category: Media
  developer: Swiftly
  description:
    en_US: {s['overview']}
  icon: {s['raw_base']}/{s['icon']}
  index: {s['web_path']}
  port_map: "{port}"
  tagline:
    en_US: {s['tagline']}
  title:
    en_US: {s['title']}
"""

    # Umbrel
    um = st["umbrel"]
    out["deploy/umbrel/umbrel-app.yml"] = f"""# {NOTE}
manifestVersion: 1
id: {s['name']}
category: media
name: {s['title']}
version: "{um['version']}"
tagline: {s['tagline']}
description: >-
  {s['overview']}
developer: Swiftly
website: {s['repo']}
dependencies: []
repo: {s['repo']}
support: {s['repo']}/issues
port: {port}
path: "{s['web_path']}"
gallery: []
releaseNotes: ""
submitter: Swiftly
submission: ""
"""
    out["deploy/umbrel/docker-compose.yml"] = f"""# {NOTE}
# Umbrel's official store pins the image by digest (image: name:tag@sha256:...); that pin is added when the first
# public image exists.
version: "3.7"
services:
  app_proxy:
    environment:
      APP_HOST: {s['name']}_server_1
      APP_PORT: {port}
  server:
    image: {img}
    restart: on-failure
    stop_grace_period: {grace}
    environment:
      PUID: "{um['puid']}"
      PGID: "{um['pgid']}"
      TZ: {s['timezone']}
    volumes:
      - {um['config']}:/config
      - {um['cache']}:/cache
      - {um['media']}:/media:ro
"""

    # TrueNAS SCALE catalog app (truenas/apps ix-dev format). Placeholders __X__ are replaced below, so the
    # Jinja braces of the template stay readable.
    tn = st["truenas"]
    ver = tn["version"]
    sub = lambda t: (t.replace("__IMG__", s["image"]).replace("__TAG__", s["tag"]).replace("__NOTE__", NOTE)
                     .replace("__PORT__", s["port"]).replace("__DPORT__", s["discovery_port"])
                     .replace("__PUID__", tn["puid"]).replace("__PGID__", tn["pgid"]).replace("__TZ__", s["timezone"])
                     .replace("__VER__", ver).replace("__REPO__", s["repo"]).replace("__ICON__", f"{s['raw_base']}/{s['icon']}")
                     .replace("__TITLE__", s["title"]).replace("__OVERVIEW__", s["overview"])
                     .replace("__TAGLINE__", s["tagline"]).replace("__CAPS__", ", ".join(f'"{x}"' for x in s["caps_add"]))
                     .replace("__GRACE__", s["stop_grace_seconds"]).replace("__WEB__", s["web_path"]))
    base = "deploy/truenas/ix-dev/community/swiftly/"
    out[base + "app.yaml"] = sub("""# __NOTE__
app_version: __VER__
capabilities:
  - description: Swiftly starts as root only to apply the user and group id, then drops to that user for good.
    name: CHOWN
  - description: Needed to switch to the user and group id you chose.
    name: SETUID
  - description: Needed to switch to the user and group id you chose.
    name: SETGID
  - description: Lets the first start fix the owner of the config and cache folders.
    name: DAC_OVERRIDE
  - description: Lets the first start fix the owner of the config and cache folders.
    name: FOWNER
  - description: Lets the start helper pass a stop request on, so the database closes cleanly.
    name: KILL
categories:
  - media
description: __OVERVIEW__
home: __REPO__
host_mounts: []
icon: __ICON__
keywords:
  - media
  - movies
  - series
  - music
  - jellyfin
lib_version: 2.1.0
maintainers:
  - email: noreply@example.invalid
    name: Swiftly
    url: __REPO__
name: swiftly
run_as_context:
  - description: Swiftly runs as the user and group you pick in the app settings (default 568).
    gid: __PGID__
    group_name: apps
    uid: __PUID__
    user_name: apps
screenshots: []
sources:
  - __REPO__
title: __TITLE__
train: community
version: 1.0.0
""")
    out[base + "item.yaml"] = sub("""# __NOTE__
categories:
  - media
icon_url: __ICON__
screenshots: []
tags:
  - media
  - jellyfin
  - movies
  - music
""")
    out[base + "ix_values.yaml"] = sub("""# __NOTE__
images:
  image:
    repository: __IMG__
    tag: __TAG__
consts:
  swiftly_container_name: swiftly
  config_path: /config
  cache_path: /cache
  media_path: /media
  stop_grace_seconds: __GRACE__
""")
    out[base + "templates/docker-compose.yaml"] = sub("""{# __NOTE__ #}
{% set tpl = ix_lib.base.render.Render(values) %}
{% set c1 = tpl.add_container(values.consts.swiftly_container_name, "image") %}

{% do c1.set_user(0, 0) %}
{% do c1.set_stop_grace_period(values.consts.stop_grace_seconds) %}
{% do c1.add_caps([__CAPS__]) %}
{% do c1.environment.add_env("PUID", values.run_as.user) %}
{% do c1.environment.add_env("PGID", values.run_as.group) %}
{% do c1.environment.add_user_envs(values.swiftly.additional_envs) %}
{% do c1.healthcheck.set_custom_test("/usr/local/bin/swiftly-engine healthcheck") %}

{% do c1.add_port(values.network.web_port) %}
{% if values.network.discovery %}
{% do c1.add_port(values.network.discovery_port, {"protocol": "udp", "container_port": __DPORT__}) %}
{% endif %}

{% do c1.add_storage(values.consts.config_path, values.storage.config) %}
{% do c1.add_storage(values.consts.cache_path, values.storage.cache) %}
{% do c1.add_storage(values.consts.media_path, dict(values.storage.media, read_only=true)) %}

{% if values.gpu.intel_amd %}
{% do c1.add_device("/dev/dri", "/dev/dri") %}
{% do c1.add_group(values.gpu.render_group) %}
{% endif %}

{% do tpl.portals.add(values.network.web_port, {"path": "__WEB__"}) %}

{{ tpl.render() | tojson }}
""")
    out[base + "questions.yaml"] = sub("""# __NOTE__
groups:
  - name: Swiftly
    description: Settings for the server
  - name: User and Group
    description: Who owns your media files
  - name: Network
    description: Ports
  - name: Storage
    description: Where Swiftly keeps its data and where your media is
  - name: Graphics chip
    description: Optional hardware conversion

questions:
  - variable: swiftly
    label: ""
    group: Swiftly
    schema:
      type: dict
      attrs:
        - variable: tz
          label: Time zone
          schema:
            type: string
            default: __TZ__
            $ref:
              - definitions/timezone
        - variable: additional_envs
          label: Additional environment variables
          description: Only for special cases, for example SWIFTLY_DISCOVERY=false. Most people leave this empty.
          schema:
            type: list
            default: []
            items:
              - variable: env
                label: Variable
                schema:
                  type: dict
                  attrs:
                    - variable: name
                      label: Name
                      schema:
                        type: string
                        required: true
                    - variable: value
                      label: Value
                      schema:
                        type: string

  - variable: run_as
    label: ""
    group: User and Group
    schema:
      type: dict
      attrs:
        - variable: user
          label: User id
          description: The user that owns your media files. The default apps user is 568.
          schema:
            type: int
            default: __PUID__
            required: true
        - variable: group
          label: Group id
          description: The group that owns your media files. The default apps group is 568.
          schema:
            type: int
            default: __PGID__
            required: true

  - variable: network
    label: ""
    group: Network
    schema:
      type: dict
      attrs:
        - variable: web_port
          label: Web port
          description: Open this port in your browser, and give it to your apps.
          schema:
            type: dict
            attrs:
              - variable: bind_mode
                label: Port bind mode
                schema:
                  type: string
                  default: published
                  enum:
                    - value: published
                      description: Publish port on the host for external access
                    - value: exposed
                      description: Expose port for inter-container communication
                    - value: ""
                      description: Do not bind this port
              - variable: port_number
                label: Port number
                schema:
                  type: int
                  default: __PORT__
                  min: 1025
                  max: 65535
                  required: true
        - variable: discovery
          label: Let apps find the server on the network
          description: Turn this off when another Jellyfin on this host already uses the discovery port.
          schema:
            type: boolean
            default: true
            show_subquestions_if: true
            subquestions:
              - variable: discovery_port
                label: Discovery port (UDP)
                schema:
                  type: dict
                  attrs:
                    - variable: bind_mode
                      label: Port bind mode
                      schema:
                        type: string
                        default: published
                        enum:
                          - value: published
                            description: Publish port on the host for external access
                          - value: ""
                            description: Do not bind this port
                    - variable: port_number
                      label: Port number
                      schema:
                        type: int
                        default: __DPORT__
                        min: 1025
                        max: 65535
                        required: true

  - variable: storage
    label: ""
    group: Storage
    schema:
      type: dict
      attrs:
        - variable: config
          label: Config storage
          description: Database, backups and settings.
          schema:
            type: dict
            attrs:
              - variable: type
                label: Type
                schema:
                  type: string
                  default: ix_volume
                  enum:
                    - value: host_path
                      description: Host path (a dataset you made)
                    - value: ix_volume
                      description: ixVolume (managed by TrueNAS)
              - variable: ix_volume_config
                label: ixVolume configuration
                schema:
                  type: dict
                  show_if: [["type", "=", "ix_volume"]]
                  attrs:
                    - variable: dataset_name
                      label: Dataset name
                      schema:
                        type: string
                        default: config
                        required: true
                        hidden: true
              - variable: host_path_config
                label: Host path configuration
                schema:
                  type: dict
                  show_if: [["type", "=", "host_path"]]
                  attrs:
                    - variable: path
                      label: Host path
                      schema:
                        type: hostpath
                        required: true
        - variable: cache
          label: Cache storage
          description: Images, subtitles, previews and converted copies. It can grow, so give it room.
          schema:
            type: dict
            attrs:
              - variable: type
                label: Type
                schema:
                  type: string
                  default: ix_volume
                  enum:
                    - value: host_path
                      description: Host path (a dataset you made)
                    - value: ix_volume
                      description: ixVolume (managed by TrueNAS)
              - variable: ix_volume_config
                label: ixVolume configuration
                schema:
                  type: dict
                  show_if: [["type", "=", "ix_volume"]]
                  attrs:
                    - variable: dataset_name
                      label: Dataset name
                      schema:
                        type: string
                        default: cache
                        required: true
                        hidden: true
              - variable: host_path_config
                label: Host path configuration
                schema:
                  type: dict
                  show_if: [["type", "=", "host_path"]]
                  attrs:
                    - variable: path
                      label: Host path
                      schema:
                        type: hostpath
                        required: true
        - variable: media
          label: Media folder
          description: Your movies, series and music. Swiftly only reads it and never changes your files.
          schema:
            type: dict
            attrs:
              - variable: type
                label: Type
                schema:
                  type: string
                  default: host_path
                  hidden: true
              - variable: host_path_config
                label: Host path configuration
                schema:
                  type: dict
                  attrs:
                    - variable: path
                      label: Host path
                      schema:
                        type: hostpath
                        required: true

  - variable: gpu
    label: ""
    group: Graphics chip
    schema:
      type: dict
      attrs:
        - variable: intel_amd
          label: Use an Intel or AMD graphics chip
          description: Passes /dev/dri to the app. Video conversion stays off until you turn it on in Settings > Transcoding.
          schema:
            type: boolean
            default: false
            show_subquestions_if: true
            subquestions:
              - variable: render_group
                label: Render group id
                description: Run `stat -c %g /dev/dri/renderD128` in the TrueNAS shell. On most systems it is 107.
                schema:
                  type: int
                  default: 107
                  required: true
""")
    return out


# --- checks ----------------------------------------------------------------------------------------------
def load_yaml(text):
    """YAML text -> Python data with PyYAML, else Ruby's Psych; None when neither exists."""
    try:
        import yaml
        return yaml.safe_load(text)
    except ImportError:
        pass
    if shutil.which("ruby"):
        r = subprocess.run(["ruby", "-ryaml", "-rjson", "-e", "puts JSON.generate(YAML.safe_load(STDIN.read))"],
                           input=text, capture_output=True, text=True)
        if r.returncode:
            raise ValueError(r.stderr.strip())
        return json.loads(r.stdout)
    return None


def stringify(x):
    if isinstance(x, dict):
        return {k: stringify(v) for k, v in x.items()}
    if isinstance(x, list):
        return [stringify(v) for v in x]
    return "" if x is None else str(x)


def validate(files, spec_text, spec):
    errs = []
    ref = load_yaml(spec_text)
    if ref is not None and stringify(ref) != spec:
        errs.append("spec reader and a real YAML parser disagree about deploy/templates/spec.yml")
    for path, text in files.items():
        try:
            if path.endswith(".json"):
                json.loads(text)
            elif path.endswith(".xml"):
                ET.fromstring(text)
            elif path.endswith("templates/docker-compose.yaml"):
                assert "{{ tpl.render() | tojson }}" in text, "template must end with the render call"
            else:
                d = load_yaml(text)
                if d is None:
                    errs.append(f"{path}: not parsed (no PyYAML or ruby here)")
                    continue
                if "casaos" in path:
                    for k in ("main", "title", "port_map", "index", "category"):
                        assert k in d["x-casaos"], f"x-casaos.{k} missing"
                    assert d["x-casaos"]["main"] in d["services"], "x-casaos.main is not a service"
                if "umbrel-app" in path:
                    for k in ("manifestVersion", "id", "name", "version", "port", "category", "tagline", "description"):
                        assert k in d, f"{k} missing"
                if path == "deploy/umbrel/docker-compose.yml":
                    assert "app_proxy" in d["services"], "app_proxy missing"
                if path == "deploy/portainer/stack.yml" or path.endswith("plain.yml"):
                    assert "image" in d["services"][spec["name"]], "image missing"
        except Exception as e:  # noqa: BLE001 - report every bad file, not only the first
            errs.append(f"{path}: {e}")
    qpath = "deploy/truenas/ix-dev/community/swiftly/questions.yaml"
    if qpath in files and load_yaml(files[qpath]) is not None:
        q = load_yaml(files[qpath])
        groups = {x["name"] for x in q["groups"]}
        top = {x["variable"] for x in q["questions"]}
        if any(x["group"] not in groups for x in q["questions"]):
            errs.append("truenas questions.yaml: a question names an unknown group")
        tpl = files["deploy/truenas/ix-dev/community/swiftly/templates/docker-compose.yaml"]
        for ref in set(re.findall(r"values\.(\w+)\.", tpl)) - {"consts"}:
            if ref not in top:
                errs.append(f"truenas template reads values.{ref} but questions.yaml has no such question")
        app = load_yaml(files["deploy/truenas/ix-dev/community/swiftly/app.yaml"])
        if app["name"] != "swiftly" or app["train"] != "community":
            errs.append("truenas app.yaml: name/train wrong")
    if "deploy/portainer/templates.json" in files:
        t = json.loads(files["deploy/portainer/templates.json"])["templates"][0]
        if t["type"] != 3 or t["repository"]["stackfile"] not in files:
            errs.append("portainer template: type must be 3 and stackfile must be a generated file")
    return errs


def main():
    check = "--check" in sys.argv[1:]
    spec_text = open(SPEC).read()
    spec = read_spec(spec_text)
    files = build(spec)
    errs = validate(files, spec_text, spec)
    drift = []
    for rel, text in files.items():
        f = os.path.join(ROOT, rel)
        have = open(f).read() if os.path.exists(f) else None
        if have != text:
            drift.append(rel)
            if not check:
                os.makedirs(os.path.dirname(f), exist_ok=True)
                open(f, "w").write(text)
    if check:
        for rel in drift:
            errs.append(f"{rel}: differs from the spec; run python3 scripts/gen-templates.py")
    else:
        print("written:" if drift else "unchanged:", " ".join(drift) or f"{len(files)} files")
    for e in errs:
        print("FAIL:", e)
    if check and not errs:
        print(f"== templates ok ({len(files)} files match deploy/templates/spec.yml)")
    sys.exit(1 if errs else 0)


if __name__ == "__main__":
    main()
