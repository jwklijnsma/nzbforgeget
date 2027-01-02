//! The torrent client: magnet links and .torrent files, next to the Usenet downloads. Several run
//! at once, because a torrent is as fast as the people who share it. What is finished is handed to
//! the same unpack and move step; the torrent's own copy stays in `torrent/<id>/` to seed from.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv6Addr, SocketAddr};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::db::{self, col, values};
use laravel::http::client::reqwest::Url;
use librqbit::api::TorrentIdOrHash;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, DhtSessionConfig,
    ListenerOptions, Magnet, ManagedTorrent, Session, SessionOptions, TorrentStatsState,
};
use serde::Serialize;
use tokio::task::JoinHandle;

use crate::engine::locked;
use crate::jobs::{self, DONE, DOWNLOADING, FAILED, Job, PAUSED, PROCESSING, QUEUED};
use crate::proxy::{Bridge, Proxy};
use crate::settings::{Settings, TorrentSettings, safe_name};

/// After the torrent client could not start (the port is taken), wait this long before the next try.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Progress is written down this often, for the numbers after a restart.
const SAVE_EVERY: Duration = Duration::from_secs(30);
/// Every file of a torrent stays open while it runs.
const MAX_FILES: usize = 5000;
const MAX_MAGNET: usize = 16 << 10;
const MAX_TRACKERS: usize = 50;

/// What a magnet link or .torrent file says about itself.
pub struct Facts {
    pub hash: String,
    /// None when a magnet link doesn't tell.
    pub name: Option<String>,
    /// 0 for a magnet link: known once somebody who has the torrent was found.
    pub bytes: u64,
    pub files: usize,
    /// A magnet link, cleaned up; None for a .torrent file.
    pub magnet: Option<String>,
}

/// Whether this is a magnet link or a .torrent file, rather than an NZB.
pub fn is_torrent(content: &[u8]) -> bool {
    let content = content.trim_ascii_start();
    let magnet = content
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case(b"magnet:"));
    // A bencoded dictionary: "d", then the length of its first key.
    magnet || matches!(content, [b'd', digit, ..] if digit.is_ascii_digit())
}

/// Reads a magnet link or .torrent file. The error text is for the person who sent it.
pub fn read(content: &[u8]) -> Result<Facts, String> {
    if content.trim_ascii_start().starts_with(b"d") {
        return read_file(content.trim_ascii_start());
    }
    let text = std::str::from_utf8(content).map_err(|_| "it is not a magnet link")?;
    read_magnet(text.trim())
}

fn read_file(content: &[u8]) -> Result<Facts, String> {
    let meta = librqbit::torrent_from_bytes(content)
        .map_err(|_| "it is not a torrent file this server can read (BitTorrent v1)")?;
    let hash = meta.info_hash.as_string();
    let info = meta.info.data.validate().map_err(|e| e.to_string())?;
    let files = info.iter_file_details().count();
    if files > MAX_FILES {
        return Err(format!("it has more than {MAX_FILES} files"));
    }
    let name = info.name().map(|name| name.into_owned());
    Ok(Facts {
        hash,
        name: name.filter(|name| !name.trim().is_empty()),
        bytes: info.lengths().total_length(),
        files,
        magnet: None,
    })
}

fn read_magnet(text: &str) -> Result<Facts, String> {
    if text.len() > MAX_MAGNET {
        return Err("the magnet link is too long".into());
    }
    let given = Url::parse(text).map_err(|_| "it is not a magnet link")?;
    // Only the parts used here are kept: the hash, the name and the trackers.
    let mut clean = Url::parse("magnet:").map_err(|e| e.to_string())?;
    let mut trackers = 0;
    for (key, value) in given.query_pairs() {
        let keep = match key.as_ref() {
            "xt" => value.starts_with("urn:btih:"),
            "dn" => true,
            "tr" => {
                trackers += 1;
                let known = ["udp://", "http://", "https://"];
                trackers <= MAX_TRACKERS && known.iter().any(|start| value.starts_with(start))
            }
            _ => false,
        };
        if keep {
            clean.query_pairs_mut().append_pair(&key, &value);
        }
    }
    let clean = clean.to_string();
    let unusable = "the magnet link has no BitTorrent v1 hash (xt=urn:btih:…)";
    let magnet = Magnet::parse(&clean).map_err(|_| unusable)?;
    Ok(Facts {
        hash: magnet.as_id20().ok_or(unusable)?.as_string(),
        name: magnet.name.filter(|name| !name.trim().is_empty()),
        bytes: 0,
        files: 0,
        magnet: Some(clean),
    })
}

