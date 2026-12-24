# Command line

The same program is the server and the admin tool. In a container, put `podman exec nzbforgeget` in front.

| Command | What it does |
|---|---|
| `nzbforgeget serve --host 0.0.0.0 --port 6789` | The server: NZBGet API, web page and downloader. |
| `nzbforgeget db:init` | Creates the tables and folders when they are missing. With no users yet, it creates `admin` (key from `ADMIN_KEY`, or a random one that is printed). The container runs this on every start. |
| `nzbforgeget create-user NAME [--admin]` | Creates a user and prints its API key. Names are letters, digits, `.`, `-` and `_`. |
| `nzbforgeget rotate-key NAME` | Gives a user a new API key; the old one stops working at once. |
| `nzbforgeget delete-user NAME` | Removes a user. Their downloads stay until an admin removes them. |
| `nzbforgeget list` | Lists the users. |
| `nzbforgeget health` | Asks the running server whether it answers; the container's health check. |
| `nzbforgeget key:generate --show` | Prints a new `APP_KEY`. |

API keys are shown once, when they are made. The database holds only a SHA-256 of each key, so a lost key
can't be looked up: use `rotate-key`.
