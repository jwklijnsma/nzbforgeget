# Known limits

- **One news server.** There are no backup or fill servers; an article the provider doesn't have counts as
  missing.
- **One download at a time**, with all connections. Others wait in the queue by priority.
- **No speed limit and no schedule.** *Pause all* is the only brake.
- **JSON-RPC only.** Clients that speak only NZBGet's XML-RPC can't connect. Sonarr, Radarr, Lidarr and
  Prowlarr use JSON-RPC.
- **`append` needs the NZB itself.** An address to fetch the NZB from is refused.
- **A resumed download counts from where it restarts.** Finished files are kept after a restart; the files
  that were in flight are fetched again from their first article.
- **Scrambled names need par2.** Files posted under random names without an extension are renamed by a par2
  run. Without par2 files in the post, or without `par2` installed, they keep the names they came with, and
  archives among them are not unpacked.
- **Archives inside archives** are not unpacked a second time.
- **Download links are not tied to a user.** Whoever has the link can fetch that download until it is removed.
- **No single sign-on** (nzbforge has it): the web page signs in with the API key.
- **Disk space is not checked up front.** A download that doesn't fit fails when the disk is full.