/// A proxy only carries TCP, while rqbit asks udp:// trackers directly: those must go.
fn proxied(tracker: &str) -> bool {
    Url::parse(tracker).is_ok_and(|url| ["http", "https"].contains(&url.scheme()))
}

const NO_TRACKER: &str = "It can't be fetched through the HTTP proxy: it names no http or https tracker, and a proxy \
                          can't reach other trackers or the DHT network";

/// A magnet link with only the trackers a proxy can reach.
fn proxied_magnet(magnet: &str) -> Result<String, String> {
    let given = Url::parse(magnet).map_err(|error| error.to_string())?;
    let mut clean = Url::parse("magnet:").map_err(|error| error.to_string())?;
    let mut trackers = 0;
    for (key, value) in given.query_pairs() {
        if key == "tr" {
            if !proxied(&value) {
                continue;
            }
            trackers += 1;
        }
        clean.query_pairs_mut().append_pair(&key, &value);
    }
    if trackers == 0 {
        return Err(NO_TRACKER.into());
    }
    Ok(clean.to_string())
}

/// A .torrent file with only the trackers a proxy can reach. What is hashed stays as it was.
fn proxied_file(content: &[u8]) -> Result<Vec<u8>, String> {
    let meta = librqbit::torrent_from_bytes(content).map_err(|error| error.to_string())?;
    let mut clean = b"d13:announce-listl".to_vec();
    let mut trackers = 0;
    for tracker in meta.iter_announce() {
        let tracker: &[u8] = tracker.as_ref();
        if std::str::from_utf8(tracker).is_ok_and(proxied) {
            trackers += 1;
            clean.extend(format!("l{}:", tracker.len()).into_bytes());
            clean.extend(tracker);
            clean.push(b'e');
        }
    }
    if trackers == 0 {
        return Err(NO_TRACKER.into());
    }
    clean.extend(b"e4:info");
    clean.extend(meta.info.raw_bytes.as_ref());
    clean.push(b'e');
    Ok(clean)
}

const PROXY: &str = "torrent_proxy";

/// The address of the HTTP proxy to use: of the environment, or else what an admin set.
pub async fn proxy(options: &TorrentSettings) -> laravel::Result<Option<String>> {
    if options.proxy.is_some() {
        return Ok(options.proxy.clone());
    }
    db::default_connection()?
        .query("SELECT value FROM settings WHERE name = ?")
        .bind(PROXY)
        .scalar()
        .await
}

/// Keeps the address an admin set; an empty one switches the proxy off. The next tick uses it.
pub async fn set_proxy(address: &str) -> laravel::Result<()> {
    let connection = db::default_connection()?;
    if address.is_empty() {
        let sql = "DELETE FROM settings WHERE name = ?";
        connection.query(sql).bind(PROXY).statement().await?;
    } else {
        let sql = "INSERT OR REPLACE INTO settings (name, value) VALUES (?, ?)";
        connection
            .query(sql)
            .bind(PROXY)
            .bind(address.to_string())
            .statement()
            .await?;
    }
    Ok(())
}

/// A torrent of this user that is waiting, being fetched or seeding, by its hash.
pub async fn running(user_id: i64, hash: &str) -> laravel::Result<Option<Job>> {
    let found: Vec<Job> = db::table("jobs")
        .filter(col("user_id").eq(user_id))
        .filter(col("info_hash").eq(hash.to_string()))
        .get()
        .await?;
    Ok(found.into_iter().find(|job| !job.finished() || job.seeding))
}

