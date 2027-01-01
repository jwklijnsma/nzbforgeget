# Torrents

nzbforgeget can fetch torrents as well: magnet links and `.torrent` files, on the web page or sent by Sonarr and
Radarr. Everything around it is the same as for an NZB: categories, unpacking, download links, the Admin page.

Torrents are **off** until you switch them on:

```ini
TORRENTS=1
```

!!! warning "Know what you switch on"
    A torrent is fetched from other people, and you send to them too. Everyone in the same torrent sees the IP address
    of your server. There is no VPN or proxy in nzbforgeget; if you want one, route the whole container through it.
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
