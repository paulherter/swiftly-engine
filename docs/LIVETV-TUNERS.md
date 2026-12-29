# Live TV: tuners

Swiftly reads three kinds of source: channel lists (M3U), HDHomeRun tuners, and DVB hardware through tvheadend.

The picture is passed on as it is whenever the app can play it. For the browser and Jellyfin apps the sound becomes AAC stereo when it is another
kind. A picture they cannot play (MPEG-2) is converted only while video conversion is on. Swiftly Player gets the stream of the station.

What happens when a channel breaks off or leaves its list: [FAQ](FAQ.md#a-channel-breaks-off-or-is-gone-from-the-list-what-then).

A source that moved is changed, not added again: Settings > Live TV, press the source, Change. The new address is tried first; channels that are
the same there keep their favourites, by their guide id or else by their name.

## HDHomeRun (network tuner)

No playlist needed. Swiftly asks the device for its channel list and plays each channel from the device. Nobody has tried this with a real
device yet.

In the web interface: Settings > Live TV > Add channels, with `hdhomerun:` and the address of the device, for example `hdhomerun:192.168.1.50`.
Over the API:

1. Find it: `GET /swiftly/v1/admin/livetv/hdhomerun/discover` (administrator) sends one broadcast on UDP port 65001
   and lists every device that answers. Jellyfin apps use `GET /LiveTv/Tuners/Discover`. Swiftly only sends; it opens
   no port. A device in another network: `?address=192.168.1.50`.
2. Add it: `POST /swiftly/v1/admin/livetv/tuners` with `{"name": "Living room", "source": "hdhomerun:192.168.1.50"}`
   (the `source` comes from step 1), or `POST /LiveTv/TunerHosts` with `{"Type": "hdhomerun", "Url": "http://192.168.1.50"}`.
   Adding the same device twice gives the same tuner.
3. The channels are read at once and again every 12 hours. Channels with copy protection (DRM) are left out, as they
   cannot be played. The channels go through the usual line-up (duplicates, groups, favourites).
4. Guide: the device has no free guide. Add an XMLTV source (`POST /admin/livetv/guides`); channels are matched to it
   by name.
5. A device with every tuner in use answers 503; Swiftly passes that on as `tuner_busy` ("Alle Tuner belegt") on the
   Swiftly API and as 503 with the same text for Jellyfin apps. Nothing hangs: a device that does not answer within
   20 seconds counts as not reachable.

Streams come from `http://<ip>:5004/auto/v<channel>` on the device's own address; a stream address on any other host
is never followed.

## tvheadend (antenna, cable, satellite)

Swiftly has no code for DVB hardware. tvheadend (free, GPL) reads the hardware and gives Swiftly what it already
understands: a playlist and an XMLTV guide.

1. In tvheadend: set up your tuner and scan the muxes until the services have names. Under Configuration, Channel/EPG,
   map the services to channels (button "Map all services") and set an EPG grabber (for DVB, "EIT" is on by default).
2. The playlist: `http://<tvheadend>:9981/playlist/channels.m3u`; the guide: `http://<tvheadend>:9981/xmltv/channels`.
   With a login, put it into the address: `http://user:password@<tvheadend>:9981/playlist/channels.m3u` (`@` in a password is `%40`).
   Swiftly sends it as a Basic login, to this server and this port only, for the list, its streams and its logos, and shows it nowhere again;
   tvheadend has to accept Basic ("plain") logins, not only Digest, in its HTTP server settings. Over `http://` anybody in your
   network can read the login. Without a login: allow these two addresses for your home network (Configuration, Users, Access
   Entries: a network prefix such as `192.168.1.0/24` with "Streaming" and "Web interface" on).
3. In Swiftly: add the playlist as a tuner (`source` = the M3U address) and the XMLTV address as a guide. The streams may
   lie on the host of the playlist; when they lie on another host in your network, or the playlist is a file, add the tuner
   through the API with `allowPrivateStreams: true` (the form on the page has no switch for it).
   Addresses of a private overlay network such as Tailscale (`100.64.0.0/10`) count as your network too.
4. The number of channels you can watch at once is the number of tuners tvheadend has; a busy tuner shows as a stream
   that does not start.
