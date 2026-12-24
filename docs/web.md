# Web page and download links

Open `http://<host>:6789/` and sign in with your API key. The key is kept for this browser tab only.

![The downloads of a user, one opened to show its files](img/downloads.png)

## Add a download

Drop one or more `.nzb` files on **Add a download**, or choose them. A category is optional: with one, the
result goes to that category's folder. The download joins the queue at once and you get its **download link**.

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

## Admins

An admin can tick **Everybody's** to see and manage all downloads, and **Pause all** / **Resume all** to stop
and start the downloader.
