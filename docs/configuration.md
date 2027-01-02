# Settings

All settings are environment variables. Put them in `.env` (from source) or in the env file the Podman unit
reads (`~/.config/nzbforgeget/nzbforgeget.env` rootless, `/etc/nzbforgeget/nzbforgeget.env` rootful), one
`KEY=value` per line. In the Podman env file, don't put quotes or comments after a value. After a change,
restart nzbforgeget.

## General

| Option | Default | What it does |
|---|---|---|
| `DATABASE_URL` | `sqlite:///nzbforgeget.db` (container: `sqlite:////data/nzbforgeget.db`) | The SQLite database: users and the list of downloads. |
| `ADMIN_KEY` | random | API key of the `admin` user. Only used on the very first start, when there are no users yet. At least 12 characters, and not the `change-me...` placeholder of the example files. A key you set yourself is not written to the log; a generated one is printed once. Later, use `nzbforgeget rotate-key admin`. |
| `PORT` | `6789` | The port in the container, the same as NZBGet's. |
| `LOW_MEMORY` | `auto` | `1`: use as little memory as possible, for a small computer. `auto`: on when the computer or container has 1 GB or less. `0`: off. See [below](#running-on-a-small-computer). |
| `APP_URL` | – | The address people use, e.g. `https://get.example.com`. In production the server then answers only for that host. |
| `NZBFORGEGET_TRUSTED_HOSTS` | – | Other host names or addresses the server may be reached by, comma separated (Sonarr often uses a container name). |
| `FORWARDED_ALLOW_IPS` | `127.0.0.1,::1` | Reverse proxies whose `X-Forwarded-*` headers are believed. |

## Running on a small computer

With `LOW_MEMORY=1` (or by itself, on a computer or container with 1 GB or less) these defaults change. A setting you
set yourself always wins, so **remove `NNTP_CONNECTIONS` from your env file** if it is there:

| Option | Normally | Low memory |
|---|---|---|
| `NNTP_CONNECTIONS` | `16` | `4` |
| `PAR2_MEMORY_MB` | – | `32` |
| `DB_MAX_CONNECTIONS` | `10` | `3` |
| `TORRENT_ACTIVE` | `3` | `1` |
| `TORRENT_PEERS` | `100` | `30` |

Peak memory of nzbforgeget itself, measured with a download of 2 GB and an NZB of 10 MB (100,000 articles):

| | Waiting | Downloading | With the large NZB |
|---|---|---|---|
| Normal | 22 MB | 53 MB | 67 MB |
| Low memory | 22 MB | 32 MB | 53 MB |

Repairing and unpacking are done by other programs (`par2`, `unrar`, 7-Zip). An archive made with a large dictionary needs
that much memory to unpack, whatever you set here: give a container at least 256 MB.

## Usenet server

| Option | Default | What it does |
|---|---|---|
| `NNTP_HOST` | – | Your provider's news server, e.g. `news.example.com`. Without it downloads wait in the queue. |
| `NNTP_PORT` | `563` | Port. Usually 563 with SSL, 119 without. |
| `NNTP_SSL` | `1` | `1` = SSL/TLS, `0` = plain text. |
| `NNTP_USER` / `NNTP_PASS` | – | Your provider login. |
| `NNTP_CONNECTIONS` | `16` | Connections used at once (1-100). More is faster up to what your line and provider allow. Keep the total of nzbforgeget **plus nzbforge and other downloaders** under your provider's limit; when the provider refuses some, the download carries on with the ones it got. |
| `NNTP_RETRIES` | `3` | Tries per article before it counts as missing. A failed try uses a new connection. |
| `NNTP_TIMEOUT` | `60` | Seconds a connection may stay silent. |
| `NNTP_CONNECT_TIMEOUT` | `30` | Seconds to connect and log in. |

## Torrents

See [Torrents](torrents.md).

| Option | Default | What it does |
|---|---|---|
| `TORRENTS` | `0` | `1` switches the torrent client and the Transmission API on. |
| `TORRENT_PORT` | `6881` | TCP port others connect to. Publish and forward it for more speed. |
| `TORRENT_ACTIVE` | `3` | Torrents fetched at the same time. Seeding ones don't count. |
| `TORRENT_PEERS` | `100` | Most connections per torrent. |
| `TORRENT_DHT` | `1` | Find people without a tracker, through the DHT network. Magnet links without trackers need it. Never used for private torrents. |
| `TORRENT_SEED_RATIO` | `1` | Stop seeding when this many times the size of the torrent was sent. `0`: no such limit. |
| `TORRENT_SEED_HOURS` | `24` | Stop seeding this many hours after the download finished. `0`: don't seed at all. |
| `TORRENT_UPLOAD_KB` | `0` | Most KB per second to send, for all torrents together (at least 32). `0`: no limit. |
| `TORRENT_PROXY` | – | HTTP proxy for all torrent traffic, e.g. `http://gluetun:8888` or `http://user:password@gluetun:8888`. Not set: an admin can set it on the Admin page. See [what works through it](torrents.md#through-an-http-proxy-gluetun). |
| `TORRENT_STALL_HOURS` | `24` | A torrent for which nothing came in this long fails, so Sonarr and Radarr show it. `0`: it waits for ever. |

## Folders and categories

| Option | Default | What it does |
|---|---|---|
| `DATA_DIR` | `data` (container: `/data`) | Work in progress (`inter/<id>/`), torrents (`torrent/<id>/`), the NZB and .torrent files (`nzb/`) and, unless `DEST_DIR` is set, the results (`complete/`). |
| `DEST_DIR` | `DATA_DIR/complete` | Where finished downloads go: `DEST_DIR/<category>/<name>`, or `DEST_DIR/<name>` without a category. On the same disk as `DATA_DIR` the move is instant; on another disk the files are copied. |
| `CATEGORIES` | `Movies,Series,Music,Software` | The categories the web page offers and the NZBGet API reports. Sonarr and Radarr check that the category you gave them is in this list. |

## NZBGet API

| Option | Default | What it does |
|---|---|---|
| `FETCH_URLS` | `1` | `append` may be given the address of an NZB instead of the file, as NZBGet allows; Prowlarr does that for indexers with *Redirect* on. `0` refuses addresses. |

## After the download

| Option | Default | What it does |
|---|---|---|
| `PAR2` | `1` | Repair with `par2` when articles are missing or damaged, and to give files with scrambled names their real names. With `0` the recovery files are never fetched and any missing article fails the download. |
| `PAR2_MEMORY_MB` | – | Memory `par2` may use for a repair, in MB. Not set: `par2` decides, by the memory of the computer. Less is slower for a large repair, not worse. |
| `UNPACK` | `1` | Unpack RAR, 7z and zip archives and join split files (`.001`, `.002`…), then remove the archives. Uses `unrar`, `7zz`/`7z` or `unar`, whichever is installed. |

## Web page

| Option | Default | What it does |
|---|---|---|
| `LINK_DAYS` | `7` | Downloads added on the web page are removed, with their files, this many days after they finished. `0` keeps them. Downloads added through the NZBGet API are never removed this way. |
| `GUEST_USERS` | *(none)* | User names, separated by commas, whose downloads are removed with their files `GUEST_HOURS` after they were **added**: finished, failed, paused or still waiting, and however they were added. For a shared guest account. |
| `GUEST_HOURS` | `24` | See `GUEST_USERS`. `0` treats the guest users like everybody else. Checked once an hour, so a download can stay up to an hour longer. |
| `MAX_NZB_MB` | `64` | Largest NZB or .torrent file that can be added, in MB. |
