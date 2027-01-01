//! The NZBGet API (JSON-RPC), as far as Sonarr, Radarr, Lidarr, Prowlarr and the like use it:
//! `POST /jsonrpc` with the user name and API key as HTTP basic auth, or `POST /<name>:<key>/jsonrpc`.

use base64::Engine as _;
use std::time::Duration;

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use laravel::db::{self, col, values};
use laravel::http::client;
use laravel::http::{IntoResponse, Request, Response, StatusCode};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::engine::{Engine, Live};
use crate::jobs::{self, DONE, DOWNLOADING, Job, PAUSED, PROCESSING, QUEUED, User};
use crate::torrents;

/// The NZBGet version clients are told: new enough for every call they make.
const VERSION: &str = "21.1";
/// Hidden history is forgotten after this many days.
pub const KEEP_HISTORY_DAYS: i64 = 30;

/// 1000 when nothing is missing, 0 when everything is.
fn health(job: &Job) -> u64 {
    let missing = job.failed_bytes.max(0) as u64 * 1000;
    1000 - missing
        .checked_div(job.total_bytes.max(0) as u64)
        .unwrap_or(0)
        .min(1000)
}

/// A size the way NZBGet gives it: the low and high half of 64 bits, and megabytes.
fn size(item: &mut Value, name: &str, bytes: u64) {
    item[format!("{name}Lo")] = (bytes & 0xffff_ffff).into();
    item[format!("{name}Hi")] = (bytes >> 32).into();
    item[format!("{name}MB")] = (bytes >> 20).into();
}

fn remaining(job: &Job, live: &Live) -> u64 {
    if live.job == Some(job.id) {
        live.remaining
    } else if job.status == PROCESSING {
        0
    } else {
        (job.total_bytes - job.done_bytes - job.failed_bytes).max(0) as u64
    }
}