/// Whether a finished torrent has given back enough: what its client asked for, or else the settings.
/// Of the limits there are, the first one reached counts.
pub fn seeded_enough(options: &TorrentSettings, job: &Job, uploaded: u64, now: i64) -> bool {
    let size = job.total_bytes.max(0) as f64;
    let age = now - job.finished_at.unwrap_or(now);
    let (ratio, minutes) = (job.params["ratio"].as_f64(), job.params["minutes"].as_i64());
    if ratio.is_some() || minutes.is_some() {
        return ratio.is_some_and(|ratio| uploaded as f64 >= ratio * size)
            || minutes.is_some_and(|minutes| age >= minutes.saturating_mul(60));
    }
    (options.seed_ratio > 0.0 && uploaded as f64 >= options.seed_ratio * size)
        || age >= (options.seed_hours as i64).saturating_mul(3600)
}

/// What a torrent is doing right now.
#[derive(Clone, Default, Serialize)]
pub struct Live {
    pub state: &'static str,
    pub rate: u64,
    pub up_rate: u64,
    pub remaining: u64,
    pub uploaded: u64,
    /// People it is connected to.
    pub peers: usize,
}

/// What a magnet link turned into: the .torrent file, and who was found to have it.
type Resolved = Result<(Vec<u8>, Vec<SocketAddr>), String>;

enum Phase {
    Resolving(JoinHandle<Resolved>),
    Running(Arc<ManagedTorrent>),
}

struct Active {
    phase: Phase,
    hash: String,
    /// In total, over restarts and pauses.
    uploaded: u64,
    /// The last reading of the session's own counter, which starts at 0 after a pause.
    counter: u64,
    progress: u64,
    /// When something last came in.
    moved: Instant,
    saved: Instant,
}

impl Active {
    fn new(phase: Phase, job: &Job) -> Self {
        Self {
            phase,
            hash: job.info_hash.clone().unwrap_or_default(),
            uploaded: job.uploaded_bytes.max(0) as u64,
            counter: 0,
            progress: 0,
            moved: Instant::now(),
            saved: Instant::now(),
        }
    }
}

#[derive(Default)]
struct Run {
    /// Made when the first torrent is there: without torrents no port is open.
    session: Option<Arc<Session>>,
    /// The address of the HTTP proxy the session was or will be made with.
    proxy: Option<String>,
    bridge: Option<Bridge>,
    retry_at: Option<Instant>,
    active: HashMap<i64, Active>,
    /// Folders of torrents that ended while the server was off have been removed.
    swept: bool,
}

#[derive(Default)]
pub struct Torrents {
    run: tokio::sync::Mutex<Run>,
    live: Mutex<HashMap<i64, Live>>,
    proxy_problem: Mutex<Option<String>>,
}

fn row(id: i64, status: &'static str) -> laravel::db::Builder {
    db::table("jobs")
        .filter(col("id").eq(id))
        .filter(col("status").eq(status))
}

async fn fail(job: &Job, message: String) -> laravel::Result<()> {
    tracing::warn!("{}: {message}", job.name);
    row(job.id, DOWNLOADING)
        .update(values! {
            status: FAILED, delete_status: "BAD", finished_at: jobs::now(),
            message: message.chars().take(500).collect::<String>(),
        })
        .await?;
    Ok(())
}

/// With a proxy everything goes through it or not at all: no DHT (that is UDP), and no open port.
async fn open(
    settings: &Settings,
    options: &TorrentSettings,
    bridge: Option<&Bridge>,
) -> Result<Arc<Session>, String> {
    let _ = librqbit::try_increase_nofile_limit();
    let session = SessionOptions {
        // Nothing is kept outside DATA_DIR, and the local network is not searched.
        dht: (options.dht && bridge.is_none()).then_some(DhtSessionConfig {
            bootstrap_addrs: None,
            port: None,
            persistence: None,
        }),
        persistence: None,
        disable_local_service_discovery: true,
        connect: bridge.map(|bridge| ConnectionOptions {
            proxy_url: Some(bridge.url.clone()),
            ..Default::default()
        }),
        listen: bridge.is_none().then(|| ListenerOptions {
            listen_addr: (Ipv6Addr::UNSPECIFIED, options.port).into(),
            ..Default::default()
        }),
        ratelimits: LimitsConfig {
            upload_bps: NonZeroU32::new(options.upload_kb.saturating_mul(1024)),
            download_bps: None,
        },
        peer_limit: Some(options.peers),
        ..Default::default()
    };
    Session::new_with_opts(settings.torrents_dir(), session)
        .await
        .map_err(|error| format!("{error:#}"))
}

