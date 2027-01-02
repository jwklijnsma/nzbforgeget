//! The downloader: takes the next download from the queue, fetches its articles over all
//! connections at once, and writes each decoded article straight to its place in the file.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use laravel::db::{self, col, values};
use serde::{Deserialize, Serialize};

use crate::jobs::{self, DOWNLOADING, FAILED, Job, PROCESSING, QUEUED};
use crate::postprocess;
use crate::settings::{Settings, free_path, safe_name};
use crate::torrents::{self, Torrents};
use crate::usenet::nntp::{self, Nntp};
use crate::usenet::nzb::{self, Nzb};
use crate::usenet::yenc;

/// A decoded article may not claim a place further into its file than this (1 TiB).
const MAX_OFFSET: u64 = 1 << 40;
/// After the news server could not be reached, wait this long before the next try.
const RETRY_AFTER: Duration = Duration::from_secs(30);

pub(crate) fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the downloader is doing right now, for the web page and the API.
#[derive(Clone, Default, Serialize)]
pub struct Live {
    /// The download that is being fetched.
    pub job: Option<i64>,
    /// Bytes still to fetch for that download.
    pub remaining: u64,
    pub failed: u64,
    /// Bytes per second.
    pub rate: u64,
    pub connections: usize,
    /// The download that is being repaired, unpacked or moved, and which of those.
    pub post: Option<(i64, &'static str)>,
    /// The torrents that are fetched or seeded.
    pub torrents: HashMap<i64, torrents::Live>,
    #[serde(skip)]
    cancel: Arc<AtomicBool>,
}

impl Live {
    /// Bytes per second that come in, Usenet and torrents together.
    pub fn total_rate(&self) -> u64 {
        self.rate + self.torrents.values().map(|one| one.rate).sum::<u64>()
    }

    /// Bytes per second that go out to others.
    pub fn up_rate(&self) -> u64 {
        self.torrents.values().map(|one| one.up_rate).sum()
    }
}

struct Inner {
    settings: Settings,
    torrents: Torrents,
    paused: AtomicBool,
    live: Mutex<Live>,
    retry_at: Mutex<Option<Instant>>,
    started: Instant,
    /// What clients of the Transmission API must send along; new after every start.
    session_id: String,
}

/// One per application.
#[derive(Clone)]
pub struct Engine(Arc<Inner>);

/// Kept in the work folder so a restart does not fetch finished files again.
#[derive(Default, Serialize, Deserialize)]
struct State {
    /// Index of the file in the NZB, and the name it got on disk.
    files: BTreeMap<usize, String>,
    failed: u64,
    crc_errors: u64,
}

struct Slot {
    file: Mutex<Option<Arc<std::fs::File>>>,
    /// The name in the articles, known once the first one is decoded.
    name: Mutex<Option<String>>,
    /// Articles not handled yet.
    left: AtomicUsize,
}

struct Shared {
    settings: Settings,
    dir: PathBuf,
    nzb: Nzb,
    slots: Vec<Slot>,
    /// (file, segment) pairs still to fetch.
    queue: Mutex<VecDeque<(usize, usize)>>,
    done: AtomicU64,
    failed: AtomicU64,
    crc_errors: AtomicU64,
    connections: AtomicUsize,
    cancel: Arc<AtomicBool>,
    state: Mutex<State>,
}

enum Outcome {
    Finished {
        damaged: bool,
    },
    /// More is missing than can be repaired.
    Unhealthy,
    /// Paused, deleted or stopped from outside.
    Interrupted,
    Unreachable(String),
    Broken(String),
}

impl Shared {
    fn part_path(&self, file: usize) -> PathBuf {
        // A leading dot: a name from an article never starts with one, so the two can't clash.
        self.dir.join(format!(".{file}.part"))
    }

    fn file_name(&self, file: usize) -> String {
        let named = locked(&self.slots[file].name).clone();
        safe_name(&named.unwrap_or_else(|| self.nzb.files[file].name()))
    }

