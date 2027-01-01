use std::sync::{Arc, OnceLock};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, Source};
use laravel::foundation::ApplicationBuilder;
use laravel::inertia;
use laravel::prelude::*;

use crate::engine::Engine;
use crate::http::headers::security_headers;
use crate::settings::{Settings, setting};

pub fn configure() -> ApplicationBuilder {
    // The settings are read where the configuration is, and handed to the downloader.
    let settings = Arc::new(OnceLock::new());
    let read = settings.clone();
    Application::configure()
        .with_routing(|routing, _| {
            routing.web(crate::routes::pages);
            routing.routes(crate::routes::routes);
        })
        .with_config(move |config, env| {
            let get = |name: &str| env.get::<String>(name);
            database(config);
            // Set by Laravel already when it is in the environment; this adds the low-memory value.
            if let Some(most) = setting(&get, "DB_MAX_CONNECTIONS").and_then(|n| n.parse().ok()) {
                let name = config.database.default.clone();
                if let Some(connection) = config.database.connections.get_mut(&name) {
                    connection.max_connections = most;
                }
            }
            let _ = read.set(Settings::read(&get));
        })
        .with_services(move |app| {
            let settings = settings.get().cloned().unwrap_or_else(Settings::from_env);
            app.instance(Engine::new(settings));
        })
        .with_middleware(|middleware, _| {
            middleware.append(security_headers);
            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
            });
            // A reverse proxy on the same machine tells the address people use.
            let proxies =
                std::env::var("FORWARDED_ALLOW_IPS").unwrap_or_else(|_| "127.0.0.1,::1".into());
            if let Err(error) = middleware.try_trust_proxies(trusted_hosts(&proxies)) {
                tracing::warn!("trusting no proxies: {error}");
            }
            // Without this, production answers only the host in APP_URL, while Sonarr may use a
            // name or an address. NZBFORGEGET_TRUSTED_HOSTS lists the others.
            let hosts =
                trusted_hosts(&std::env::var("NZBFORGEGET_TRUSTED_HOSTS").unwrap_or_default());
            if !hosts.is_empty() {
                middleware.trust_hosts(hosts);
            } else if std::env::var_os("APP_URL").is_none() {
                // With no address configured at all, every name the server is reached by is fine.
                middleware.trust_hosts(["*"]);
            }
        })
        // The downloader runs inside the web server: fetching, and repair and unpack next to it.
        .with_ticks(|ticks, _| {
            ticks
                .every(1.second(), async |engine: Inject<Engine>| {
                    engine.tick().await
                })
                .name("download")
                .immediately()
                .when(|host| host.is_server());
            ticks
                .every(1.second(), async |engine: Inject<Engine>| {
                    engine.post_tick().await
                })
                .name("postprocess")
                .immediately()
                .when(|host| host.is_server());
            ticks
                .every(1.second(), async |engine: Inject<Engine>| {
                    engine.torrent_tick().await
                })
                .name("torrents")
                .immediately()
                .when(|host| host.is_server());
            ticks
                .every(1.hour(), async |engine: Inject<Engine>| {
                    engine.expire().await
                })
                .name("expire")
                .immediately()
                .when(|host| host.is_server());
        })
}

/// The SQLite settings.
fn database(config: &mut laravel::config::Config) {
    let name = config.database.default.clone();
    let Some(connection) = config.database.connections.get_mut(&name) else {
        return;
    };
    let Source::Url(url) = &mut connection.source else {
        return;
    };
    if !url.starts_with("sqlite:") {
        return;
    }
    *url = sqlite_url(url);
    // The downloader and the web requests share the file.
    for sql in ["PRAGMA busy_timeout=30000", "PRAGMA synchronous=NORMAL"] {
        *connection =
            std::mem::replace(connection, ConnectionConfig::new("sqlite::memory:")).initialize(sql);
    }
}

/// `sqlite:///file` is relative to the working directory, and a file that does not exist yet is
/// created.
pub fn sqlite_url(url: &str) -> String {
    if url.contains(":memory:") || url.contains('?') {
        return url.to_string();
    }
    let path = url.trim_start_matches("sqlite:");
    let path = path.strip_prefix("///").unwrap_or(path);
    format!("sqlite:{path}?mode=rwc")
}

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {}

/// The entries of a comma separated list of host names and addresses.
pub fn trusted_hosts(list: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(str::to_string)
        .collect()
}