/// `[{"Name": ..., "Value": ...}]`, whatever shape the client sent the parameters in.
fn parameters(given: &Value) -> Value {
    let pair = |name: &str, value: &Value| {
        let value = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_string);
        json!({ "Name": name, "Value": value })
    };
    let mut list = Vec::new();
    match given {
        // Sonarr and Radarr: ["drone", "<id>"], names and values in turn.
        Value::Array(items) if items.iter().all(Value::is_string) => {
            for chunk in items.chunks(2) {
                if let [name, value] = chunk {
                    list.push(pair(name.as_str().unwrap_or_default(), value));
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter().filter_map(Value::as_object) {
                match (item.get("Name").and_then(Value::as_str), item.get("Value")) {
                    (Some(name), Some(value)) => list.push(pair(name, value)),
                    _ => list.extend(item.iter().map(|(name, value)| pair(name, value))),
                }
            }
        }
        Value::Object(item) => list.extend(item.iter().map(|(name, value)| pair(name, value))),
        _ => {}
    }
    list.truncate(32);
    Value::Array(list)
}

fn queue_item(job: &Job, live: &Live) -> Value {
    let fetching = live.job == Some(job.id);
    let left = remaining(job, live);
    let status = match (job.status.as_str(), live.post) {
        (PAUSED, _) => "PAUSED",
        (PROCESSING, Some((id, stage))) if id == job.id => match stage {
            "Repairing" => "REPAIRING",
            "Verifying" => "VERIFYING_SOURCES",
            "Unpacking" => "UNPACKING",
            "Moving" => "MOVING",
            _ => "PP_QUEUED",
        },
        (PROCESSING, _) => "PP_QUEUED",
        _ if fetching => "DOWNLOADING",
        _ => "QUEUED",
    };
    let total = job.total_bytes.max(0) as u64;
    let mut item = json!({
        "NZBID": job.id, "FirstID": job.id, "LastID": job.id,
        "NZBName": job.name, "NZBNicename": job.name, "NZBFilename": format!("{}.nzb", job.name),
        "Kind": "NZB", "URL": "", "DestDir": "", "FinalDir": "", "Category": job.category,
        "FileCount": job.files, "RemainingFileCount": if left > 0 { job.files } else { 0 },
        "RemainingParCount": 0,
        "MinPriority": job.priority, "MaxPriority": job.priority,
        "ActiveDownloads": if fetching { live.connections.max(1) } else { 0 },
        "Status": status, "Health": health(job), "CriticalHealth": 0,
        "DupeKey": "", "DupeScore": 0, "DupeMode": "SCORE",
        "MinPostTime": job.added_at, "MaxPostTime": job.added_at,
        "PostInfoText": if job.status == PROCESSING { status } else { "NONE" },
        "PostStageProgress": 0, "PostStageTimeSec": 0, "PostTotalTimeSec": 0,
        "Parameters": job.params, "ScriptStatuses": [], "ServerStats": [],
    });
    size(&mut item, "FileSize", total);
    size(&mut item, "RemainingSize", left.min(total));
    size(
        &mut item,
        "PausedSize",
        if job.status == PAUSED {
            left.min(total)
        } else {
            0
        },
    );
    size(&mut item, "DownloadedSize", total.saturating_sub(left));
    item
}

fn history_item(job: &Job) -> Value {
    let hard = |status: &str| status == "FAILURE" || status == "PASSWORD";
    let status = if job.status == DONE {
        if job.unpack_status == "SUCCESS" {
            "SUCCESS/UNPACK"
        } else {
            "SUCCESS/ALL"
        }
    } else if job.delete_status != "NONE" {
        if job.delete_status == "HEALTH" {
            "FAILURE/HEALTH"
        } else {
            "FAILURE/BAD"
        }
    } else if hard(&job.par_status) {
        "FAILURE/PAR"
    } else if hard(&job.unpack_status) {
        "FAILURE/UNPACK"
    } else {
        "FAILURE/MOVE"
    };
    let total = job.total_bytes.max(0) as u64;
    let mut item = json!({
        "NZBID": job.id, "ID": job.id, "Kind": "NZB",
        "Name": job.name, "NZBName": job.name, "NZBNicename": job.name,
        "NZBFilename": format!("{}.nzb", job.name), "URL": "",
        "Category": job.category, "DestDir": job.dest_dir.clone().unwrap_or_default(), "FinalDir": "",
        "ParStatus": job.par_status, "UnpackStatus": job.unpack_status, "MoveStatus": job.move_status,
        "ScriptStatus": "NONE", "DeleteStatus": job.delete_status, "MarkStatus": "NONE", "UrlStatus": "NONE",
        "Status": status, "HistoryTime": job.finished_at.unwrap_or(job.added_at),
        "FileCount": job.files, "RemainingFileCount": 0,
        "Health": health(job),
        "CriticalHealth": 0, "DupeKey": "", "DupeScore": 0, "DupeMode": "SCORE",
        "Parameters": job.params, "ScriptStatuses": [], "ServerStats": [],
        "Log": job.message.iter().map(|text| json!({ "Kind": "ERROR", "Text": text })).collect::<Vec<_>>(),
    });
    size(&mut item, "FileSize", total);
    size(&mut item, "DownloadedSize", job.done_bytes.max(0) as u64);
    item
}

fn status(engine: &Engine, queue: &[Job]) -> Value {
    let live = engine.live();
    let left: u64 = queue.iter().map(|job| remaining(job, &live)).sum();
    let mut status = json!({
        "DownloadRate": live.rate, "AverageDownloadRate": live.rate, "DownloadLimit": 0,
        "ThreadCount": live.connections, "PostJobCount": queue.iter().filter(|job| job.status == PROCESSING).count(),
        "UrlCount": 0, "UpTimeSec": engine.uptime(), "DownloadTimeSec": 0,
        "ServerPaused": engine.paused(), "DownloadPaused": engine.paused(), "Download2Paused": false,
        "ServerStandBy": live.job.is_none(), "PostPaused": false, "ScanPaused": false, "QuotaReached": false,
        "ServerTime": jobs::now(), "ResumeTime": 0, "FeedActive": false, "QueueScriptCount": 0, "NewsServers": [],
    });
    size(&mut status, "RemainingSize", left);
    size(&mut status, "ForcedSize", 0);
    size(&mut status, "DownloadedSize", 0);
    size(&mut status, "ArticleCache", 0);
    size(&mut status, "FreeDiskSpace", engine.free_space());
    status
}

/// The settings clients read: where downloads end up and which categories there are.
fn config(engine: &Engine) -> Value {
    let settings = engine.settings();
    let path = |path: std::path::PathBuf| path.to_string_lossy().into_owned();
    let yes = |on: bool| if on { "yes" } else { "no" };
    let mut options = vec![
        ("MainDir".to_string(), path(settings.data_dir.clone())),
        ("DestDir".into(), path(settings.dest_dir.clone())),
        ("InterDir".into(), path(settings.inter_dir())),
        ("NzbDir".into(), path(settings.data_dir.join("nzb"))),
        ("KeepHistory".into(), KEEP_HISTORY_DAYS.to_string()),
        ("ParCheck".into(), "auto".into()),
        ("Unpack".into(), yes(settings.unpack).into()),
        ("AppendCategoryDir".into(), "yes".into()),
    ];
    for (index, category) in settings.categories.iter().enumerate() {
        let n = index + 1;
        options.push((format!("Category{n}.Name"), category.clone()));
        options.push((
            format!("Category{n}.DestDir"),
            path(settings.category_dir(category)),
        ));
        options.push((format!("Category{n}.Unpack"), yes(settings.unpack).into()));
        options.push((format!("Category{n}.Aliases"), String::new()));
    }
    options
        .into_iter()
        .map(|(name, value)| json!({ "Name": name, "Value": value }))
        .collect()
}

/// The NZB file of an `append`: base64 as Sonarr and Radarr send it, the file as it is, or an
/// address to fetch it from (Prowlarr with *Redirect* on, and NZBGet's own web page, send that).
async fn content_bytes(engine: &Engine, content: &str) -> Result<Vec<u8>, String> {
    let content = content.trim();
    if content.starts_with("http://") || content.starts_with("https://") {
        return fetch(engine, content).await;
    }
    if content.starts_with('<') {
        return Ok(content.as_bytes().to_vec());
    }
    let compact: String = content
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '=')
        .collect();
    STANDARD_NO_PAD.decode(compact).map_err(|_| {
        format!(
            "the content ({} characters) is not base64, an NZB file or an address",
            content.len()
        )
    })
}

