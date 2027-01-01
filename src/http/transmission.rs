//! The Transmission API, as far as Sonarr, Radarr, Lidarr, Prowlarr and the like use it for
//! torrents: `POST /transmission/rpc` with the user name and API key as HTTP basic auth.

use std::path::{Component, Path};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::db::{self, col, values};
use laravel::http::{IntoResponse, Request, Response, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value, json};

use super::rpc::{basic_user, fetch};
use crate::engine::{Engine, Live};
use crate::jobs::{self, DONE, DOWNLOADING, FAILED, Job, PAUSED, PROCESSING, QUEUED, User};
use crate::settings::safe_name;
use crate::torrents;

/// The Transmission version clients are told, and its API version.
const VERSION: &str = "3.00 (bb6b5a062e)";
const RPC_VERSION: u32 = 16;
const SESSION_HEADER: &str = "x-transmission-session-id";

// The states of a torrent, as Transmission numbers them.
const STOPPED: u8 = 0;
const CHECKING: u8 = 2;
const DOWNLOAD_WAIT: u8 = 3;
const DOWNLOAD: u8 = 4;
const SEED: u8 = 6;

/// Everything a client may ask about a torrent.
fn torrent(engine: &Engine, job: &Job, live: &Live) -> Value {
    let now = live.torrents.get(&job.id);
    let total = job.total_bytes.max(0) as u64;
    let left = match (job.status.as_str(), now) {
        (DONE | PROCESSING, _) => 0,
        (_, Some(now)) => now.remaining.min(total),
        _ => total.saturating_sub(job.done_bytes.max(0) as u64),
    };
    let status = match job.status.as_str() {
        DONE if job.seeding => SEED,
        QUEUED => DOWNLOAD_WAIT,
        DOWNLOADING if now.is_some_and(|now| now.state == "Checking files") => CHECKING,
        // Being unpacked and moved counts as downloading: its files are not there yet.
        DOWNLOADING | PROCESSING => DOWNLOAD,
        _ => STOPPED,
    };
    // A client finds the files at downloadDir/name, and the name may have got a number.
    let dest = job.dest_dir.as_deref().map(Path::new);
    let name = dest
        .and_then(|dest| dest.file_name()?.to_str())
        .unwrap_or(&job.name);
    let dir = dest
        .and_then(Path::parent)
        .map_or_else(
            || engine.settings().category_dir(&job.category),
            Path::to_path_buf,
        )
        .to_string_lossy()
        .into_owned();
    let uploaded = now.map_or(job.uploaded_bytes.max(0) as u64, |now| now.uploaded);
    let rate = now.map_or(0, |now| now.rate);
    let (ratio, minutes) = (&job.params["ratio"], &job.params["minutes"]);
    let own_limits = !ratio.is_null() || !minutes.is_null();
    let since = |from: Option<i64>| from.map_or(0, |from| (jobs::now() - from).max(0));
    let done = job.status == DONE;
    // Clients remove a torrent once it is stopped and its limits are reached. Here it only stops
    // when they are, so a stopped one always shows a limit that is.
    let (ratio_mode, ratio_limit) = match ratio.as_f64() {
        _ if done && !job.seeding => (1, 0.0),
        Some(ratio) => (1, ratio),
        None if own_limits => (2, 0.0),
        None => (0, 0.0),
    };
    let error = (job.status == FAILED).then(|| job.message.as_deref().unwrap_or("Failed"));
    let mut item = json!({
        "id": job.id, "hashString": job.info_hash, "name": name, "downloadDir": dir,
        "status": status, "isFinished": done && !job.seeding, "isStalled": false,
        "eta": match left.checked_div(rate) { Some(seconds) if left > 0 => seconds as i64, _ => -1 },
        "error": if error.is_some() { 3 } else { 0 }, "errorString": error.unwrap_or_default(),
        "totalSize": total, "sizeWhenDone": total, "leftUntilDone": left,
        "haveValid": total - left, "haveUnchecked": 0, "downloadedEver": total - left,
        "percentDone": if total == 0 { 0.0 } else { (total - left) as f64 / total as f64 },
        "metadataPercentComplete": if total == 0 { 0 } else { 1 },
        "uploadedEver": uploaded,
        "uploadRatio": if total == left { -1.0 } else { uploaded as f64 / (total - left) as f64 },
        "rateDownload": rate, "rateUpload": now.map_or(0, |now| now.up_rate),
        "peersConnected": now.map_or(0, |now| now.peers),
        "addedDate": job.added_at, "doneDate": job.finished_at.unwrap_or(0),
        "secondsDownloading": job.finished_at.unwrap_or_else(jobs::now) - job.added_at,
        "secondsSeeding": if done { since(job.finished_at) } else { 0 },
        "seedRatioMode": ratio_mode, "seedRatioLimit": ratio_limit,
        "seedIdleMode": if minutes.is_null() { 0 } else { 1 },
        "seedIdleLimit": minutes.as_i64().unwrap_or(0),
        "fileCount": job.files, "file-count": job.files,
        "labels": if job.category.is_empty() { json!([]) } else { json!([job.category]) },
        "queuePosition": 0, "bandwidthPriority": 0,
    });
    if left == 0 && total > 0 {
        item["percentDone"] = json!(1.0);
    }
    item
}