/// Finds somebody who has the torrent of a magnet link and asks them what is in it.
async fn resolve(session: Arc<Session>, magnet: String) -> Resolved {
    let options = AddTorrentOptions {
        list_only: true,
        ..Default::default()
    };
    match session
        .add_torrent(AddTorrent::from_url(magnet), Some(options))
        .await
    {
        Ok(AddTorrentResponse::ListOnly(found)) => {
            Ok((found.torrent_bytes.to_vec(), found.seen_peers))
        }
        Ok(_) => Err("This torrent is already being downloaded".into()),
        Err(error) => Err(format!("The magnet link can't be used: {error:#}")),
    }
}

impl Run {
    /// The error is None while it waits for the next try.
    async fn session(
        &mut self,
        settings: &Settings,
        options: &TorrentSettings,
    ) -> Result<Arc<Session>, Option<String>> {
        if let Some(session) = &self.session {
            return Ok(session.clone());
        }
        if self.retry_at.is_some_and(|at| Instant::now() < at) {
            return Err(None);
        }
        let opened = async {
            let bridge = match &self.proxy {
                Some(address) => {
                    let proxy = Proxy::parse(address);
                    let proxy = proxy.map_err(|problem| format!("the HTTP proxy: {problem}"))?;
                    Some(Bridge::start(proxy).await?)
                }
                None => None,
            };
            Ok((open(settings, options, bridge.as_ref()).await?, bridge))
        };
        match opened.await {
            Ok((session, bridge)) => {
                self.bridge = bridge;
                Ok(self.session.insert(session).clone())
            }
            Err(problem) => {
                tracing::warn!("the torrent client can't start: {problem}");
                self.retry_at = Some(Instant::now() + RETRY_AFTER);
                Err(Some(problem))
            }
        }
    }

    /// Stops everything, for a session with another proxy. The torrents carry on in that one.
    async fn close(&mut self) -> laravel::Result<()> {
        let ids: Vec<i64> = self.active.keys().copied().collect();
        for id in ids {
            let uploaded = self.active.get(&id).map_or(0, |active| active.uploaded);
            self.stop(id).await;
            db::table("jobs")
                .filter(col("id").eq(id))
                .update(values! { uploaded_bytes: uploaded as i64 })
                .await?;
        }
        if let Some(session) = self.session.take() {
            session.stop().await;
        }
        self.bridge = None;
        self.retry_at = None;
        Ok(())
    }

    /// Stops a torrent. Its files stay.
    async fn stop(&mut self, id: i64) {
        match self.active.remove(&id).map(|active| active.phase) {
            Some(Phase::Resolving(task)) => task.abort(),
            Some(Phase::Running(handle)) => {
                if let Some(session) = &self.session {
                    let _ = session
                        .delete(TorrentIdOrHash::Id(handle.id()), false)
                        .await;
                }
            }
            None => {}
        }
    }

