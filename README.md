# nzbforgeget

A small, fast Usenet downloader, the sibling of [nzbforge](https://github.com/jwklijnsma/nzbforge): a
[Laravel Rust](https://laravel.com/rust) server with a Preact (Vite) web page and SQLite.

- **Sonarr, Radarr, Lidarr and Prowlarr** use it as if it were NZBGet (`/jsonrpc`).
- **People** upload an NZB file on the web page; the server downloads it and gives them a personal link to the files.

![The downloads of a user, one opened to show its files](docs/img/downloads.png)

Documentation: <https://jwklijnsma.github.io/nzbforgeget/>

## What it does

| | |
|---|---|
| **NZBGet API** | `version`, `config`, `status`, `append`, `listgroups`, `history`, `editqueue` over JSON-RPC |
| **Fast** | All connections fetch at once; every article is decoded and written straight to its place in the file |
| **Only what is needed** | Recovery files are fetched only when something is missing; a download that can't be repaired stops early and is reported as failed |
| **Repair and unpack** | `par2`, RAR, 7z, zip, split files; the result moves to `DEST_DIR/<category>/<name>` |
| **Torrents** | Optional (`TORRENTS=1`): magnet links and `.torrent` files, seeding limits, and a Transmission API for Sonarr and Radarr ([docs](docs/torrents.md)) |
| **Personal** | Every user has an API key and their own downloads |
| **Admin page** | What is being fetched and unpacked right now, speed, users, and everybody's downloads with live progress |
| **Download links** | `/d/<token>` shows the progress and the files: one by one (resumable) or all as a `.tar` |

## Run it

```bash
podman run -d --name nzbforgeget -p 6789:6789 -v nzbforgeget-data:/data \
  -e NNTP_HOST=news.example.com -e NNTP_USER=me -e NNTP_PASS=secret \
  ghcr.io/jwklijnsma/nzbforgeget:latest
podman logs nzbforgeget | grep "API key"                    # the admin's key, shown once
podman exec nzbforgeget nzbforgeget create-user sonarr      # a user for each person and program
```

Open `http://<host>:6789/` and sign in with a key. Systemd units for Podman are in
[`deploy/podman`](deploy/podman) ([guide](docs/podman.md)).

From source (Rust 1.99 or later, Node.js; `par2` and `unrar`, `7z` or `unar` for repair and unpacking):

```bash
npm ci && npm run build                                   # the web page, into public/build
cp .env.example .env                                      # fill in APP_KEY (cargo run -- key:generate --show) and NNTP_*
cargo run --release -- db:init                            # tables and folders; prints or creates the admin key
cargo run --release -- serve --host 0.0.0.0 --port 6789   # NZBGet API + web page + downloader
```

## Add to Sonarr and Radarr

*Settings → Download Clients → + → NZBGet*: host and port `6789` of this server, **username** a user's name,
**password** that user's API key, category `Series` or `Movies`. Sonarr and Radarr must see the finished
downloads under the same path as nzbforgeget does: [details](docs/sonarr-radarr.md).

## Settings

Environment variables; the full list is in [docs/configuration.md](docs/configuration.md). Signing in with
authentik, Keycloak or another OpenID Connect provider: [docs/sso.md](docs/sso.md).

| Option | Default | What it does |
|---|---|---|
| `NNTP_HOST`, `NNTP_PORT`, `NNTP_SSL`, `NNTP_USER`, `NNTP_PASS` | –, `563`, `1`, –, – | Your Usenet provider. |
| `NNTP_CONNECTIONS` | `16` | Connections used at once. Stay under your provider's limit, together with nzbforge. |
| `DATA_DIR` | `data` (container: `/data`) | Work in progress, NZB files and, unless `DEST_DIR` is set, the results in `complete/`. |
| `DEST_DIR` | `DATA_DIR/complete` | Where finished downloads go. |
| `CATEGORIES` | `Movies,Series,Music,Software` | The categories on offer. |
| `PAR2`, `UNPACK` | `1`, `1` | Repair and unpack after the download. |
| `TORRENTS` | `0` | `1` switches the torrent client on. |
| `TORRENT_PROXY` | – | HTTP proxy for torrents, e.g. that of gluetun. Can be set on the Admin page too. |
| `LINK_DAYS` | `7` | Downloads added on the web page are removed after this many days (`0` keeps them). |
| `GUEST_USERS` | | Users whose downloads are removed `GUEST_HOURS` (24) hours after they were added, finished or not. |
| `ADMIN_KEY` | random | API key of the first admin; a generated one is printed once. |

## Development

```bash
cargo fmt --check && cargo clippy --all-targets && cargo test   # the tests bring their own small news server
npm run dev                                                     # reloads the web page when it changes, next to `cargo run -- serve`
zensical serve                                                  # the documentation (pip install -r requirements-docs.txt)
```

The GitHub Actions are the same set as nzbforge's: tests, security checks, reviewdog, the docs site, the
container image (signed, with SBOM and provenance), automatic releases, Renovate automerge and a tracking
issue per pull request. Jobs run on GitHub's runners; set the repository variable `SELF_HOSTED_RUNNER=true`
to run the light ones on a self-hosted runner with the label `projects`.

## Limits

One news server, one Usenet download at a time, no speed limit, JSON-RPC only. See [docs/limits.md](docs/limits.md)
and [docs/security.md](docs/security.md).

MIT licensed.
