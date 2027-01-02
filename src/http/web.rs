//! The JSON API of the web page (`/web/...`).

use laravel::db::{self, col, values};
use laravel::http::{IntoResponse, Request, Response, StatusCode};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::engine::{Engine, Live};
use crate::jobs::{self, DONE, DOWNLOADING, FAILED, Job, PAUSED, PROCESSING, QUEUED, User};
use crate::proxy::Proxy;
use crate::sso::{self, Sso};
use crate::torrents;

/// An error as the web page reads it: a status and `{"detail": "..."}`.
pub struct Fail(pub StatusCode, pub String);

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "detail": self.1 }))).into_response()
    }
}

impl From<laravel::Error> for Fail {
    fn from(error: laravel::Error) -> Self {
        tracing::error!("web request failed: {error}");
        Fail(StatusCode::INTERNAL_SERVER_ERROR, "Server error".into())
    }
}

pub type Reply = Result<Json<Value>, Fail>;

pub fn fail<T>(status: StatusCode, detail: impl Into<String>) -> Result<T, Fail> {
    Err(Fail(status, detail.into()))
}

/// The user of this request: of the X-Api-Key header or, with single sign-on on, of the browser's
/// session. With single sign-on on, API keys are a way into the web page only when local login is
/// switched on; they always stay what Sonarr and Radarr use on `/jsonrpc`.
async fn user(request: &Request) -> Result<User, Fail> {
    let config = laravel::config();
    let sso = config.section::<Sso>();
    let key = request.header("x-api-key").unwrap_or_default();
    if !sso.enabled() || (sso.local_login() && !key.is_empty()) {
        return match jobs::user_by_key(key, None).await? {
            Some(user) => Ok(user),
            None => fail(StatusCode::UNAUTHORIZED, "Invalid API key"),
        };
    }
    let Some(session) = sso::session(sso, request).await? else {
        return fail(StatusCode::UNAUTHORIZED, "Not signed in");
    };
    // A session cookie travels with requests other sites make; this header does not.
    if request.header("x-requested-with") != Some("nzbforgeget") {
        return fail(StatusCode::FORBIDDEN, "Not a request from the web page");
    }
    let found: Option<User> = db::table("users")
        .filter(col("username").eq(session.user))
        .first()
        .await?;
    match found {
        Some(user) if sso::is_sso_user(user.id).await? => Ok(user),
        _ => fail(
            StatusCode::UNAUTHORIZED,
            "This account has no user here any more",
        ),
    }
}

/// A download of this user; an admin may touch everybody's.
async fn own(user: &User, id: i64) -> Result<Job, Fail> {
    match jobs::find(id).await? {
        Some(job) if job.user_id == user.id || user.is_admin => Ok(job),
        _ => fail(StatusCode::NOT_FOUND, "No such download"),
    }
}

/// A download as the web page shows it.
pub fn view(job: &Job, live: &Live) -> Value {
    let fetching = live.job == Some(job.id);
    let total = job.total_bytes.max(0) as u64;
    let torrent = live.torrents.get(&job.id);
    let remaining = if fetching {
        live.remaining
    } else if let Some(torrent) = torrent.filter(|_| !job.finished()) {
        torrent.remaining
    } else if [QUEUED, PAUSED, DOWNLOADING].contains(&job.status.as_str()) {
        (job.total_bytes - job.done_bytes - job.failed_bytes).max(0) as u64
    } else {
        0
    };
    let state = match (job.status.as_str(), live.post) {
        (PROCESSING, Some((id, stage))) if id == job.id => stage,
        (PROCESSING, _) => "Queued for unpacking",
        (DOWNLOADING, _) if fetching => "Downloading",
        (DOWNLOADING, _) if torrent.is_some() => torrent.map_or("", |torrent| torrent.state),
        (DOWNLOADING | QUEUED, _) => "Queued",
        (PAUSED, _) => "Paused",
        (FAILED, _) => "Failed",
        (DONE, _) if job.seeding => "Done, seeding",
        _ => "Done",
    };
    json!({
        "id": job.id, "name": job.name, "category": job.category, "status": job.status, "state": state,
        "total": total, "remaining": remaining.min(total), "failed": job.failed_bytes,
        "rate": if fetching { live.rate } else { torrent.map_or(0, |torrent| torrent.rate) },
        "kind": job.kind, "seeding": job.seeding,
        "peers": torrent.map_or(0, |torrent| torrent.peers),
        "up_rate": torrent.map_or(0, |torrent| torrent.up_rate),
        "uploaded": torrent.map_or(job.uploaded_bytes.max(0) as u64, |torrent| torrent.uploaded),
        "message": job.message, "source": job.source, "added": job.added_at, "finished": job.finished_at,
        "link": format!("/d/{}", job.token),
    })
}