/// The NZB or .torrent file at an address a client gave.
pub async fn fetch(engine: &Engine, address: &str) -> Result<Vec<u8>, String> {
    if !engine.settings().fetch_urls {
        return Err("the content is an address and FETCH_URLS is off".into());
    }
    let limit = engine.settings().max_nzb;
    // The address holds the indexer's API key: it is never logged.
    let response = client::get(address)
        .total_timeout(Duration::from_secs(60))
        .await
        .map_err(|_| "the file could not be fetched from the address given".to_string())?;
    if !response.successful() {
        return Err(format!(
            "the address of the file answered HTTP {}",
            response.status().as_u16()
        ));
    }
    if response.bytes().len() > limit {
        return Err("the file at the address given is too large".into());
    }
    Ok(response.bytes().to_vec())
}

/// `append`: a new download. The id of the download, or a number below 1 when it is refused.
async fn append(engine: &Engine, user: &User, params: &[Value]) -> laravel::Result<Value> {
    let text = |at: usize| params.get(at).and_then(Value::as_str).unwrap_or_default();
    let number = |at: usize| params.get(at).and_then(Value::as_i64).unwrap_or(0);
    // Before NZBGet 13 the content came last: (name, category, priority, add to top, content).
    let old = params.len() <= 5;
    let (content, category, priority) = if old {
        (text(4), text(1), number(2))
    } else {
        (text(1), text(2), number(3))
    };
    let paused = !old && params.get(5).and_then(Value::as_bool).unwrap_or(false);
    let nzb = match content_bytes(engine, content).await {
        Ok(nzb) => nzb,
        Err(problem) => {
            tracing::warn!("append refused: {problem}");
            return Ok(json!(-1));
        }
    };
    if torrents::is_torrent(&nzb) {
        tracing::warn!("append refused: torrents go through /transmission/rpc");
        return Ok(json!(-1));
    }
    let new = jobs::New {
        user_id: user.id,
        name: text(0),
        category,
        priority: priority.clamp(-100, 900),
        paused,
        source: "api",
        params: params.get(9).map_or_else(|| json!([]), parameters),
    };
    match jobs::add(engine.settings(), new, &nzb).await {
        Ok(job) => Ok(json!(job.id)),
        Err(problem) => {
            tracing::warn!("append refused: {problem}");
            Ok(json!(-1))
        }
    }
}