    /// Bytes of recovery data in this download, as far as the names tell.
    fn par_bytes(&self) -> u64 {
        if !self.settings.par2 {
            return 0;
        }
        (0..self.slots.len())
            .filter(|&file| nzb::is_par2_volume(&self.file_name(file)))
            .map(|file| self.nzb.files[file].bytes())
            .sum()
    }

    /// Decodes an article and writes it to its place. False when it is unusable.
    fn store(&self, file: usize, body: &[u8]) -> bool {
        let Ok(part) = yenc::decode(body) else {
            return false;
        };
        if part.offset > MAX_OFFSET {
            return false;
        }
        let slot = &self.slots[file];
        let handle = {
            let mut open = locked(&slot.file);
            match &*open {
                Some(handle) => handle.clone(),
                None => {
                    let created = std::fs::OpenOptions::new()
                        .create(true)
                        .truncate(false)
                        .write(true)
                        .open(self.part_path(file));
                    let Ok(created) = created else {
                        return false;
                    };
                    open.insert(Arc::new(created)).clone()
                }
            }
        };
        if handle.write_all_at(&part.data, part.offset).is_err() {
            return false;
        }
        if !part.name.is_empty() {
            locked(&slot.name).get_or_insert(part.name);
        }
        if !part.crc_ok {
            self.crc_errors.fetch_add(1, Ordering::Relaxed);
        }
        true
    }

    /// All articles of a file are handled: give it its real name and remember that.
    fn finish_file(&self, file: usize) {
        locked(&self.slots[file].file).take();
        let part = self.part_path(file);
        let mut state = locked(&self.state);
        if part.exists() {
            let wanted = self.file_name(file);
            let taken: HashSet<&String> = state.files.values().collect();
            let mut name = wanted.clone();
            let mut n = 1;
            while taken.contains(&name) || self.dir.join(&name).exists() {
                n += 1;
                name = format!("{n}.{wanted}");
            }
            if std::fs::rename(&part, self.dir.join(&name)).is_ok() {
                state.files.insert(file, name);
            }
        }
        state.failed = self.failed.load(Ordering::Relaxed);
        state.crc_errors = self.crc_errors.load(Ordering::Relaxed);
        if let Ok(json) = serde_json::to_vec(&*state) {
            let _ = std::fs::write(self.dir.join(postprocess::STATE_FILE), json);
        }
    }
}

/// One connection: takes articles from the queue until it is empty.
async fn worker(shared: Arc<Shared>) -> Result<(), String> {
    let mut connection: Option<Nntp> = None;
    let mut body = Vec::new();
    let retries = shared.settings.retries;
    let result = loop {
        if shared.cancel.load(Ordering::Relaxed) {
            break Ok(());
        }
        let Some((file, index)) = locked(&shared.queue).pop_front() else {
            break Ok(());
        };
        let segment = &shared.nzb.files[file].segments[index];
        let mut tries = 0;
        let found = loop {
            tries += 1;
            if connection.is_none() {
                match nntp::connect(&shared.settings).await {
                    Ok(opened) => {
                        connection = Some(opened);
                        shared.connections.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(error) if tries >= retries => {
                        // No connection: another worker gets the article, this one stops.
                        locked(&shared.queue).push_front((file, index));
                        return Err(error.to_string());
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(500 * u64::from(tries))).await;
                        continue;
                    }
                }
            }
            let Some(open) = connection.as_mut() else {
                continue;
            };
            match open.body(&segment.msgid, &mut body).await {
                Ok(found) => break found,
                Err(error) => {
                    // A connection that failed is not used again.
                    connection = None;
                    shared.connections.fetch_sub(1, Ordering::Relaxed);
                    if tries >= retries {
                        tracing::info!("article {} gave up: {error}", segment.msgid);
                        break false;
                    }
                }
            }
        };
        let stored = if found {
            let (writer, data) = (shared.clone(), std::mem::take(&mut body));
            let written =
                tokio::task::spawn_blocking(move || (writer.store(file, &data), data)).await;
            match written {
                Ok((stored, data)) => {
                    body = data;
                    stored
                }
                Err(_) => false,
            }
        } else {
            false
        };
        let counter = if stored { &shared.done } else { &shared.failed };
        counter.fetch_add(segment.bytes, Ordering::Relaxed);
        if shared.slots[file].left.fetch_sub(1, Ordering::AcqRel) == 1 {
            let finisher = shared.clone();
            let _ = tokio::task::spawn_blocking(move || finisher.finish_file(file)).await;
        }
    };
    if let Some(open) = connection {
        shared.connections.fetch_sub(1, Ordering::Relaxed);
        open.quit().await;
    }
    result
}

impl Engine {
    pub fn new(settings: Settings) -> Self {
        Self(Arc::new(Inner {
            settings,
            torrents: Torrents::default(),
            paused: AtomicBool::new(false),
            live: Mutex::new(Live::default()),
            retry_at: Mutex::new(None),
            started: Instant::now(),
            session_id: jobs::random_hex(24).unwrap_or_default(),
        }))
    }

