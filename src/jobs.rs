//! The downloads and their owners, as stored in the database.

use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::digest;
use laravel::db::{self, col, values};
use serde_json::Value;

use crate::settings::{Settings, safe_name};
use crate::torrents;
use crate::usenet::nzb;

/// Waiting for its turn.
pub const QUEUED: &str = "queued";
pub const PAUSED: &str = "paused";
pub const DOWNLOADING: &str = "downloading";
/// Downloaded; waiting for or in repair, unpack and move.
pub const PROCESSING: &str = "processing";
pub const DONE: &str = "done";
pub const FAILED: &str = "failed";

/// The kinds of download.
pub const NZB: &str = "nzb";
pub const TORRENT: &str = "torrent";

#[derive(db::FromRow, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
}

#[derive(db::FromRow, Clone)]
pub struct Job {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub category: String,
    pub priority: i64,
    pub status: String,
    /// "api": added by Sonarr, Radarr and the like. "web": uploaded on the web page.
    pub source: String,
    pub token: String,
    pub params: Value,
    pub total_bytes: i64,
    pub done_bytes: i64,
    pub failed_bytes: i64,
    pub files: i64,
    pub damaged: bool,
    pub par_status: String,
    pub unpack_status: String,
    pub move_status: String,
    pub delete_status: String,
    pub dest_dir: Option<String>,
    pub message: Option<String>,
    pub hidden: bool,
    pub added_at: i64,
    pub finished_at: Option<i64>,
    /// NZB or TORRENT.
    pub kind: String,
    /// The hash that names a torrent everywhere.
    pub info_hash: Option<String>,
    /// What a torrent sent to others.
    pub uploaded_bytes: i64,
    /// A finished torrent that is still shared with others.
    pub seeding: bool,
}

impl Job {
    pub fn is_torrent(&self) -> bool {
        self.kind == TORRENT
    }

    pub fn finished(&self) -> bool {
        self.status == DONE || self.status == FAILED
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64)
}

