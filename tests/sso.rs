//! Single sign-on against a faked provider.

mod support;

use app::sso::safe_next;
use base64::Engine as _;
use laravel::Application;
use laravel::db::{self, col};
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::{seed, temp_dir};

const IDP: &str = "https://idp.test/app";

fn application() -> Application {
    configured(false)
}

/// The same, with local login switched on.
fn with_local_login() -> Application {
    configured(true)
}

fn configured(local: bool) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite".to_string()),
            ("DATABASE_URL", "sqlite::memory:".to_string()),
            ("DATA_DIR", temp_dir().to_string_lossy().into_owned()),
            (
                "NZBFORGEGET_OIDC_ISSUER",
                "https://idp.test/app/".to_string(),
            ),
            ("NZBFORGEGET_OIDC_CLIENT_ID", "nzbforgeget".to_string()),
            ("NZBFORGEGET_OIDC_CLIENT_SECRET", "secret".to_string()),
            ("NZBFORGEGET_PUBLIC_URL", "https://get.test".to_string()),
            ("NZBFORGEGET_OIDC_ADMIN_GROUPS", "admins".to_string()),
            (
                "NZBFORGEGET_LOCAL_LOGIN",
                if local { "1" } else { "" }.to_string(),
            ),
        ])
        .with_config(|config, _| {
            let mut memory = laravel::config::database::ConnectionConfig::new("sqlite::memory:");
            memory.max_connections = 1;
            memory.idle_timeout = None;
            memory.max_lifetime = None;
            config.database.default = "memory".into();
            config.database.add_connection("memory", memory);
        })
        .create()
}

/// An unsigned token: the signature is not looked at, the token comes from the provider itself.
fn id_token(claims: &Value) -> String {
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("x.{payload}.y")
}

/// The cookie `name=value` of a reply.
fn cookie(response: &TestResponse, name: &str) -> String {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok()?.split(';').next())
        .find(|c| c.starts_with(name))
        .unwrap()
        .to_string()
}

/// Starts a login and finishes it as `name`: the status of the callback and the session cookie.
async fn sign_in(app: &Application, name: &str, groups: &[&str]) -> (u16, Option<String>) {
    let discovery = client::fake().with(
        "idp.test/app/.well-known/*",
        json!({
            "issuer": "https://idp.test/app/",
            "authorization_endpoint": format!("{IDP}/authorize"),
            "token_endpoint": format!("{IDP}/token"),
        }),
    );
    let login = app.get("/auth/login?next=/").await;
    let location = login.header("location").unwrap().to_string();
    assert!(location.starts_with("https://idp.test/app/authorize?"));
    assert!(location.contains("code_challenge_method=S256"));
    let query = |name: &str| {
        location
            .split(['?', '&'])
            .find_map(|p| p.strip_prefix(name)?.strip_prefix('='))
            .unwrap()
            .to_string()
    };
    let (state, nonce) = (query("state"), query("nonce"));
    let pending = cookie(&login, "nzbforgeget_login");

    // Another state, or a browser that did not start the login.
    app.get("/auth/callback?state=other&code=c")
        .header("cookie", &pending)
        .await
        .assert_status(403);
    app.get(format!("/auth/callback?state={state}&code=c"))
        .await
        .assert_status(403);

    drop(discovery);
    let _http = client::fake()
        .with(
            "idp.test/app/.well-known/*",
            json!({ "issuer": IDP, "token_endpoint": format!("{IDP}/token") }),
        )
        .with(
            "idp.test/app/token",
            json!({ "id_token": id_token(&json!({
                "iss": IDP, "aud": "nzbforgeget", "exp": 4_000_000_000u64, "nonce": nonce,
                "preferred_username": name, "groups": groups,
            })) }),
        );
    let done = app
        .get(format!("/auth/callback?state={state}&code=c"))
        .header("cookie", &pending)
        .await;
    let status = done.status().as_u16();
    let session = (status < 400).then(|| cookie(&done, "nzbforgeget_session"));
    (status, session)
}

