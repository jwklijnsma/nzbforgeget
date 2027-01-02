# Torrents

nzbforgeget can fetch torrents as well: magnet links and `.torrent` files, on the web page or sent by Sonarr and
Radarr. Everything around it is the same as for an NZB: categories, unpacking, download links, the Admin page.

Torrents are **off** until you switch them on:

```ini
TORRENTS=1
```

!!! warning "Know what you switch on"
    A torrent is fetched from other people, and you send to them too. Everyone in the same torrent sees the IP address
    of your server, unless you use an [HTTP proxy](#through-an-http-proxy-gluetun) or route the whole container through a VPN.
    Every user can add torrents, guest users too. Only fetch and share what you have the right to.

## On the web page

With torrents on, **Add a download** takes `.torrent` files too and has a box to paste a magnet link. You get a
download link at once, as with an NZB.

| Status | What it means |
|---|---|
| Looking for the torrent | A magnet link only names the torrent. The server looks for somebody who has it, to learn its name, size and files. |
| Checking files | After a restart or retry: what is on disk is checked first, so it isn't fetched again. |
| Downloading | With the number of people (peers) it is connected to. |
| Done, seeding | The files are ready. The torrent is still shared with others; **Stop seeding** ends that, the files stay. |

Several torrents run at once (`TORRENT_ACTIVE`), next to the Usenet download. The others wait.

## Seeding

When a torrent is done, it is shared until it has sent as much as it is large (`TORRENT_SEED_RATIO=1`) or for 24 hours
(`TORRENT_SEED_HOURS`), whichever comes first. `TORRENT_SEED_HOURS=0` switches seeding off. When Sonarr or Radarr give a
torrent seed limits of its own (the *Seed Ratio* and *Seed Time* of the indexer), those are used instead.

The torrent seeds from its own copy in `DATA_DIR/torrent/<id>/`, so the result in `DEST_DIR` can be unpacked, moved or
renamed freely. On the same disk both are the same data under two names (hard links) and take no extra space. With
`DEST_DIR` on another disk, a torrent takes its size twice until seeding ends.

## The port

Others connect to TCP port `6881` (`TORRENT_PORT`). Without it torrents still work, with fewer people and usually slower.
To open it, publish the port of the container and forward it in your router:

```bash
podman run … -p 6789:6789 -p 6881:6881 -e TORRENTS=1 ghcr.io/jwklijnsma/nzbforgeget:latest
```

With another `TORRENT_PORT`, publish that same number on both sides: it is the one others are told.

## Through an HTTP proxy (gluetun)

Torrents can go through an HTTP proxy, such as the one of a [gluetun](https://github.com/qdm12/gluetun) VPN container.
Usenet downloads and the web page don't use it. Set it in one of two places:

- **On the Admin page**, under *HTTP proxy for torrents*. It works at once; torrents that run are started again through it.
- **In the environment**, which wins; the Admin page then only shows it:

```ini
TORRENT_PROXY=http://gluetun:8888
# With a login:
# TORRENT_PROXY=http://user:password@gluetun:8888
```

Switch the proxy of gluetun on with `HTTPPROXY=on` (and `HTTPPROXY_USER` and `HTTPPROXY_PASSWORD` for a login), and put
both containers on the same network so `gluetun` can be found by name. Write special characters in a password as in a web
address: `@` is `%40`. Another proxy must allow `CONNECT` to any port.

With a proxy, torrent traffic goes through it **or not at all**. When the proxy is down or refuses the login, nothing is
fetched and the Admin page says why. That has a price, because an HTTP proxy carries only TCP and only outward:

| | Through an HTTP proxy |
|---|---|
| Trackers | Only `http://` and `https://` ones. `udp://` trackers are left out; a torrent without any other fails with a message. |
| DHT | Off, whatever `TORRENT_DHT` says. |
| The port | Closed: nobody can connect to this server, so there are fewer people and it seeds less. |

Many public torrents have only `udp://` trackers. To fetch those as well, route the whole container through the VPN
instead (`--network container:gluetun`, and publish port 6789 on the gluetun container) and leave the proxy empty.

A `.torrent` file that Sonarr, Radarr or Prowlarr gives by address is fetched from the indexer directly, as an NZB is.

## Sonarr and Radarr

Torrents have a download client of their own, next to the NZBGet one: *Settings → Download Clients → + →
Transmission*.

| Field | Value |
|---|---|
| Host | the address of this server |
| Port | `6789` |
| URL Base | `/transmission/` (as it is) |
| Username | the user name, e.g. `sonarr` |
| Password | that user's API key |
| Category | `Series` for Sonarr, `Movies` for Radarr |

Leave *Directory* empty. Press **Test**, then **Save**. With *Remove Completed* on, Sonarr and Radarr remove a torrent
after the import, once it has stopped seeding. Until then they copy or hard link the files instead of moving them.

The folder has to be the same on both sides, [as for the NZBGet client](sonarr-radarr.md).

## Settings

All of them are in [Settings](configuration.md#torrents).