    /// Runs a torrent of which the .torrent file is there. Files it fetched before are checked first.
    async fn run(
        &mut self,
        session: &Arc<Session>,
        settings: &Settings,
        job: &Job,
        content: Vec<u8>,
        peers: Vec<SocketAddr>,
    ) -> Result<(), String> {
        let content = match self.proxy {
            Some(_) => proxied_file(&content)?,
            None => content,
        };
        let dir = settings.torrent_dir(job.id);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|error| format!("Can't write to {}: {error}", dir.display()))?;
        let options = AddTorrentOptions {
            overwrite: true,
            output_folder: Some(dir.to_string_lossy().into_owned()),
            initial_peers: Some(peers),
            ..Default::default()
        };
        match session
            .add_torrent(AddTorrent::from_bytes(content), Some(options))
            .await
        {
            Ok(AddTorrentResponse::Added(_, handle)) => {
                self.active
                    .insert(job.id, Active::new(Phase::Running(handle), job));
                Ok(())
            }
            Ok(_) => Err("This torrent is already being downloaded".into()),
            Err(error) => Err(format!("The torrent can't be used: {error:#}")),
        }
    }

    async fn start(
        &mut self,
        session: &Arc<Session>,
        settings: &Settings,
        job: &Job,
    ) -> Result<(), String> {
        if let Ok(content) = tokio::fs::read(settings.torrent_path(job.id)).await {
            return self.run(session, settings, job, content, Vec::new()).await;
        }
        let magnet = tokio::fs::read_to_string(settings.magnet_path(job.id))
            .await
            .map_err(|error| format!("The torrent can't be read: {error}"))?;
        let magnet = match self.proxy {
            Some(_) => proxied_magnet(&magnet)?,
            None => magnet,
        };
        let task = tokio::spawn(resolve(session.clone(), magnet));
        self.active
            .insert(job.id, Active::new(Phase::Resolving(task), job));
        Ok(())
    }
}

impl Torrents {
    pub fn live(&self) -> HashMap<i64, Live> {
        locked(&self.live).clone()
    }

    /// What is wrong with the HTTP proxy, as of the last connection through it.
    pub fn proxy_problem(&self) -> Option<String> {
        locked(&self.proxy_problem).clone()
    }