fn files(job: &Job) -> Vec<Value> {
    jobs::result_files(job)
        .into_iter()
        .enumerate()
        .map(|(index, (path, size, _))| json!({ "index": index, "path": path, "size": size }))
        .collect()
}

pub async fn me(engine: Inject<Engine>, request: Request) -> Reply {
    let user = user(&request).await?;
    let settings = engine.settings();
    Ok(Json(json!({
        "username": user.username, "is_admin": user.is_admin, "categories": settings.categories,
        "link_days": settings.link_days, "server": settings.server.is_some(),
        "torrents": settings.torrents.is_some(),
        "guest_hours": settings.guest_hours_of(&user.username),
    })))
}

#[laravel::query]
struct ListParams {
    all: Option<String>,
}

pub async fn list(engine: Inject<Engine>, request: Request) -> Reply {
    let user = user(&request).await?;
    let params: ListParams = request.query().await?;
    let everybody = user.is_admin && params.all.as_deref() == Some("1");
    let live = engine.live();
    let jobs = jobs::list((!everybody).then_some(user.id)).await?;
    let rows: Vec<Value> = jobs.iter().rev().map(|job| view(job, &live)).collect();
    Ok(Json(json!({
        "jobs": rows,
        "status": {
            "paused": engine.paused(), "rate": live.total_rate(), "up_rate": live.up_rate(),
            "connections": live.connections,
            "free": engine.free_space(), "uptime": engine.uptime(),
        },
    })))
}

/// The admin page: what the downloader is doing, every user and everybody's downloads.
pub async fn admin(engine: Inject<Engine>, request: Request) -> Reply {
    if !user(&request).await?.is_admin {
        return fail(StatusCode::FORBIDDEN, "Admin only");
    }
    let live = engine.live();
    let users: Vec<User> = db::table("users")
        .order_by(col("username").asc())
        .get()
        .await?;
    let all = jobs::list(None).await?;
    let owner = |id: i64| {
        users
            .iter()
            .find(|user| user.id == id)
            .map(|user| user.username.clone())
    };
    let rows: Vec<Value> = all
        .iter()
        .rev()
        .map(|job| {
            let mut shown = view(job, &live);
            // A user that was removed leaves their downloads behind.
            shown["owner"] = owner(job.user_id).into();
            shown
        })
        .collect();
    let count = |states: &[&str]| {
        all.iter()
            .filter(|job| states.contains(&job.status.as_str()))
            .count()
    };
    let people: Vec<Value> = users
        .iter()
        .map(|user| {
            let theirs = all.iter().filter(|job| job.user_id == user.id);
            json!({
                "username": user.username, "is_admin": user.is_admin,
                "downloads": theirs.clone().count(),
                "active": theirs.clone().filter(|job| !job.finished()).count(),
                "bytes": theirs.map(|job| job.total_bytes.max(0)).sum::<i64>(),
            })
        })
        .collect();
    let settings = engine.settings();
    let running = |status: &str| {
        all.iter()
            .filter(|job| job.status == status && live.torrents.contains_key(&job.id))
            .count()
    };
    let fetched = running(DOWNLOADING);
    let proxy = match &settings.torrents {
        Some(options) => torrents::proxy(options).await?.map(|address| {
            let (shown, problem) = match Proxy::parse(&address) {
                Ok(proxy) => (Some(proxy.shown()), engine.proxy_problem()),
                Err(problem) => (None, Some(problem)),
            };
            json!({ "address": shown, "env": options.proxy.is_some(), "problem": problem })
        }),
        None => None,
    };
    let torrents = settings.torrents.as_ref().map(|options| {
        json!({
            "fetching": fetched, "seeding": running(DONE), "port": options.port, "proxy": proxy,
            "peers": live.torrents.values().map(|torrent| torrent.peers).sum::<usize>(),
        })
    });
    Ok(Json(json!({
        "jobs": rows,
        "users": people,
        "status": {
            "paused": engine.paused(), "server": settings.server.as_ref().map(|server| server.host.clone()),
            "rate": live.total_rate(), "up_rate": live.up_rate(), "torrents": torrents,
            "connections": live.connections, "max_connections": settings.connections,
            "free": engine.free_space(), "uptime": engine.uptime(),
            "fetching": live.job, "processing": live.post.map(|(id, _)| id),
            "waiting": count(&[QUEUED, DOWNLOADING])
                .saturating_sub(usize::from(live.job.is_some()) + fetched),
            "paused_jobs": count(&[PAUSED]), "unpacking": count(&[PROCESSING]),
            "done": count(&[jobs::DONE]), "failed": count(&[FAILED]),
        },
    })))
}

#[laravel::query]
struct UploadParams {
    name: Option<String>,
    category: Option<String>,
}