/// `editqueue`: (command, [offset,] text, id or ids). True when a download was changed.
async fn edit(engine: &Engine, user: &User, params: &[Value]) -> laravel::Result<Value> {
    let command = params.first().and_then(Value::as_str).unwrap_or_default();
    let text = params
        .iter()
        .skip(1)
        .find_map(Value::as_str)
        .unwrap_or_default();
    let ids: Vec<i64> = match params.last() {
        Some(Value::Array(ids)) => ids.iter().filter_map(Value::as_i64).collect(),
        Some(id) if params.len() > 1 => id.as_i64().into_iter().collect(),
        _ => Vec::new(),
    };
    let settings = engine.settings();
    let mut changed = false;
    for id in ids {
        let Some(job) = jobs::find(id)
            .await?
            .filter(|job| !job.is_torrent() && (job.user_id == user.id || user.is_admin))
        else {
            continue;
        };
        let row = || db::table("jobs").filter(col("id").eq(id));
        let waiting = [QUEUED, DOWNLOADING].contains(&job.status.as_str());
        let done = match command {
            "GroupPause" if waiting => {
                jobs::set_status(id, PAUSED).await?;
                engine.interrupt(id);
                true
            }
            "GroupResume" if job.status == PAUSED => {
                jobs::set_status(id, QUEUED).await?;
                true
            }
            "GroupDelete" | "GroupFinalDelete" | "GroupDupeDelete" | "GroupParkDelete"
                if !job.finished() =>
            {
                jobs::delete(settings, &job).await?;
                engine.interrupt(id);
                true
            }
            "GroupSetCategory" | "GroupApplyCategory" if !job.finished() => {
                let category = if text.is_empty() {
                    String::new()
                } else {
                    crate::settings::safe_name(text)
                };
                row().update(values! { category: category }).await? > 0
            }
            "GroupSetPriority" if !job.finished() => {
                let priority = text.trim().parse::<i64>().unwrap_or(0).clamp(-100, 900);
                row().update(values! { priority: priority }).await? > 0
            }
            "GroupSetName" if !job.finished() && !text.trim().is_empty() => {
                row()
                    .update(values! { name: crate::settings::safe_name(text) })
                    .await?
                    > 0
            }
            "GroupSetParameter" | "HistorySetParameter" => {
                let Some((name, value)) = text.split_once('=') else {
                    continue;
                };
                let mut list: Vec<Value> = job.params.as_array().cloned().unwrap_or_default();
                list.retain(|item| item["Name"] != name);
                list.push(json!({ "Name": name, "Value": value }));
                list.truncate(32);
                row().update(values! { params: Value::Array(list) }).await? > 0
            }
            // Out of sight, the files stay: the client that asked has imported or will remove them.
            "HistoryDelete" if job.finished() => row().update(values! { hidden: true }).await? > 0,
            "HistoryFinalDelete" if job.finished() => {
                jobs::forget(settings, &job).await?;
                true
            }
            "HistoryReturn" | "HistoryRedownload" | "HistoryRetryFailed" if job.finished() => {
                jobs::requeue(settings, &job).await?;
                true
            }
            _ => false,
        };
        changed |= done;
    }
    Ok(json!(changed))
}

