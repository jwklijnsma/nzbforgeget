# Security

nzbforgeget is meant for a trusted network or behind a reverse proxy that does TLS. Don't expose port 6789 to
the internet directly: API keys and download links travel in requests, and there is no rate limiting.

## What it protects

| Area | How |
|---|---|
| **API keys** | 128 random bits, shown once. The database holds a SHA-256, not the key. `rotate-key` replaces one at once. |
| **Who sees what** | A user reads and changes only their own downloads, on the web page and through the NZBGet API. Admins see all. |
| **Download links** | 192 random bits. A link gives the files of that one download; files are picked by number from the list, never by a path from the request. |
| **Names from outside** | NZB names, file names in articles and categories are reduced to one safe path component: no `/`, no `..`, no leading dot. Everything a download writes stays in its own folder. |
| **Archives** | Unpacked by `unrar`, 7-Zip or `unar` into a folder of their own. Links inside a result are not followed when files are listed or sent. |
| **The news server** | Treated as a third party: one article may take at most 32 MB, an article can't write beyond 1 TiB into a file, message ids with spaces or control characters are dropped so they can't add NNTP commands. TLS certificates are checked. |
| **NZB files** | Limited in size (`MAX_NZB_MB`). `append` fetches an NZB from an address only for a signed-in user, with a time limit, and never logs the address (it holds the indexer's key). `FETCH_URLS=0` switches that off. |
| **Torrents** | Off unless `TORRENTS=1`; until then no extra port is open. File names in a torrent that lead out of its folder are refused, every piece is checked against its hash, and the local network is not searched for peers. DHT is not used for private torrents. |
| **The torrent proxy** | With one set, torrent traffic never goes around it. Only admins can set it. Its password is never sent to the browser; set on the Admin page it is kept readable in the database, so protect that file, or use `TORRENT_PROXY`. |
| **Browser** | Content-Security-Policy (own origin only), `X-Frame-Options: DENY`, `nosniff`, no referrer; API answers and downloads are never cached. Without single sign-on no cookies are used for signing in, so there is nothing for another site to ride on. With [single sign-on](sso.md) the session cookie is `HttpOnly` and `SameSite=Lax`, and `/web` also wants a header only the page itself can send. |
| **Container** | Runs as a non-root user with all capabilities dropped (Podman unit). |

## What is left to you

- **TLS.** Without it, keys and links can be read on the network.
- **Who gets a link.** A download link is a key to those files. Remove the download to end it.
- **Who gets a user.** Every user can make the server download any NZB and fill the disk, and, through `append` with an address, make it request a page on your network (it only learns whether that was an NZB).
- **Torrents.** With them on, everyone in a torrent sees your IP address (or that of the
  [HTTP proxy](torrents.md#through-an-http-proxy-gluetun)), every user can add torrents, and a torrent can
  name trackers and peers on your network that the server then tries to reach. Port 6881 is meant to be reachable from
  the internet; 6789 is not.
- **The unpackers.** `unrar`, 7-Zip and `par2` read files from Usenet; keep the image up to date
  (`AutoUpdate=registry`).

Found something? See the [security policy](https://github.com/jwklijnsma/nzbforgeget/security/policy).
