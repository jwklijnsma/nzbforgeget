use laravel::http::middleware::LimitBody;
use laravel::inertia;
use laravel::prelude::*;

use crate::http::{rpc, share, transmission, web};
use crate::settings::env_or;
use crate::sso;

/// The web page: one Inertia page, everything else happens in Preact. A download link opens it too.
pub fn pages(route: &mut Router) {
    route.get("/", async || inertia::render("App", ()));
    route.get("/d/{token}", async || inertia::render("App", ()));
}

/// No session, cookies or CSRF: the clients authenticate with their API key.
pub fn routes(route: &mut Router) {
    route.get("/healthz", async || "ok");
    // An NZB of a large post is tens of megabytes, and a third more as base64 in JSON-RPC.
    let megabytes: usize = env_or("MAX_NZB_MB", 64).clamp(1, 1024);

    // The NZBGet API for Sonarr, Radarr and the like.
    let limit = LimitBody::megabytes(megabytes * 3 / 2 + 1);
    route.post("/jsonrpc", rpc::basic).middleware(limit);
    route
        .post("/{credentials}/jsonrpc", rpc::in_path)
        .middleware(limit);

    // The Transmission API, for the torrents of Sonarr, Radarr and the like.
    route
        .post("/transmission/rpc", transmission::rpc)
        .middleware(limit);
    route.get("/transmission/rpc", transmission::rpc);

    // The JSON API of the web page.
    route.get("/web/me", web::me);
    route.get("/web/jobs", web::list);
    route
        .post("/web/jobs", web::upload)
        .middleware(LimitBody::megabytes(megabytes));
    route.get("/web/jobs/{id}", web::show);
    route.post("/web/jobs/{id}/{action}", web::act);
    route.delete("/web/jobs/{id}", web::delete);
    route.get("/web/admin", web::admin);
    route.post("/web/downloading/{action}", web::pause_all);
    route.post("/web/torrents/proxy", web::torrent_proxy);

    // Single sign-on (optional).
    route.get("/web/sso", sso::info);
    route.get("/auth/login", sso::login);
    route.get("/auth/callback", sso::callback);
    route.get("/auth/logout", sso::logout);

    // Download links.
    route.get("/web/share/{token}", web::share);
    route.get("/d/{token}/file/{index}", share::file);
    route.get("/d/{token}/all.tar", share::all);
}