    pub fn settings(&self) -> &Settings {
        &self.0.settings
    }

    pub fn session_id(&self) -> &str {
        &self.0.session_id
    }

    pub fn live(&self) -> Live {
        Live {
            torrents: self.0.torrents.live(),
            ..locked(&self.0.live).clone()
        }
    }

    /// What is wrong with the HTTP proxy of the torrent client, as far as it was used.
    pub fn proxy_problem(&self) -> Option<String> {
        self.0.torrents.proxy_problem()
    }

    pub fn paused(&self) -> bool {
        self.0.paused.load(Ordering::Relaxed)
    }

    pub fn uptime(&self) -> u64 {
        self.0.started.elapsed().as_secs()
    }

    /// Stop or start all downloading. What is being fetched carries on where it was.
    pub fn set_paused(&self, paused: bool) {
        self.0.paused.store(paused, Ordering::Relaxed);
        if paused {
            locked(&self.0.live).cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Stops fetching `id` when that is what the downloader is busy with (it was paused or deleted).
    pub fn interrupt(&self, id: i64) {
        let live = locked(&self.0.live);
        if live.job == Some(id) {
            live.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Free space where the downloads are written, in bytes.
    pub fn free_space(&self) -> u64 {
        rustix::fs::statvfs(&self.0.settings.data_dir)
            .map(|stat| stat.f_bavail.saturating_mul(stat.f_frsize))
            .unwrap_or(0)
    }

    /// Starts, follows and stops the torrents. The server calls this every second.
    pub async fn torrent_tick(&self) -> laravel::Result<()> {
        self.0.torrents.tick(&self.0.settings, self.paused()).await
    }

    /// Fetches the next NZB in the queue, if there is one. The server calls this every second.
    pub async fn tick(&self) -> laravel::Result<()> {
        let waiting = locked(&self.0.retry_at).is_some_and(|at| Instant::now() < at);
        if self.paused() || waiting || self.0.settings.server.is_none() {
            return Ok(());
        }
        let next: Option<Job> = db::table("jobs")
            .filter(col("kind").eq(jobs::NZB))
            .filter(col("status").is_in(vec![QUEUED, DOWNLOADING]))
            .order_by(col("priority").desc())
            .order_by(col("id").asc())
            .first()
            .await?;
        let Some(job) = next else {
            return Ok(());
        };
        let cancel = Arc::new(AtomicBool::new(false));
        *locked(&self.0.live) = Live {
            job: Some(job.id),
            remaining: (job.total_bytes - job.done_bytes - job.failed_bytes).max(0) as u64,
            cancel: cancel.clone(),
            post: self.live().post,
            ..Live::default()
        };
        // Only a download that is still wanted: it may have been paused in the meantime.
        let wanted = db::table("jobs")
            .filter(col("id").eq(job.id))
            .filter(col("status").is_in(vec![QUEUED, DOWNLOADING]))
            .update(values! { status: DOWNLOADING })
            .await?;
        let outcome = if wanted == 0 {
            Outcome::Interrupted
        } else {
            self.download(&job, cancel).await
        };
        let (failed, post) = (self.live().failed, self.live().post);
        *locked(&self.0.live) = Live {
            post,
            ..Live::default()
        };
        let row = || {
            db::table("jobs")
                .filter(col("id").eq(job.id))
                .filter(col("status").eq(DOWNLOADING))
        };
        match outcome {
            Outcome::Finished { damaged } => {
                let done = job.total_bytes - failed as i64;
                row()
                    .update(values! {
                        status: PROCESSING, damaged: damaged, done_bytes: done.max(0), failed_bytes: failed as i64,
                    })
                    .await?;
            }
            Outcome::Unhealthy => {
                self.fail(
                    &job,
                    "HEALTH",
                    "Too many articles are missing to repair this download",
                    failed,
                )
                .await?;
            }
            Outcome::Broken(problem) => self.fail(&job, "BAD", &problem, failed).await?,
            Outcome::Interrupted => {
                // Deleted while it was being fetched: what the workers wrote after that goes too.
                if jobs::find(job.id).await?.is_none() {
                    jobs::remove_files(&self.0.settings, &job).await;
                }
            }
            Outcome::Unreachable(problem) => {
                tracing::warn!("news server: {problem}");
                let message: String = format!("News server: {problem}")
                    .chars()
                    .take(500)
                    .collect();
                row().update(values! { message: message }).await?;
                *locked(&self.0.retry_at) = Some(Instant::now() + RETRY_AFTER);
            }
        }
        Ok(())
    }

    async fn fail(
        &self,
        job: &Job,
        delete_status: &'static str,
        message: &str,
        failed: u64,
    ) -> laravel::Result<()> {
        tracing::warn!("{}: {message}", job.name);
        db::table("jobs")
            .filter(col("id").eq(job.id))
            .filter(col("status").eq(DOWNLOADING))
            .update(values! {
                status: FAILED, delete_status: delete_status, message: message.to_string(),
                failed_bytes: failed as i64, finished_at: jobs::now(),
            })
            .await?;
        let _ = tokio::fs::remove_dir_all(self.0.settings.job_dir(job.id)).await;
        Ok(())
    }

    async fn download(&self, job: &Job, cancel: Arc<AtomicBool>) -> Outcome {
        let settings = &self.0.settings;
        let path = settings.nzb_path(job.id);
        let nzb = match tokio::task::spawn_blocking(move || nzb::open(&path)).await {
            Ok(Ok(nzb)) => nzb,
            Ok(Err(problem)) => {
                return Outcome::Broken(format!("The NZB can't be used: {problem}"));
            }
            Err(error) => return Outcome::Broken(format!("The NZB can't be read: {error}")),
        };
        let dir = settings.job_dir(job.id);
        if let Err(error) = tokio::fs::create_dir_all(&dir).await {
            return Outcome::Unreachable(format!("can't write to {}: {error}", dir.display()));
        }
        let mut state: State = tokio::fs::read(dir.join(postprocess::STATE_FILE))
            .await
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        state
            .files
            .retain(|file, name| *file < nzb.files.len() && dir.join(name).is_file());

        // Recovery volumes are only fetched when something turns out to be damaged.
        let all: Vec<usize> = (0..nzb.files.len())
            .filter(|file| !state.files.contains_key(file))
            .collect();
        let (volumes, first): (Vec<usize>, Vec<usize>) = all
            .into_iter()
            .partition(|&file| nzb::is_par2_volume(&nzb.files[file].name()));
        let named_pars = nzb.files.iter().any(|file| nzb::is_par2(&file.name()));
        let slots = nzb
            .files
            .iter()
            .map(|file| Slot {
                file: Mutex::new(None),
                name: Mutex::new(None),
                left: AtomicUsize::new(file.segments.len()),
            })
            .collect();
        let shared = Arc::new(Shared {
            settings: settings.clone(),
            dir,
            slots,
            queue: Mutex::new(VecDeque::new()),
            done: AtomicU64::new(0),
            failed: AtomicU64::new(state.failed),
            crc_errors: AtomicU64::new(state.crc_errors),
            connections: AtomicUsize::new(0),
            cancel,
            state: Mutex::new(state),
            nzb,
        });

        let mut phases = vec![first];
        if settings.par2 {
            phases.push(volumes);
        }
        for (phase, files) in phases.into_iter().enumerate() {
            let damaged = shared.failed.load(Ordering::Relaxed)
                + shared.crc_errors.load(Ordering::Relaxed)
                > 0;
            if files.is_empty() || (phase == 1 && !damaged) {
                continue;
            }
            if let Some(stopped) = self.fetch(&shared, &files, named_pars).await {
                return stopped;
            }
        }
        let failed = shared.failed.load(Ordering::Relaxed);
        if failed > shared.par_bytes() {
            return Outcome::Unhealthy;
        }
        Outcome::Finished {
            damaged: failed + shared.crc_errors.load(Ordering::Relaxed) > 0,
        }
    }

    /// Fetches these files of the NZB. None when all their articles were handled.
    async fn fetch(
        &self,
        shared: &Arc<Shared>,
        files: &[usize],
        named_pars: bool,
    ) -> Option<Outcome> {
        let wanted: u64 = files
            .iter()
            .map(|&file| shared.nzb.files[file].bytes())
            .sum();
        let (done_before, failed_before) = (
            shared.done.load(Ordering::Relaxed),
            shared.failed.load(Ordering::Relaxed),
        );
        let articles: VecDeque<(usize, usize)> = files
            .iter()
            .flat_map(|&file| {
                (0..shared.nzb.files[file].segments.len()).map(move |index| (file, index))
            })
            .collect();
        let workers = shared.settings.connections.min(articles.len()).max(1);
        *locked(&shared.queue) = articles;
        let mut tasks: FuturesUnordered<_> = (0..workers)
            .map(|_| tokio::spawn(worker(shared.clone())))
            .collect();

        let mut every = tokio::time::interval(Duration::from_secs(1));
        let mut last = done_before;
        let mut unhealthy = false;
        let mut problem = None;
        loop {
            tokio::select! {
                ended = tasks.next() => match ended {
                    None => break,
                    Some(Ok(Err(error))) => problem = Some(error),
                    Some(_) => {}
                },
                _ = every.tick() => {
                    let done = shared.done.load(Ordering::Relaxed);
                    let failed = shared.failed.load(Ordering::Relaxed);
                    {
                        let mut live = locked(&self.0.live);
                        live.rate = done.saturating_sub(last);
                        live.failed = failed;
                        live.remaining = wanted.saturating_sub((done - done_before) + (failed - failed_before));
                        live.connections = shared.connections.load(Ordering::Relaxed);
                    }
                    last = done;
                    // With the recovery files known by name, stop as soon as a repair can't work.
                    if named_pars && failed > shared.par_bytes() {
                        unhealthy = true;
                        shared.cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        locked(&self.0.live).failed = shared.failed.load(Ordering::Relaxed);
        if unhealthy {
            return Some(Outcome::Unhealthy);
        }
        if shared.cancel.load(Ordering::Relaxed) {
            return Some(Outcome::Interrupted);
        }
        if !locked(&shared.queue).is_empty() {
            let problem = problem.unwrap_or_else(|| "no connection could be made".into());
            return Some(Outcome::Unreachable(problem));
        }
        None
    }

    /// Repairs, unpacks and moves the next downloaded job. The server calls this every second.
    pub async fn post_tick(&self) -> laravel::Result<()> {
        let next: Option<Job> = db::table("jobs")
            .filter(col("status").eq(PROCESSING))
            .order_by(col("id").asc())
            .first()
            .await?;
        let Some(job) = next else {
            return Ok(());
        };
        let stage = |stage: &'static str| locked(&self.0.live).post = Some((job.id, stage));
        stage("Queued");
        let result = postprocess::run(&self.0.settings, &job, &stage).await;
        locked(&self.0.live).post = None;
        if !result.ok() {
            tracing::warn!(
                "{}: {}",
                job.name,
                result.message.as_deref().unwrap_or("failed")
            );
        }
        let changed = db::table("jobs")
            .filter(col("id").eq(job.id))
            .filter(col("status").eq(PROCESSING))
            .update(values! {
                status: if result.ok() { jobs::DONE } else { FAILED },
                par_status: result.par,
                unpack_status: result.unpack,
                move_status: result.moved,
                dest_dir: result.dest.as_ref().map(|dest| dest.to_string_lossy().into_owned()),
                message: result.message.clone(),
                finished_at: jobs::now(),
            })
            .await?;
        // Deleted while it was being unpacked: the result goes too.
        if changed == 0
            && let Some(dest) = result.dest
        {
            let _ = tokio::fs::remove_dir_all(dest).await;
        }
        // Not shared with others: the torrent's own copy is no longer needed.
        if job.is_torrent() && !job.seeding {
            let _ = tokio::fs::remove_dir_all(self.0.settings.torrent_dir(job.id)).await;
        }
        Ok(())
    }

    /// Removes the downloads added on the web page that are older than LINK_DAYS, and those of the
    /// guest users that are older than GUEST_HOURS, with their files.
    pub async fn expire(&self) -> laravel::Result<()> {
        self.expire_guests().await?;
        // History that a client hid (it imported the files) is forgotten after a while.
        let before = jobs::now() - crate::http::rpc::KEEP_HISTORY_DAYS * 86400;
        let hidden: Vec<Job> = db::table("jobs")
            .filter(col("hidden").eq(true))
            .filter(col("finished_at").lt(before))
            .get()
            .await?;
        for job in hidden {
            jobs::forget(&self.0.settings, &job).await?;
        }
        let days = self.0.settings.link_days;
        if days == 0 {
            return Ok(());
        }
        let before = jobs::now() - (days as i64) * 86400;
        let old: Vec<Job> = db::table("jobs")
            .filter(col("source").eq("web"))
            .filter(col("status").is_in(vec![jobs::DONE, FAILED]))
            .filter(col("finished_at").lt(before))
            .get()
            .await?;
        for job in old {
            tracing::info!("{}: removed after {days} days", job.name);
            jobs::delete(&self.0.settings, &job).await?;
        }
        Ok(())
    }
}

impl Engine {
    /// A guest's download goes GUEST_HOURS after it was added, however it was added and whether
    /// it finished or not: nothing of a guest stays behind, a download that got stuck included.
    async fn expire_guests(&self) -> laravel::Result<()> {
        let settings = &self.0.settings;
        for name in &settings.guest_users {
            let Some(hours) = settings.guest_hours_of(name) else {
                continue;
            };
            let guest: Option<jobs::User> = db::table("users")
                .filter(col("username").eq(name.clone()))
                .first()
                .await?;
            let Some(guest) = guest else {
                continue;
            };
            let before = jobs::now() - (hours as i64) * 3600;
            let stale: Vec<Job> = db::table("jobs")
                .filter(col("user_id").eq(guest.id))
                .filter(col("added_at").lt(before))
                .get()
                .await?;
            for job in stale {
                tracing::info!(
                    "{}: removed, {name} added it over {hours} hours ago",
                    job.name
                );
                jobs::delete(settings, &job).await?;
                self.interrupt(job.id);
            }
        }
        Ok(())
    }
}

/// `name` below `dir`, numbered when it is taken.
pub fn destination(settings: &Settings, job: &Job) -> PathBuf {
    free_path(&settings.category_dir(&job.category), &safe_name(&job.name))
}
