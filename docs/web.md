# Web page and download links

Open `http://<host>:6789/` and sign in with your API key. The key is kept for this browser tab only.
With [single sign-on](sso.md) on, you sign in at your identity provider instead and API keys are not
accepted on the web page.

![The downloads of a user, one opened to show its files](img/downloads.png)

## Add a download

Drop one or more `.nzb` files on **Add a download**, or choose them. A category is optional: with one, the
result goes to that category's folder. The download joins the queue at once and you get its **download link**.

With [torrents](torrents.md) switched on, `.torrent` files and magnet links can be added here too.

## The download link

Every download has a link of the form `http://<host>:6789/d/<token>`. It opens a page that follows the
download and, when it is done, lists the files:

![The page a download link opens](img/link.png)

- **Download** fetches one file. Browsers and download managers can pause and resume it.
- **Download everything (.tar)** sends all files as one archive, made while it is sent, so it starts at once
  and takes no extra disk space.

The link works **without signing in**: whoever has it can see and fetch that one download, nothing else. The
token is 48 random characters. Give the link only to people who may have the files; **Remove** ends it.

## Your downloads

You see the downloads you added, on the web page or through the NZBGet API with your user. Per download:
**Copy link**, **Pause** / **Resume**, **Retry** (after a failure) and **Remove** (which also removes the files).

Downloads added on the web page are removed after [`LINK_DAYS`](configuration.md#web-page) days (7 unless you
change it). Downloads added by Sonarr or Radarr are not: those programs tidy up themselves.

A shared guest account can be tidied up sooner: the downloads of the users in
[`GUEST_USERS`](configuration.md#web-page) are removed 24 hours after they were added, whether they finished
or not, so a download that got stuck does not stay behind either.

## The Admin page

Admins have a second page, **Admin**, next to **Downloads**:

![The Admin page: downloader, live numbers, users and all downloads](img/admin.png)

- **Downloader**: what is being fetched right now, for whom, with its progress, and what is being repaired
  or unpacked. **Pause all** / **Resume all** stops and starts the downloader.
- **Right now**: speed, connections in use, the news server, free disk space and how long the server has run.
- **HTTP proxy for torrents** (with [torrents](torrents.md) on): send torrents through a
  [proxy such as gluetun's](torrents.md#through-an-http-proxy-gluetun), and see it when that proxy does not work.
- **Users**: every user with their number of downloads. Click a name to see only that user's downloads.
- **All downloads**: everybody's downloads with their owner and live progress; **Active**, **Done**,
  **Failed** and **All** choose which. Click one to see its link and files, as on your own page, and use
  **Pause**, **Retry** and **Remove** on it.

The page refreshes itself every two seconds. Users who are not an admin don't get the page.