/// The body is the NZB file, the .torrent file or the magnet link itself; its name and category are in the address.
pub async fn upload(engine: Inject<Engine>, request: Request) -> Result<Response, Fail> {
    let user = user(&request).await?;
    let params: UploadParams = request.query().await?;
    let category = params.category.unwrap_or_default();
    if !category.is_empty() && !engine.settings().categories.contains(&category) {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, "No such category");
    }
    let Some(content) = request.content().filter(|content| !content.is_empty()) else {
        return fail(
            StatusCode::BAD_REQUEST,
            "Send the NZB file, torrent file or magnet link as the body of the request",
        );
    };
    let new = jobs::New {
        user_id: user.id,
        name: params
            .name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or("download"),
        category: &category,
        priority: 0,
        paused: false,
        source: "web",
        params: json!([]),
    };
    let what = if torrents::is_torrent(content) {
        "torrent"
    } else {
        "NZB"
    };
    match jobs::add(engine.settings(), new, content).await {
        Ok(job) => Ok((StatusCode::CREATED, Json(view(&job, &engine.live()))).into_response()),
        Err(problem) => fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("This {what} can't be used: {problem}"),
        ),
    }
}

pub async fn show(engine: Inject<Engine>, Params(id): Params<i64>, request: Request) -> Reply {
    let user = user(&request).await?;
    let job = own(&user, id).await?;
    let mut shown = view(&job, &engine.live());
    shown["files"] = files(&job).into();
    Ok(Json(shown))
}

pub async fn act(
    engine: Inject<Engine>,
    Params((id, action)): Params<(i64, String)>,
    request: Request,
) -> Reply {
    let user = user(&request).await?;
    let job = own(&user, id).await?;
    let waiting = [QUEUED, DOWNLOADING].contains(&job.status.as_str());
    match action.as_str() {
        "pause" if waiting => {
            jobs::set_status(id, PAUSED).await?;
            engine.interrupt(id);
        }
        "resume" if job.status == PAUSED => jobs::set_status(id, QUEUED).await?,
        "retry" if job.finished() => jobs::requeue(engine.settings(), &job).await?,
        "unseed" if job.seeding => {
            db::table("jobs")
                .filter(col("id").eq(id))
                .update(values! { seeding: false })
                .await?;
        }
        "pause" | "resume" | "retry" | "unseed" => {
            return fail(StatusCode::CONFLICT, "Not possible right now");
        }
        _ => return fail(StatusCode::NOT_FOUND, "No such action"),
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete(engine: Inject<Engine>, Params(id): Params<i64>, request: Request) -> Reply {
    let user = user(&request).await?;
    let job = own(&user, id).await?;
    jobs::delete(engine.settings(), &job).await?;
    engine.interrupt(id);
    Ok(Json(json!({ "ok": true })))
}

/// Stop or start all downloading (admins).
pub async fn pause_all(
    engine: Inject<Engine>,
    Params(action): Params<String>,
    request: Request,
) -> Reply {
    if !user(&request).await?.is_admin {
        return fail(StatusCode::FORBIDDEN, "Admin only");
    }
    match action.as_str() {
        "pause" => engine.set_paused(true),
        "resume" => engine.set_paused(false),
        _ => return fail(StatusCode::NOT_FOUND, "No such action"),
    }
    Ok(Json(json!({ "paused": engine.paused() })))
}

/// Sets the HTTP proxy of the torrent client (admins): the body is its address, nothing removes it.
pub async fn torrent_proxy(engine: Inject<Engine>, request: Request) -> Reply {
    if !user(&request).await?.is_admin {
        return fail(StatusCode::FORBIDDEN, "Admin only");
    }
    let Some(options) = &engine.settings().torrents else {
        return fail(
            StatusCode::CONFLICT,
            "Torrents are switched off on this server (TORRENTS)",
        );
    };
    if options.proxy.is_some() {
        return fail(
            StatusCode::CONFLICT,
            "The proxy is set in the environment (TORRENT_PROXY): change it there",
        );
    }
    let address = request.content().map(|body| String::from_utf8_lossy(body));
    let address = address.as_deref().unwrap_or_default().trim();
    if address.len() > 1024 {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, "That address is too long");
    }
    if !address.is_empty()
        && let Err(problem) = Proxy::parse(address)
    {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("This proxy can't be used: {problem}"),
        );
    }
    torrents::set_proxy(address).await?;
    Ok(Json(json!({ "ok": true })))
}

/// What a download link shows: the state of the download and, once it is done, its files.
pub async fn share(engine: Inject<Engine>, Params(token): Params<String>) -> Reply {
    let Some(job) = jobs::by_token(&token).await? else {
        return fail(StatusCode::NOT_FOUND, "This link does not exist (any more)");
    };
    let mut shown = view(&job, &engine.live());
    shown["files"] = files(&job).into();
    for private in [
        "id", "source", "category", "kind", "seeding", "peers", "up_rate", "uploaded",
    ] {
        shown.as_object_mut().map(|fields| fields.remove(private));
    }
    Ok(Json(shown))
}