#[test]
fn only_paths_on_this_site_are_followed() {
    for bad in ["//evil.example", "/\\evil", "https://evil", "/a\r\nb", ""] {
        assert_eq!(safe_next(bad), "/", "{bad:?}");
    }
    assert_eq!(safe_next("/?page=admin"), "/?page=admin");
}

#[laravel::test(app = application)]
async fn a_signed_in_browser_uses_the_page_and_a_key_does_not(
    app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let info: Value = app.get("/web/sso").await.assert_ok().json();
    assert_eq!(info, json!({ "enabled": true, "local": false }));

    // With single sign-on on, an API key is no way into the web page...
    app.get("/web/me")
        .header("x-api-key", "admin-key")
        .await
        .assert_status(401);
    // ...and still is one for Sonarr and Radarr.
    app.post("/jsonrpc")
        .header("authorization", support::basic("sonarr"))
        .json(json!({ "method": "version", "params": [], "id": 1 }))
        .await
        .assert_ok()
        .assert_see("21.1");

    let (status, session) = sign_in(&app, "sam", &["admins"]).await;
    assert!(status < 400, "{status}");
    let session = session.unwrap();

    // The cookie alone is what another site could send along; the page adds a header.
    app.get("/web/me")
        .header("cookie", &session)
        .await
        .assert_status(403);
    let me: Value = app
        .get("/web/me")
        .header("cookie", &session)
        .header("x-requested-with", "nzbforgeget")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        (&me["username"], &me["is_admin"]),
        (&json!("sam"), &json!(true))
    );
    app.get("/web/admin")
        .header("cookie", &session)
        .header("x-requested-with", "nzbforgeget")
        .await
        .assert_ok();
    let users = db::table("users").filter(col("username").eq("sam"));
    assert_eq!(users.count().await?, 1);

    app.get("/auth/logout").header("cookie", &session).await;
    app.get("/web/me")
        .header("cookie", &session)
        .header("x-requested-with", "nzbforgeget")
        .await
        .assert_status(401);
    Ok(())
}

#[laravel::test(app = application)]
async fn a_login_never_becomes_a_user_with_an_api_key(app: Application) -> laravel::Result<()> {
    seed().await?;
    // `admin` and `sonarr` exist with a key: an account of that name at the provider is refused.
    for name in ["admin", "sonarr"] {
        let (status, session) = sign_in(&app, name, &["admins"]).await;
        assert_eq!((status, session), (403, None), "{name}");
    }
    // Someone outside the admin group is a plain user, and loses admin when the group is taken away.
    let (_, session) = sign_in(&app, "kim", &["admins"]).await;
    let (_, later) = sign_in(&app, "kim", &["users"]).await;
    for (cookie, status) in [(session.unwrap(), 403), (later.unwrap(), 403)] {
        app.get("/web/admin")
            .header("cookie", &cookie)
            .header("x-requested-with", "nzbforgeget")
            .await
            .assert_status(status);
    }
    Ok(())
}

#[laravel::test(app = with_local_login)]
async fn local_login_lets_a_key_in_next_to_single_sign_on(app: Application) -> laravel::Result<()> {
    seed().await?;
    let info: Value = app.get("/web/sso").await.assert_ok().json();
    assert_eq!(info, json!({ "enabled": true, "local": true }));
    let me: Value = app
        .get("/web/me")
        .header("x-api-key", "jan-key")
        .await
        .assert_ok()
        .json();
    assert_eq!(me["username"], json!("jan"));
    app.get("/web/me")
        .header("x-api-key", "wrong")
        .await
        .assert_status(401);
    // Single sign-on still works beside it.
    let (_, session) = sign_in(&app, "sam", &[]).await;
    app.get("/web/me")
        .header("cookie", session.unwrap())
        .header("x-requested-with", "nzbforgeget")
        .await
        .assert_ok();
    Ok(())
}
