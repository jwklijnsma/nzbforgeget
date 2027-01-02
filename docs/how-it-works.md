# How it works

One process does everything: it answers the NZBGet API and the web page, fetches articles, and repairs and
unpacks next to that.

```mermaid
flowchart LR
  A[Sonarr / Radarr<br>NZBGet API] --> Q[(queue<br>SQLite)]
  W[Web page<br>NZB upload] --> Q
  Q --> D[Downloader<br>all connections]
  D -->|decode yEnc, write in place| I[inter/&lt;id&gt;/]
  I --> P[Repair · unpack · move]
  P --> C[DEST_DIR/&lt;category&gt;/&lt;name&gt;]
  C --> L[Download link<br>/d/&lt;token&gt;]
  C --> A
```

## Fetching

1. The next download is the one with the highest priority, oldest first. One download is fetched at a time.
2. Its NZB lists files and the articles each file is made of. Every connection takes the next article from
   one shared list, so all of them stay busy until the last article.
3. An article is yEnc text. It is decoded and written straight to its position in the file (the article says
   where it belongs), so files are complete the moment their last article arrives. Nothing is kept in memory
   beyond the articles in flight, and nothing is assembled afterwards.
4. The file gets the name the articles carry, which is right even when the subject line in the NZB is scrambled.
5. Recovery volumes (`name.vol003+04.par2`) are left for last and only fetched when an article was missing
   or failed its checksum. A healthy download never fetches them.
6. When more is missing than the recovery volumes can repair, the download stops early and is reported
   with `DeleteStatus: HEALTH`. Sonarr and Radarr then mark the release as failed and search for another.

The work folder keeps a small note of the files that are finished, so after a restart or a pause only the
unfinished files are fetched again.

## Torrents

With [`TORRENTS=1`](torrents.md), torrents are fetched in the same process by [rqbit](https://github.com/ikatson/rqbit)'s
library, a few at a time and next to the Usenet download. Every second the server compares what runs with the list of
downloads, and starts, pauses or stops torrents to match.

1. A magnet link is first turned into a .torrent file, by asking somebody who has it.
2. The torrent is fetched into `torrent/<id>/`. Every piece is checked against the hash in the torrent.
3. When it is complete, its files are hard linked into the work folder (copied when that can't be done), unpacked and
   moved as described below. Repair and renaming are skipped: the files are complete and have their real names.
4. It seeds from `torrent/<id>/` until it has given back enough; then that folder goes.

rqbit can use a SOCKS5 proxy, not an HTTP one. With an [HTTP proxy](torrents.md#through-an-http-proxy-gluetun) set, a small
SOCKS5 server inside nzbforgeget, on `127.0.0.1` and with a password of its own, turns each connection into a `CONNECT`.

## After fetching

Repair, unpack and move run next to the downloader, so the next download starts while the previous one is
unpacked.

1. **Real names**: a post can carry scrambled file names without an extension. The par2 files (found by
   their content, whatever they are called) list every file with its real name and the MD5 of its first
   16 kB, so each file gets its name back without a par2 run. A file no par2 file knows gets its extension
   from its first bytes (`mkv`, `mp4`, `avi`, `ts`, `rar`, `7z`, `zip`).
2. **Repair** (`par2`), only when something was missing or damaged, or when a file still has no usable name.
3. **Unpack**: RAR sets, 7z and zip with `unrar`, 7-Zip or `unar`; split files (`.001`, `.002`…) are joined.
   A password in the NZB (`<meta type="password">`) is used. The archives are removed when unpacking worked.
4. **Tidy**: `.par2` and `.sfv` files go.
5. **Move** to `DEST_DIR/<category>/<name>`.

A download whose repair or unpack fails is reported as failed and its files are removed.

## Why it is small

There is no scheduler, no scripts, no feeds and no article cache to tune: settings are a handful of
environment variables. The queue is a table in SQLite; the progress of the download in flight is kept in
memory and written down when it changes state.
