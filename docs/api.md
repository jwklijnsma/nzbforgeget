# NZBGet API

`POST /jsonrpc` takes JSON-RPC calls the way NZBGet does. The login is a user name with that user's API key
as password, as HTTP basic auth or in the address (`POST /<name>:<key>/jsonrpc`).

```bash
curl -u sonarr:$KEY -H 'Content-Type: application/json' \
  -d '{"method": "listgroups", "params": [0]}' http://localhost:6789/jsonrpc
```

## Calls

| Method | What it does |
|---|---|
| `version` | `21.1`: new enough for every call current clients make. |
| `config` | `MainDir`, `DestDir`, `InterDir`, `KeepHistory` and `Category<n>.Name` / `.DestDir` for each category. |
| `status` | Download rate, remaining size, paused or not, free disk space. |
| `append` | Adds a download: `(name, content, category, priority, addToTop, addPaused, dupeKey, dupeScore, dupeMode, parameters)`. `content` is the NZB file as base64 (Sonarr, Radarr), the file as it is, or an `http(s)` address to fetch it from (Prowlarr with *Redirect* on). Gives the id of the download, or `-1` when the NZB can't be used; the server's log says why. The form of NZBGet before 13, with the content last, works too. |
| `listgroups` | The queue: downloads that are waiting, paused, being fetched or being repaired and unpacked. |
| `history` | Finished and failed downloads, with `ParStatus`, `UnpackStatus`, `MoveStatus`, `DeleteStatus` and `DestDir`. `history(true)` includes hidden ones. |
| `editqueue` | `(command, text, [ids])` or the older `(command, offset, text, id)`. See below. |
| `pausedownload` / `resumedownload` | Stops and starts the downloader (admin users only). |

`editqueue` commands:

| Command | What it does |
|---|---|
| `GroupPause`, `GroupResume` | Pauses or resumes a download. |
| `GroupDelete`, `GroupFinalDelete` | Removes a download from the queue, with what it fetched. |
| `GroupSetCategory`, `GroupSetPriority`, `GroupSetName` | Changes a waiting download. |
| `GroupSetParameter` | Sets a parameter (`name=value`); Sonarr and Radarr keep their own id there. |
| `HistoryDelete` | Hides a download from the history. Its files stay; hidden entries are forgotten after 30 days. |
| `HistoryFinalDelete` | Removes the entry at once. Its files stay. |
| `HistoryRedownload`, `HistoryReturn`, `HistoryRetryFailed` | Puts the download back in the queue, to be fetched again. |

Other calls some clients make (`log`, `listfiles`, `scan`, `writelog`…) answer with an empty list or `true`.
A call that is not known gives a JSON-RPC error.

## Differences from NZBGet

- Each user has a queue and history of their own; an admin user sees everyone's.
- There is no XML-RPC, no speed limit (`rate` answers `false`), no scripts, feeds or duplicate handling.
- Priority decides the order of the queue; one download is fetched at a time, with all connections.

## Torrents: the Transmission API

`/transmission/rpc` takes the calls of Transmission, for clients that send [torrents](torrents.md). The login is the same.
As with Transmission, the first call is answered with `409` and an `X-Transmission-Session-Id` header that has to be sent
along from then on. Torrents don't show up in the NZBGet API, nor NZB downloads here.

| Method | What it does |
|---|---|
| `session-get`, `session-stats` | Folders, port, queue and seeding settings; speeds. |
| `torrent-add` | `filename` (a magnet link, or an address when `FETCH_URLS` is on) or `metainfo` (base64). `download-dir` must be `DEST_DIR` or a folder directly in it: that is the category. |
| `torrent-get` | The torrents, by `ids` (numbers or hashes) or all, with the `fields` asked for. |
| `torrent-set` | `seedRatioLimit`, `seedRatioMode`, `seedIdleLimit` and `seedIdleMode`. The idle limit counts as the time to seed, in minutes, as Sonarr and Radarr use it. |
| `torrent-start`, `torrent-stop` | Resumes and pauses; `torrent-stop` on a seeding torrent ends the seeding. |
| `torrent-remove` | Removes a torrent; with `delete-local-data` its files too. |

## The web page's API

The web page uses `/web/...` with the key in an `X-Api-Key` header. Adding a download from a script:

```bash
curl -H "X-Api-Key: $KEY" -H 'Content-Type: application/x-nzb' --data-binary @file.nzb \
  'http://localhost:6789/web/jobs?name=file.nzb&category=Movies'
# {"id": 12, "state": "Queued", "link": "/d/5b1c…", …}
```

The body may also be a `.torrent` file or a magnet link.
