# Add to Sonarr and Radarr

nzbforgeget speaks the NZBGet API, so in Sonarr, Radarr, Lidarr or Prowlarr you add it as **NZBGet**.

First make a user for the program; its name and API key are the login:

```bash
nzbforgeget create-user sonarr
# sonarr API key: 3f0c…
```

Then *Settings → Download Clients → + → NZBGet*:

| Field | Value |
|---|---|
| Host | the address of this server |
| Port | `6789` |
| URL Base | empty |
| Username | the user name, e.g. `sonarr` |
| Password | that user's API key |
| Category | `Series` for Sonarr, `Movies` for Radarr (see [`CATEGORIES`](configuration.md#folders-and-categories)) |

Press **Test**, then **Save**.

!!! note "The same folder on both sides"
    Sonarr and Radarr import the files themselves, so they must be able to read
    `DEST_DIR/<category>/<name>` under the path nzbforgeget reports. Use the same mount in both containers
    ([how](podman.md#where-the-downloads-go)), or a *Remote Path Mapping*.

For torrents, add this server a second time as **Transmission**: [how](torrents.md#sonarr-and-radarr).

## What they see

| In Sonarr / Radarr | In nzbforgeget |
|---|---|
| Queue: downloading, paused, queued | A download that is fetched, paused or waiting |
| Queue at 100 %: still "downloading" | Being repaired, unpacked or moved |
| History: completed | Done; the folder is reported as output path |
| History: failed, another release is searched | Too many articles missing, repair failed, or unpack failed (wrong password) |
| Remove from queue | The download and what it fetched are removed |
| Remove from history | The download leaves the list; its files stay for the client that imported them |

A user sees only their own downloads, so Sonarr's queue does not show Radarr's or what people uploaded on the
web page. Use one user for both if you prefer one shared view, or an admin user to see everything.

## nzbforge's Send button

In [nzbforge](https://github.com/jwklijnsma/nzbforge), set `DOWNLOADER=nzbget`,
`DOWNLOADER_URL=http://<this server>:6789`, `DOWNLOADER_USER` and `DOWNLOADER_PASS` (a user and its API key).
