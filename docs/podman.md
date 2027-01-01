# Podman + systemd (Quadlet)

Units for Podman 4.4+ are in [`deploy/podman`](https://github.com/jwklijnsma/nzbforgeget/tree/main/deploy/podman):
one `nzbforgeget` container (NZBGet API, web page and downloader on port 6789) with the `nzbforgeget-data`
volume on `/data`.

```bash
git clone https://github.com/jwklijnsma/nzbforgeget && cd nzbforgeget/deploy/podman
./install.sh                     # rootless: ~/.config/containers/systemd; use `sudo ./install.sh` for rootful
$EDITOR ~/.config/nzbforgeget/nzbforgeget.env      # NNTP_* and more, see Settings (ADMIN_KEY is generated)
systemctl --user start nzbforgeget
loginctl enable-linger $USER     # start at boot / keep running after logout
podman exec nzbforgeget nzbforgeget create-user sonarr
journalctl --user -u nzbforgeget -f
```

The units carry `AutoUpdate=registry`, so `systemctl --user enable --now podman-auto-update.timer` keeps them
on the latest release. The unit restarts the container when its health check (`/healthz`) fails 10 times in
a row.

For [torrents](torrents.md), switch on the line `PublishPort=6881:6881` in `nzbforgeget.container` and set `TORRENTS=1` in the
env file.

## Where the downloads go

Finished downloads are in `/data/complete/<category>/<name>` on the volume. Sonarr and Radarr must be able to
read them **under the same path**, so give both containers the same folder:

1. In `nzbforgeget.container`, switch on the line `Volume=/srv/downloads:/downloads:z` (your folder on the left).
2. In the env file, set `DEST_DIR=/downloads`.
3. Mount the same folder at `/downloads` in Sonarr and Radarr.

If the paths can't be the same, add a *Remote Path Mapping* in Sonarr and Radarr instead.
