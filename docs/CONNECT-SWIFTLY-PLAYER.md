# Connect Swiftly Player

Swiftly Player is the app for watching. It signs in to Swiftly Engine with the address of the server, a name and a password.

## Which devices are checked

| Device | Status in this beta |
|---|---|
| iPhone | Run in the iPhone simulator only: sign in, play a film, resume it, Live TV. Not yet run on a real iPhone |
| iPad, Mac, Apple TV | Not checked |
| Android phones and tablets, Android TV | Not checked |
| Linux | Run against a test server: sign in, play, Live TV, requests, watched marks. Everything else is not checked |
| Windows | Not checked |

"Not checked" means nobody has run it against this server yet. It may work. If it does not, use the web interface at
`http://<host>:8096` meanwhile and open a "Client compatibility" issue with the device, the app version and what happened.

## Before you start

1. You have Swiftly Player: <https://swiftlyplayer.com/> says where to get it.
2. The server runs and its setup is finished: `http://<host>:8096` shows the sign-in page, not the setup page.
3. You have an account with a password. Everybody should use their own, so that watch progress stays apart
   (Settings > People).
4. Phone, TV or computer are in the same network as the server.

## Find the address

As an administrator open **Settings > Connections > Remote access** (German: Verbindungen > Fernzugriff). It shows the address for your home network, for example
`http://192.168.1.10:8096`. When it says that the address was not found, take the IP address of the server from your router and add `:8096`
(or the port on the left side of the `ports` line in your Compose file).

`localhost` and `127.0.0.1` work only on the server itself, never on another device.

## Sign in

1. Open Swiftly Player and choose **Swiftly** as the kind of server. If your version of the app does not offer it, update the app first:
   signing in under "Jellyfin" instead is not checked.
2. Enter the address, with the port: `192.168.1.10:8096`.
3. Choose your name and enter your password. If your name is not in the list, choose "Someone else" and type it.

The app remembers the server. Your libraries, what you were watching and your requests come from the server, so they are the same on every device.

## When it does not work

- **The app does not find the server by itself.** That is normal in a container: it answers the search of the apps only when
  port 7359/udp is published and `SWIFTLY_PUBLISHED_URL` is set (see [Ports](../README.md#install)). Typing the address always works.
- **"Server not reachable".** Open the same address in the browser of that device. If that fails too, it is the network: a guest Wi-Fi, a
  firewall on the server, or the wrong port.
- **It works at home but not outside.** The server opens no port to the internet by itself. Use a VPN or a reverse proxy with HTTPS, see the
  [FAQ](FAQ.md#can-i-use-it-outside-my-home).
- **A video does not play.** Video conversion is off on a new server, on purpose: see
  [Why is video conversion off?](FAQ.md#why-is-video-conversion-off)
- **A title is missing for one person.** Look at their libraries and age limit in Settings > People.

Other apps: which Jellyfin apps were run against the server is in [SWITCH-FROM-JELLYFIN.md](SWITCH-FROM-JELLYFIN.md#5-apps). What else does not work
yet is in [LIMITATIONS.md](LIMITATIONS.md).
