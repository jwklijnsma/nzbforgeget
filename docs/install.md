# Run it

## Container

```bash
podman run -d --name nzbforgeget -p 6789:6789 -v nzbforgeget-data:/data \
  -e NNTP_HOST=news.example.com -e NNTP_USER=me -e NNTP_PASS=secret \
  ghcr.io/jwklijnsma/nzbforgeget:latest
podman logs nzbforgeget | grep "API key"      # the admin's key, shown once
```

Open `http://<host>:6789/` and sign in with that key. For a service that starts at boot, see
[Podman + systemd](podman.md).

The image holds everything: the server, the web page, `par2`, `unrar` and 7-Zip.

## From source

You need Rust 1.99 or later and Node.js (to build the web page). For repair and unpacking, install `par2` and
one of `unrar`, `7z`/`7zz` or `unar`; without them downloads still work, but nothing is repaired or unpacked.

```bash
npm ci && npm run build                                   # the web page, into public/build
cp .env.example .env                                      # fill in APP_KEY (cargo run -- key:generate --show) and NNTP_*
cargo run --release -- db:init                            # tables and folders; prints or creates the admin key
cargo run --release -- serve --host 0.0.0.0 --port 6789   # NZBGet API + web page + downloader
# `npm run dev` next to it reloads the web page when you change it
```

## Users

Everyone who uses the server gets a user of their own, and so does each program:

```bash
nzbforgeget create-user sonarr        # prints the API key
nzbforgeget create-user anna
```

(In a container: `podman exec nzbforgeget nzbforgeget create-user sonarr`.) The key is what you sign in to the
web page with, and the password in Sonarr and Radarr. See [Command line](cli.md).

## Behind a reverse proxy

Put TLS in front when the server is reached from outside your own network: API keys and download links travel
in requests. Set `APP_URL` to the address people use, and `FORWARDED_ALLOW_IPS` to the proxy's address when it
is not on the same machine. Allow request bodies as large as `MAX_NZB_MB` times 1.5 (the NZBGet API sends the
NZB as base64).