fn session(engine: &Engine) -> Value {
    let settings = engine.settings();
    let options = settings.torrents.as_ref();
    json!({
        "version": VERSION, "rpc-version": RPC_VERSION, "rpc-version-minimum": 14,
        "download-dir": settings.dest_dir.to_string_lossy(),
        "incomplete-dir": settings.torrents_dir().to_string_lossy(), "incomplete-dir-enabled": true,
        "download-dir-free-space": engine.free_space(),
        "peer-port": options.map_or(0, |options| options.port),
        "dht-enabled": options.is_some_and(|options| options.dht),
        "download-queue-enabled": true, "download-queue-size": options.map_or(0, |options| options.active),
        "seedRatioLimited": options.is_some_and(|options| options.seed_ratio > 0.0),
        "seedRatioLimit": options.map_or(0.0, |options| options.seed_ratio),
        "idle-seeding-limit-enabled": false, "idle-seeding-limit": 0,
    })
}

/// The category a client means with a download folder: the folder below DEST_DIR.
fn category(engine: &Engine, dir: &str) -> Result<String, String> {
    if dir.trim().is_empty() {
        return Ok(String::new());
    }
    let dest = &engine.settings().dest_dir;
    let below = Path::new(dir.trim()).strip_prefix(dest).ok();
    let parts: Option<Vec<&str>> = below.and_then(|below| {
        below
            .components()
            .map(|part| match part {
                Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect()
    });
    match parts.as_deref() {
        Some([]) => Ok(String::new()),
        Some([name]) if safe_name(name) == *name => Ok(name.to_string()),
        _ => Err(format!(
            "the download folder must be {0} or a folder directly in it",
            dest.display()
        )),
    }
}

async fn add(engine: &Engine, user: &User, given: &Value) -> Result<Value, String> {
    let text = |name: &str| given[name].as_str().unwrap_or_default().trim();
    let category = category(engine, text("download-dir"))?;
    let content = if !text("metainfo").is_empty() {
        let compact: String = text("metainfo").split_whitespace().collect();
        STANDARD
            .decode(compact)
            .map_err(|_| "metainfo is not base64")?
    } else if ["http://", "https://"]
        .iter()
        .any(|start| text("filename").starts_with(start))
    {
        fetch(engine, text("filename")).await?
    } else {
        text("filename").as_bytes().to_vec()
    };
    if !torrents::is_torrent(&content) {
        return Err("this is not a torrent file or magnet link".into());
    }
    let short = |job: &Job| json!({ "id": job.id, "hashString": job.info_hash, "name": job.name });
    let facts = torrents::read(&content)?;
    let running = torrents::running(user.id, &facts.hash)
        .await
        .map_err(|_| "server error")?;
    if let Some(job) = running {
        return Ok(json!({ "torrent-duplicate": short(&job) }));
    }
    let new = jobs::New {
        user_id: user.id,
        name: "",
        category: &category,
        priority: 0,
        paused: given["paused"].as_bool().unwrap_or(false),
        source: "api",
        params: json!({}),
    };
    let job = jobs::add(engine.settings(), new, &content).await?;
    Ok(json!({ "torrent-added": short(&job) }))
}

/// The torrents a call is about: by number, by hash, or all of them when none are named.
async fn chosen(user: &User, ids: &Value) -> laravel::Result<Vec<Job>> {
    let mut list = jobs::list((!user.is_admin).then_some(user.id)).await?;
    list.retain(Job::is_torrent);
    let named = |job: &Job, id: &Value| match id {
        Value::Number(id) => id.as_i64() == Some(job.id),
        Value::String(hash) => job
            .info_hash
            .as_ref()
            .is_some_and(|own| own.eq_ignore_ascii_case(hash)),
        _ => false,
    };
    match ids {
        Value::Null => {}
        Value::String(text) if text == "recently-active" => {}
        Value::Array(ids) => list.retain(|job| ids.iter().any(|id| named(job, id))),
        id => list.retain(|job| named(job, id)),
    }
    Ok(list)
}

/// What a client asks a torrent to seed: a ratio, a time, or both.
fn limits(job: &Job, given: &Value) -> Value {
    let mut params = job.params.as_object().cloned().unwrap_or_default();
    let mut set = |name: &str, mode: &Value, limit: &Value| {
        if mode.as_i64().is_some_and(|mode| mode != 1) {
            params.remove(name);
        } else if limit.as_f64().is_some_and(|limit| limit >= 0.0) {
            params.insert(name.into(), limit.clone());
        }
    };
    set("ratio", &given["seedRatioMode"], &given["seedRatioLimit"]);
    set("minutes", &given["seedIdleMode"], &given["seedIdleLimit"]);
    Value::Object(params)
}

async fn call(
    engine: &Engine,
    user: &User,
    method: &str,
    given: &Value,
) -> laravel::Result<Result<Value, String>> {
    let settings = engine.settings();
    let row = |id: i64| db::table("jobs").filter(col("id").eq(id));
    match method {
        "session-get" => return Ok(Ok(session(engine))),
        "torrent-add" => return Ok(add(engine, user, given).await),
        "torrent-get" => {
            let live = engine.live();
            let fields = given["fields"].as_array();
            let list: Vec<Value> = chosen(user, &given["ids"])
                .await?
                .iter()
                .map(|job| {
                    let all = torrent(engine, job, &live);
                    let Some(fields) = fields else {
                        return all;
                    };
                    let asked = fields.iter().filter_map(Value::as_str);
                    asked
                        .filter_map(|name| Some((name.to_string(), all.get(name)?.clone())))
                        .collect::<Map<_, _>>()
                        .into()
                })
                .collect();
            return Ok(Ok(json!({ "torrents": list })));
        }
        "session-stats" => {
            let (live, list) = (engine.live(), chosen(user, &Value::Null).await?);
            let paused = list.iter().filter(|job| job.status == PAUSED).count();
            let active = list
                .iter()
                .filter(|job| live.torrents.contains_key(&job.id));
            return Ok(Ok(json!({
                "torrentCount": list.len(), "pausedTorrentCount": paused,
                "activeTorrentCount": active.count(),
                "downloadSpeed": live.torrents.values().map(|one| one.rate).sum::<u64>(),
                "uploadSpeed": live.up_rate(),
            })));
        }
        "torrent-start" | "torrent-start-now" | "torrent-stop" | "torrent-set"
        | "torrent-remove" => {}
        // Asked for by some clients; the order of the queue is that in which torrents were added.
        "queue-move-top" | "queue-move-up" | "queue-move-down" | "queue-move-bottom"
        | "torrent-reannounce" | "torrent-verify" => return Ok(Ok(json!({}))),
        _ => return Ok(Err("method name not recognized".into())),
    }
    // Changing everything at once is never what a client of ours means.
    if given["ids"].is_null() {
        return Ok(Err("name the torrents (ids)".into()));
    }
    for job in chosen(user, &given["ids"]).await? {
        match method {
            "torrent-start" | "torrent-start-now" if job.status == PAUSED => {
                jobs::set_status(job.id, QUEUED).await?;
            }
            "torrent-stop" if [QUEUED, DOWNLOADING].contains(&job.status.as_str()) => {
                jobs::set_status(job.id, PAUSED).await?;
            }
            "torrent-stop" if job.seeding => {
                row(job.id).update(values! { seeding: false }).await?;
            }
            "torrent-set" => {
                let params = limits(&job, given);
                row(job.id).update(values! { params: params }).await?;
            }
            "torrent-remove" => {
                let data = given["delete-local-data"].as_bool().unwrap_or(false);
                if data || !job.finished() {
                    jobs::delete(settings, &job).await?;
                } else {
                    jobs::forget(settings, &job).await?;
                }
            }
            _ => {}
        }
    }
    Ok(Ok(json!({})))
}

/// `/transmission/rpc`.
pub async fn rpc(engine: Inject<Engine>, request: Request) -> laravel::Result<Response> {
    let Some(user) = basic_user(&request).await? else {
        return Ok((
            StatusCode::UNAUTHORIZED,
            [("www-authenticate", "Basic realm=\"nzbforgeget\"")],
            "Unauthorized",
        )
            .into_response());
    };
    // A browser that remembers the login also sends it with requests other sites make; this header
    // it does not. Clients learn its value from this answer and try again.
    let session = engine.session_id();
    if request.header(SESSION_HEADER) != Some(session) {
        return Ok((
            StatusCode::CONFLICT,
            [(SESSION_HEADER, session.to_string())],
            "409: Conflict (X-Transmission-Session-Id)",
        )
            .into_response());
    }
    if engine.settings().torrents.is_none() {
        return Ok(Json(
            json!({ "result": "torrents are switched off (TORRENTS)", "arguments": {} }),
        )
        .into_response());
    }
    let Some(given) = request
        .content()
        .and_then(|body| serde_json::from_slice::<Value>(body).ok())
    else {
        return Ok((StatusCode::BAD_REQUEST, "Not a Transmission request").into_response());
    };
    let method = given["method"].as_str().unwrap_or_default();
    let mut reply = match call(&engine, &user, method, &given["arguments"]).await? {
        Ok(arguments) => json!({ "result": "success", "arguments": arguments }),
        Err(problem) => {
            tracing::warn!("{method} refused: {problem}");
            json!({ "result": problem, "arguments": {} })
        }
    };
    if !given["tag"].is_null() {
        reply["tag"] = given["tag"].clone();
    }
    Ok(Json(reply).into_response())
}