    /// Brings what runs in line with the list of downloads. The server calls this every second, so
    /// whoever pauses, removes or retries a download only has to change the list.
    pub async fn tick(&self, settings: &Settings, paused: bool) -> laravel::Result<()> {
        let Some(options) = &settings.torrents else {
            return Ok(());
        };
        let mut run = self.run.lock().await;
        let run = &mut *run;
        let proxy = proxy(options).await?;
        if run.proxy != proxy {
            run.close().await?;
            run.proxy = proxy;
        }
        *locked(&self.proxy_problem) = run.bridge.as_ref().and_then(Bridge::problem);
        let mut rows: Vec<Job> = db::table("jobs")
            .filter(col("kind").eq(jobs::TORRENT))
            .order_by(col("priority").desc())
            .order_by(col("id").asc())
            .get()
            .await?;
        rows.retain(|job| !job.finished() || (job.seeding && job.status == DONE));

        let wanted: HashSet<i64> = rows.iter().map(|job| job.id).collect();
        if !run.swept {
            run.swept = true;
            sweep(settings, &wanted).await;
        }
        let ended: Vec<i64> = run
            .active
            .iter()
            .filter(|(id, active)| {
                // Without its folder it was removed or is to be fetched again from the start.
                let running = matches!(active.phase, Phase::Running(_));
                !wanted.contains(id) || (running && !settings.torrent_dir(**id).exists())
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ended {
            run.stop(id).await;
            if !wanted.contains(&id) {
                let _ = tokio::fs::remove_dir_all(settings.torrent_dir(id)).await;
            }
        }

        let mut live = HashMap::new();
        for job in &rows {
            if let Some(now) = self.follow(run, settings, options, job, paused).await? {
                live.insert(job.id, now);
            }
        }
        *locked(&self.live) = live;
        if !paused {
            self.start_next(run, settings, options, &rows).await?;
        }
        Ok(())
    }

    /// Looks at one torrent: finished, stuck, seeded enough?
    async fn follow(
        &self,
        run: &mut Run,
        settings: &Settings,
        options: &TorrentSettings,
        job: &Job,
        paused: bool,
    ) -> laravel::Result<Option<Live>> {
        let Some(active) = run.active.get_mut(&job.id) else {
            return Ok(None);
        };
        let hold = paused
            || [PAUSED, QUEUED].contains(&job.status.as_str())
            || (job.status == PROCESSING && !job.seeding);
        let stuck = options.stall_hours > 0
            && active.moved.elapsed() >= Duration::from_secs(options.stall_hours * 3600);
        let nobody = || {
            format!(
                "Nothing came in for {} hours: nobody seems to share this torrent",
                options.stall_hours
            )
        };
        let handle = match &mut active.phase {
            Phase::Running(handle) => handle.clone(),
            Phase::Resolving(_) if hold => {
                run.stop(job.id).await;
                return Ok(None);
            }
            Phase::Resolving(task) if task.is_finished() => {
                let found = task.await.unwrap_or_else(|error| Err(error.to_string()));
                run.active.remove(&job.id);
                if let Err(problem) = resolved(run, settings, job, found).await? {
                    fail(job, problem).await?;
                }
                return Ok(None);
            }
            Phase::Resolving(_) => {
                if stuck {
                    fail(job, nobody()).await?;
                }
                return Ok(Some(Live {
                    state: "Looking for the torrent",
                    ..Live::default()
                }));
            }
        };

        let stats = handle.stats();
        let checking = matches!(stats.state, TorrentStatsState::Initializing { .. });
        if let Some(problem) = stats.error {
            if job.status == DOWNLOADING {
                fail(job, format!("The torrent stopped: {problem}")).await?;
            } else if job.status == DONE {
                tracing::warn!("{}: seeding stopped: {problem}", job.name);
                end_seeding(job.id, active.uploaded).await?;
            }
            return Ok(None);
        }
        if stats.live.is_some() {
            active.uploaded += stats.uploaded_bytes.saturating_sub(active.counter);
            active.counter = stats.uploaded_bytes;
        } else {
            active.counter = 0;
        }
        if checking || hold || stats.progress_bytes != active.progress {
            active.moved = Instant::now();
        }
        if !checking {
            active.progress = stats.progress_bytes;
        }
        let uploaded = active.uploaded;

        if hold != handle.is_paused()
            && let Some(session) = &run.session
        {
            let changed = if hold {
                session.pause(&handle).await
            } else {
                session.unpause(&handle).await
            };
            if let Err(error) = changed {
                tracing::debug!("{}: {error:#}", job.name);
            }
        }

        if stats.finished && job.status == DOWNLOADING {
            let seed = !seeded_enough(options, job, uploaded, jobs::now());
            row(job.id, DOWNLOADING)
                .update(values! {
                    status: PROCESSING, seeding: seed, uploaded_bytes: uploaded as i64,
                    done_bytes: job.total_bytes,
                })
                .await?;
        } else if job.status == DONE && seeded_enough(options, job, uploaded, jobs::now()) {
            tracing::info!("{}: seeded enough", job.name);
            end_seeding(job.id, uploaded).await?;
        } else if stuck && job.status == DOWNLOADING {
            fail(job, nobody()).await?;
        } else if active.saved.elapsed() >= SAVE_EVERY {
            active.saved = Instant::now();
            let done = if job.status == DOWNLOADING {
                active.progress as i64
            } else {
                job.done_bytes
            };
            db::table("jobs")
                .filter(col("id").eq(job.id))
                .update(values! { uploaded_bytes: uploaded as i64, done_bytes: done })
                .await?;
        }

        let total = job.total_bytes.max(0) as u64;
        let bytes = |mbps: f64| (mbps * 1024.0 * 1024.0) as u64;
        let now = stats.live.as_ref();
        Ok(Some(Live {
            state: if checking {
                "Checking files"
            } else {
                "Downloading"
            },
            rate: now.map_or(0, |now| bytes(now.download_speed.mbps)),
            up_rate: now.map_or(0, |now| bytes(now.upload_speed.mbps)),
            remaining: if checking {
                total.saturating_sub(job.done_bytes.max(0) as u64)
            } else {
                total.saturating_sub(active.progress)
            },
            uploaded,
            peers: now.map_or(0, |now| now.snapshot.peer_stats.live as usize),
        }))
    }

    /// Fills the places that are free, and carries on what ran before a restart.
    async fn start_next(
        &self,
        run: &mut Run,
        settings: &Settings,
        options: &TorrentSettings,
        rows: &[Job],
    ) -> laravel::Result<()> {
        let status = |job: &&Job, status: &str| job.status == status;
        let mut free = options
            .active
            .saturating_sub(rows.iter().filter(|job| status(job, DOWNLOADING)).count());
        let again = rows.iter().filter(|job| {
            !run.active.contains_key(&job.id) && (status(job, DOWNLOADING) || job.seeding)
        });
        let next = rows.iter().filter(|job| status(job, QUEUED));
        let start: Vec<&Job> = again.chain(next).collect();
        for job in start {
            let queued = job.status == QUEUED;
            if queued && free == 0 {
                break;
            }
            let session = match run.session(settings, options).await {
                Ok(session) => session,
                Err(problem) => {
                    if let Some(problem) = problem {
                        let message = format!("The torrent client can't start: {problem}");
                        db::table("jobs")
                            .filter(col("id").eq(job.id))
                            .update(
                                values! { message: message.chars().take(500).collect::<String>() },
                            )
                            .await?;
                    }
                    break;
                }
            };
            // The same torrent for two people: the second starts when the first has it, and then
            // takes over the seeding.
            let other = run
                .active
                .iter()
                .find(|(id, active)| **id != job.id && Some(&active.hash) == job.info_hash.as_ref())
                .map(|(id, _)| *id);
            if let Some(other) = other {
                if rows.iter().any(|row| row.id == other && row.status == DONE) {
                    let uploaded = run.active.get(&other).map_or(0, |active| active.uploaded);
                    end_seeding(other, uploaded).await?;
                }
                continue;
            }
            if queued {
                let taken = row(job.id, QUEUED)
                    .update(values! { status: DOWNLOADING, message: None::<String> })
                    .await?;
                if taken == 0 {
                    continue;
                }
                free -= 1;
            }
            // Paused before: it is still there, and goes on by itself now that its status changed.
            if run.active.contains_key(&job.id) {
                continue;
            }
            if let Err(problem) = run.start(&session, settings, job).await {
                if job.seeding {
                    tracing::warn!("{}: can't seed: {problem}", job.name);
                    end_seeding(job.id, job.uploaded_bytes.max(0) as u64).await?;
                } else {
                    fail(job, problem).await?;
                }
            }
        }
        Ok(())
    }
}

/// Stops seeding: the next tick removes the torrent's own copy of the files.
async fn end_seeding(id: i64, uploaded: u64) -> laravel::Result<()> {
    db::table("jobs")
        .filter(col("id").eq(id))
        .update(values! { seeding: false, uploaded_bytes: uploaded as i64 })
        .await?;
    Ok(())
}

/// The .torrent file of a magnet link was found: keep it, and start.
async fn resolved(
    run: &mut Run,
    settings: &Settings,
    job: &Job,
    found: Resolved,
) -> laravel::Result<Result<(), String>> {
    let (content, peers) = match found {
        Ok(found) => found,
        Err(problem) => return Ok(Err(problem)),
    };
    let facts = match read_file(&content) {
        Ok(facts) => facts,
        Err(problem) => return Ok(Err(format!("The torrent can't be used: {problem}"))),
    };
    if let Err(error) = tokio::fs::write(settings.torrent_path(job.id), &content).await {
        return Ok(Err(format!("The torrent can't be saved: {error}")));
    }
    // A magnet link without a name got its hash as one.
    let name = match facts.name {
        Some(name) if Some(&job.name) == job.info_hash.as_ref() => safe_name(&name),
        _ => job.name.clone(),
    };
    row(job.id, DOWNLOADING)
        .update(values! { name: name, total_bytes: facts.bytes as i64, files: facts.files as i64 })
        .await?;
    let Some(session) = run.session.clone() else {
        return Ok(Ok(()));
    };
    Ok(run.run(&session, settings, job, content, peers).await)
}

/// Removes the folders of torrents that are not needed any more.
async fn sweep(settings: &Settings, wanted: &HashSet<i64>) {
    let Ok(mut entries) = tokio::fs::read_dir(settings.torrents_dir()).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let id = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok());
        if id.is_some_and(|id: i64| !wanted.contains(&id)) {
            let _ = tokio::fs::remove_dir_all(entry.path()).await;
        }
    }
}
