# nzbforgeget

**A small, fast Usenet downloader** — the sibling of [nzbforge](https://github.com/jwklijnsma/nzbforge), built the
same way: a Laravel Rust server with a Preact (Vite) web page and SQLite. Sonarr, Radarr and the like use it
as if it were NZBGet. People use the web page: upload an NZB file, the server downloads it, and you get a
link to the files.

![The downloads of a user, one opened to show its files](img/downloads.png)

<div class="grid cards" markdown>

-   :material-rocket-launch: **[Run it](install.md)**

    One container: downloader, NZBGet API and web page.

-   :material-link-variant: **[Add to Sonarr and Radarr](sonarr-radarr.md)**

    Choose *NZBGet* as download client and point it here.

-   :material-upload: **[Web page and download links](web.md)**

    Upload an NZB file, get a personal link to the result.

-   :material-cog: **[Settings](configuration.md)**

    Usenet provider, folders, categories.

</div>

## Features

| Feature | What you get |
|---|---|
| **NZBGet API** | `version`, `config`, `status`, `append`, `listgroups`, `history` and `editqueue` over JSON-RPC: what Sonarr, Radarr, Lidarr and Prowlarr use |
| **Fast downloads** | All connections fetch at once; each article is decoded and written straight to its place in the file, nothing is assembled afterwards |
| **Only what is needed** | Recovery files (`.vol…par2`) are fetched only when articles are missing or damaged; a download that can't be repaired stops early and is reported as failed, so Sonarr and Radarr pick another release |
| **Repair and unpack** | par2 repair, RAR, 7z and zip unpacking, joining of split files; then the result moves to `DEST_DIR/<category>/<name>` |
| **Torrents** | Magnet links and `.torrent` files, with seeding limits and a Transmission API for Sonarr and Radarr. Optional, [off by default](torrents.md) |
| **Personal downloads** | Every user has an API key and sees only their own downloads |
| **Admin page** | What is being fetched and unpacked right now, speed, users, and everybody's downloads with live progress |
| **Download links** | Each download has a link that shows its progress and its files: per file (resumable) or everything as one `.tar` |
| **Survives restarts** | Files that were finished are not fetched again |

## How it fits with nzbforge

nzbforge finds releases (a Newznab indexer), nzbforgeget downloads them. Sonarr and Radarr search through
nzbforge (via Prowlarr) and send what they pick to nzbforgeget. nzbforge's *Send* button works too: set its
`DOWNLOADER=nzbget` and `DOWNLOADER_URL` to this server.