pub fn random_hex(bytes: usize) -> laravel::Result<String> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(buffer.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn key_hash(key: &str) -> String {
    digest::digest(&digest::SHA256, key.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The user an API key belongs to; with `username`, only when the key is that user's.
pub async fn user_by_key(key: &str, username: Option<&str>) -> laravel::Result<Option<User>> {
    if key.is_empty() {
        return Ok(None);
    }
    let user: Option<User> = db::table("users")
        .filter(col("key_hash").eq(key_hash(key)))
        .first()
        .await?;
    Ok(user.filter(|user| username.is_none_or(|name| name == user.username)))
}

pub async fn find(id: i64) -> laravel::Result<Option<Job>> {
    db::table("jobs").filter(col("id").eq(id)).first().await
}

pub async fn by_token(token: &str) -> laravel::Result<Option<Job>> {
    if token.len() != 48 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    db::table("jobs")
        .filter(col("token").eq(token.to_string()))
        .first()
        .await
}

/// The downloads of one user, or of everybody, oldest first.
pub async fn list(user: Option<i64>) -> laravel::Result<Vec<Job>> {
    let mut query = db::table("jobs");
    if let Some(user) = user {
        query = query.filter(col("user_id").eq(user));
    }
    query.order_by(col("id").asc()).get().await
}

pub struct New<'a> {
    pub user_id: i64,
    pub name: &'a str,
    pub category: &'a str,
    pub priority: i64,
    pub paused: bool,
    pub source: &'a str,
    pub params: Value,
}

/// What is stored of a download that was just added.
struct Entry {
    kind: &'static str,
    name: String,
    hash: Option<String>,
    bytes: u64,
    files: usize,
}

/// Checks an NZB, .torrent file or magnet link and puts it in the queue. The error text is for the
/// person who sent it.
pub async fn add(settings: &Settings, new: New<'_>, content: &[u8]) -> Result<Job, String> {
    if torrents::is_torrent(content) {
        return add_torrent(settings, new, content).await;
    }
    // Older NZB files are Latin-1 or start with a byte order mark; the ids and sizes are ASCII.
    let text = String::from_utf8_lossy(content);
    let text = text.trim_start_matches('\u{feff}');
    let parsed = nzb::parse(text)?;
    let name = new.name.trim();
    let entry = Entry {
        kind: NZB,
        name: safe_name(name.strip_suffix(".nzb").unwrap_or(name)),
        hash: None,
        bytes: parsed.bytes(),
        files: parsed.files.len(),
    };
    insert(new, entry, |id| settings.nzb_path(id), text.as_bytes()).await
}

async fn add_torrent(settings: &Settings, new: New<'_>, content: &[u8]) -> Result<Job, String> {
    if settings.torrents.is_none() {
        return Err("torrents are switched off on this server (TORRENTS)".into());
    }
    let facts = torrents::read(content)?;
    if torrents::running(new.user_id, &facts.hash)
        .await
        .map_err(server_error)?
        .is_some()
    {
        return Err("you already have this torrent in your list".into());
    }
    // The name in the torrent is better than that of the file, which is often a number.
    let name = facts.name.as_deref().unwrap_or(&facts.hash);
    let entry = Entry {
        kind: TORRENT,
        name: safe_name(name),
        hash: Some(facts.hash.clone()),
        bytes: facts.bytes,
        files: facts.files,
    };
    match &facts.magnet {
        Some(magnet) => insert(new, entry, |id| settings.magnet_path(id), magnet.as_bytes()).await,
        None => {
            let content = content.trim_ascii_start();
            insert(new, entry, |id| settings.torrent_path(id), content).await
        }
    }
}

fn server_error(error: laravel::Error) -> String {
    tracing::error!("adding a download failed: {error}");
    "server error".to_string()
}

async fn insert(
    new: New<'_>,
    entry: Entry,
    path: impl Fn(i64) -> std::path::PathBuf,
    content: &[u8],
) -> Result<Job, String> {
    let category = match new.category.trim() {
        "" => String::new(),
        category => safe_name(category),
    };
    let token = random_hex(24).map_err(server_error)?;
    // Held back until its file is there, so the downloader can't be faster.
    let id = db::table("jobs")
        .insert_get_id(
            values! {
                user_id: new.user_id,
                name: entry.name,
                category: category,
                priority: new.priority,
                status: PAUSED,
                source: new.source.to_string(),
                token: token,
                params: new.params,
                total_bytes: entry.bytes as i64,
                done_bytes: 0,
                failed_bytes: 0,
                files: entry.files as i64,
                damaged: false,
                par_status: "NONE",
                unpack_status: "NONE",
                move_status: "NONE",
                delete_status: "NONE",
                hidden: false,
                added_at: now(),
                kind: entry.kind,
                info_hash: entry.hash,
                uploaded_bytes: 0,
                seeding: false,
            },
            "id",
        )
        .await
        .map_err(server_error)?;
    let path = path(id);
    let written = async {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&path, content).await?;
        if !new.paused {
            set_status(id, QUEUED).await?;
        }
        Ok::<_, laravel::Error>(())
    };
    if let Err(error) = written.await {
        let _ = db::table("jobs").filter(col("id").eq(id)).delete().await;
        return Err(server_error(error));
    }
    find(id)
        .await
        .map_err(server_error)?
        .ok_or_else(|| "server error".to_string())
}

pub async fn set_status(id: i64, status: &'static str) -> laravel::Result<()> {
    db::table("jobs")
        .filter(col("id").eq(id))
        .update(values! { status: status })
        .await?;
    Ok(())
}

/// The NZB, .torrent file or magnet link of a download.
async fn remove_source(settings: &Settings, id: i64) {
    for path in [
        settings.nzb_path(id),
        settings.torrent_path(id),
        settings.magnet_path(id),
    ] {
        let _ = tokio::fs::remove_file(path).await;
    }
}

/// Removes a download for good: the row, its NZB and everything it downloaded.
pub async fn delete(settings: &Settings, job: &Job) -> laravel::Result<()> {
    db::table("jobs")
        .filter(col("id").eq(job.id))
        .delete()
        .await?;
    remove_files(settings, job).await;
    remove_source(settings, job.id).await;
    Ok(())
}

/// What a download left on disk: its work folder and, when it finished, the result.
pub async fn remove_files(settings: &Settings, job: &Job) {
    let _ = tokio::fs::remove_dir_all(settings.job_dir(job.id)).await;
    let _ = tokio::fs::remove_dir_all(settings.torrent_dir(job.id)).await;
    if let Some(dest) = job.dest_dir.as_deref().filter(|dest| !dest.is_empty()) {
        // Only ever a folder this server made, below the folder of finished downloads.
        let dest = std::path::Path::new(dest);
        if dest.starts_with(&settings.dest_dir) && dest != settings.dest_dir {
            let _ = tokio::fs::remove_dir_all(dest).await;
        }
    }
}

/// Removes a download from the lists but leaves its result where it is (Sonarr and Radarr tidy
/// up what they imported themselves).
pub async fn forget(settings: &Settings, job: &Job) -> laravel::Result<()> {
    db::table("jobs")
        .filter(col("id").eq(job.id))
        .delete()
        .await?;
    let _ = tokio::fs::remove_dir_all(settings.job_dir(job.id)).await;
    let _ = tokio::fs::remove_dir_all(settings.torrent_dir(job.id)).await;
    remove_source(settings, job.id).await;
    Ok(())
}

/// Puts a finished or failed download back in the queue, to be fetched again from the start.
pub async fn requeue(settings: &Settings, job: &Job) -> laravel::Result<()> {
    remove_files(settings, job).await;
    db::table("jobs")
        .filter(col("id").eq(job.id))
        .update(values! {
            status: QUEUED, done_bytes: 0, failed_bytes: 0, damaged: false, hidden: false,
            par_status: "NONE", unpack_status: "NONE", move_status: "NONE", delete_status: "NONE",
            dest_dir: None::<String>, message: None::<String>, finished_at: None::<i64>,
            uploaded_bytes: 0, seeding: false,
        })
        .await?;
    Ok(())
}

/// The files of a finished download: (path below its folder, size, full path), sorted by path.
pub fn result_files(job: &Job) -> Vec<(String, u64, std::path::PathBuf)> {
    fn walk(
        dir: &std::path::Path,
        prefix: &str,
        found: &mut Vec<(String, u64, std::path::PathBuf)>,
        depth: u8,
    ) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = format!("{prefix}{name}");
            // Links are not followed: a link in an archive must not lead out of the folder.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && depth < 16 => {
                    walk(&entry.path(), &format!("{path}/"), found, depth + 1)
                }
                Ok(kind) if kind.is_file() => {
                    let size = entry.metadata().map_or(0, |meta| meta.len());
                    found.push((path, size, entry.path()));
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    if let Some(dest) = job.dest_dir.as_deref().filter(|_| job.status == DONE) {
        walk(std::path::Path::new(dest), "", &mut found, 0);
    }
    found.sort();
    found
}
