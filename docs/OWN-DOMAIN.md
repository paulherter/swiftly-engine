# Own domain and HTTPS

With a domain of your own you reach the server at `https://media.example.org` from everywhere. There are two ways. Nothing is open until you
set one of them up.

| | Way A: the server does it | Way B: a proxy in front |
|---|---|---|
| Choose it when | Swiftly is the only thing you reach from outside | Caddy, Nginx Proxy Manager, Traefik, a Synology or a Cloudflare Tunnel already runs |
| Certificate | From Let's Encrypt, fetched and renewed by the server | The proxy looks after it |
| In the router | Port 443 to port 8920 of the server | What the proxy needs, mostly 80 and 443 |

In both ways: **never forward port 8096**, and never open it in the IPv6 firewall of the router. It is for your home, where it goes on
working as before.

**Give the server a name of its own**, such as `media.example.org`, and not the bare `example.org` or a name under which your NAS or anything
else answers too. Once the certificate has proven itself, browsers use HTTPS only for that name, and that holds for **every port of it**: a
page at `http://media.example.org:5000` would not open any more.

First give every account a password. Settings > Connections > Remote access names accounts whose password is easy to guess. Accounts without
a password work at home only.

Then let the domain lead to your home: an `A` record with the public IPv4 address of your line, or the address service of your router
(DynDNS) when it changes. Add an `AAAA` record only when your server is reachable by IPv6 too. If your provider gives you no public IPv4
address of your own (CGNAT, DS-Lite), nobody reaches you by IPv4: use IPv6, a tunnel or a VPN.

## Way A: the server gets the certificate

1. Open the port of the server for HTTPS. Add one line to your Compose file and run `docker compose up -d`:

   ```yaml
   ports:
     - "8096:8096"
     - "8920:8920"   # HTTPS; nothing listens here until you switch it on
   ```

   With `network_mode: host` there is nothing to add.
2. In the router, forward port **443** (TCP) from outside to port **8920** of the server.

   **By IPv6** a router only lets a port through and cannot change its number, so the machine itself has to answer on 443. When your domain has
   an `AAAA` record, use this line instead, let port 443 through to the machine in the IPv6 firewall of the router, and forward 443 to 443 for
   IPv4:

   ```yaml
     - "443:8920"
   ```

   Port 443 of the machine must be free; on a NAS its own web server often has it. Then leave the `AAAA` record away and stay with IPv4, or take
   way B. With `network_mode: host` the `ports` lines do nothing, and the server runs without the right to take port 443 itself: for IPv6 use
   the container network with the line above. Let's Encrypt asks by IPv6 first when there is an `AAAA` record.
3. In Settings > Connections > Remote access, enter your domain.
4. Under HTTPS there choose Let's Encrypt, read its terms and accept them.

After a minute the page says "Reachable" and until when the certificate is valid. If not, it says what is wrong and what to do.

- Let's Encrypt asks back on port 443. Another port outside does not work with this way; port 80 is not needed.
- The name of your domain is listed in the public directory of all certificates.
- The server renews the certificate by itself in the last third of its time. The old one stays until the new one has proven itself.
- After a failed try the server waits longer each time, from 15 minutes up to a day, to stay within the limits of Let's Encrypt.
- The key lies in `config/tls`, readable by the server only. It is in no backup, no log and no answer of the server. After a move to another
  machine the server fetches a new certificate.
- Another port than 8920: `SWIFTLY_HTTPS_PORT`.

**A certificate of your own.** Choose "Own files" instead and enter the paths as the server sees them, for example `/certs/fullchain.pem` and
`/certs/privkey.pem`, with `- /path/to/certs:/certs:ro` under `volumes`. The server notices when the files change.

## Way B: a proxy in front

1. Set up the proxy with one of the examples below.
2. In Settings > Connections > Remote access, enter your domain. HTTPS stays on "Reverse proxy".
3. The server asks itself over your domain and so meets the proxy. It shows its address; press "Trust" if it is yours. That counts at once.

The server trusts exactly that address, never a range. Until then everybody who comes through the proxy counts as outside, at home too.
When the proxy is in a container, its address can change when it is created anew; the page then shows the new one. A proxy on the same machine
that calls `127.0.0.1` is trusted from the start when the server is on the network of the host.

In the examples the proxy runs as a container in the same Compose network as the server and calls it by its name, `swiftly-engine`. If it runs
on another machine, put the address of the server there, for example `192.168.1.30`.

### Caddy

`Caddyfile`, complete:

```caddy
media.example.org {
    reverse_proxy swiftly-engine:8096
}
```

Caddy gets the certificate by itself and needs the ports 80 and 443. [caddy.yml](compose/caddy.yml) is a ready Compose file with both.

### Nginx Proxy Manager

Add a proxy host:

- Domain names `media.example.org`, scheme `http`, forward hostname `swiftly-engine`, forward port `8096`
- Switch on **Websockets Support**
- Under SSL request a new certificate and switch on **Force SSL**

It sends the address of the visitor by itself. Uploads of large pictures or backups may need `client_max_body_size 0;` under Advanced.

### nginx

```nginx
server {
    listen 443 ssl;
    server_name media.example.org;
    ssl_certificate     /etc/letsencrypt/live/media.example.org/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/media.example.org/privkey.pem;
    client_max_body_size 0;

    location / {
        proxy_pass http://192.168.1.30:8096;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_buffering off;
    }
}
```

### Traefik

Labels for the service `swiftly-engine`. `websecure` and `letsencrypt` are the names in your Traefik:

```yaml
labels:
  - "traefik.enable=true"
  - "traefik.http.routers.swiftly.rule=Host(`media.example.org`)"
  - "traefik.http.routers.swiftly.entrypoints=websecure"
  - "traefik.http.routers.swiftly.tls.certresolver=letsencrypt"
  - "traefik.http.services.swiftly.loadbalancer.server.port=8096"
```

### Synology

1. Control Panel > Login Portal > Advanced > Reverse Proxy > Create.
2. Source: HTTPS, `media.example.org`, port 443. Destination: HTTP, `localhost`, port 8096.
3. Under Custom Header choose Create > WebSocket.
4. Control Panel > Security > Certificate: add one from Let's Encrypt for the domain and assign it to the entry under Settings.

### Cloudflare Tunnel

No port in the router. In the tunnel add a public hostname `media.example.org` with the service `http://swiftly-engine:8096`, or in
`config.yml`:

```yaml
ingress:
  - hostname: media.example.org
    service: http://swiftly-engine:8096
  - service: http_status:404
```

Cloudflare can read everything that goes through it, and its terms allow video through the free, Pro and Business plans only with its paid
video services. For watching films take one of the other ways.

## What changes with HTTPS

- From outside, `http://` leads to `https://` with way A. At home `http://192.168.1.30:8096` stays as it is.
- TLS 1.2 and 1.3 only. Once the certificate has proven itself, browsers are told to use HTTPS only: for a day at first, after a month for 30
  days.
- That holds for the name on all its ports, which is why the server should have a name of its own.
- Who comes by the HTTPS of the server counts as outside, also from your sofa: no list of accounts on the sign-in page, no PIN, no account
  without a password.
- Wrong passwords are counted for the real address of the visitor, not for a trusted proxy. On the HTTPS port of the server the address of the
  connection counts, and nothing a visitor writes about themselves. Where Docker replaces the addresses of visitors, they share one limit.

To check the setup from outside, see [the FAQ](FAQ.md#can-i-use-it-outside-my-home).