async fn call(
    engine: &Engine,
    user: &User,
    method: &str,
    params: &[Value],
) -> laravel::Result<Option<Value>> {
    // Torrents have an API of their own (transmission.rs).
    let mine = || async {
        let mut list = jobs::list((!user.is_admin).then_some(user.id)).await?;
        list.retain(|job| !job.is_torrent());
        Ok::<_, laravel::Error>(list)
    };
    Ok(Some(match method {
        "version" => json!(VERSION),
        "config" | "loadconfig" => config(engine),
        "status" => {
            let queue: Vec<Job> = mine()
                .await?
                .into_iter()
                .filter(|job| !job.finished())
                .collect();
            status(engine, &queue)
        }
        "listgroups" => {
            let live = engine.live();
            let queue = mine().await?;
            queue
                .iter()
                .filter(|job| !job.finished())
                .map(|job| queue_item(job, &live))
                .collect()
        }
        "history" => {
            let hidden = params.first().and_then(Value::as_bool).unwrap_or(false);
            let history = mine().await?;
            history
                .iter()
                .rev()
                .filter(|job| job.finished() && (hidden || !job.hidden))
                .map(history_item)
                .collect()
        }
        "append" => append(engine, user, params).await?,
        "editqueue" => edit(engine, user, params).await?,
        "pausedownload" | "resumedownload" => {
            if user.is_admin {
                engine.set_paused(method == "pausedownload");
            }
            json!(user.is_admin)
        }
        // Asked for by some clients; there is nothing to do or to tell.
        "pausepost" | "resumepost" | "pausescan" | "resumescan" | "scan" | "writelog"
        | "resetservervolume" => {
            json!(true)
        }
        "rate" | "scheduleresume" => json!(false),
        "log" | "listfiles" | "postqueue" | "urlqueue" | "servervolumes" | "loadlog"
        | "configtemplates" => json!([]),
        _ => return Ok(None),
    }))
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [("www-authenticate", "Basic realm=\"nzbforgeget\"")],
        "Unauthorized",
    )
        .into_response()
}

/// The user of `name:key`.
async fn login(credentials: &str) -> laravel::Result<Option<User>> {
    let Some((name, key)) = credentials.split_once(':') else {
        return Ok(None);
    };
    jobs::user_by_key(key, Some(name)).await
}

async fn answer(
    engine: &Engine,
    user: Option<User>,
    request: &Request,
) -> laravel::Result<Response> {
    let Some(user) = user else {
        return Ok(unauthorized());
    };
    let Some(call_json) = request
        .content()
        .and_then(|body| serde_json::from_slice::<Value>(body).ok())
    else {
        return Ok((StatusCode::BAD_REQUEST, "Not a JSON-RPC request").into_response());
    };
    let method = call_json["method"].as_str().unwrap_or_default();
    let empty = Vec::new();
    let params = call_json["params"].as_array().unwrap_or(&empty);
    let mut reply = match call(engine, &user, method, params).await? {
        Some(result) => json!({ "version": "1.1", "result": result }),
        None => json!({
            "version": "1.1",
            "error": { "name": "JSONRPCError", "code": 1, "message": format!("Invalid procedure: {method}") },
        }),
    };
    if !call_json["id"].is_null() {
        reply["id"] = call_json["id"].clone();
    }
    Ok(Json(reply).into_response())
}

/// The user of a request with HTTP basic auth.
pub async fn basic_user(request: &Request) -> laravel::Result<Option<User>> {
    let header = request.header("authorization").unwrap_or_default();
    let encoded = header
        .strip_prefix("Basic ")
        .or_else(|| header.strip_prefix("basic "));
    let credentials = encoded
        .and_then(|encoded| STANDARD.decode(encoded.trim()).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok());
    match credentials {
        Some(credentials) => login(&credentials).await,
        None => Ok(None),
    }
}

/// `POST /jsonrpc` with HTTP basic auth.
pub async fn basic(engine: Inject<Engine>, request: Request) -> laravel::Result<Response> {
    let user = basic_user(&request).await?;
    answer(&engine, user, &request).await
}

/// `POST /<name>:<key>/jsonrpc`, as NZBGet also allows.
pub async fn in_path(
    engine: Inject<Engine>,
    Params(credentials): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let user = login(&credentials).await?;
    answer(&engine, user, &request).await
}
