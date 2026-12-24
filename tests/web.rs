//! The web page and its JSON API.

mod support;

use laravel::Application;
use laravel::testing::prelude::*;
use serde_json::Value;
use support::{Posted, application, content, post, seed};

/// How many downloads a user is shown.
async fn list(app: &Application, key: &str, query: &str) -> usize {
    let reply: Value = app
        .get(format!("/web/jobs{query}"))
        .header("x-api-key", key)
        .await
        .assert_ok()
        .json();
    reply["jobs"].as_array().unwrap().len()
}

#[laravel::test(app = application)]
async fn the_page_is_served_with_browser_protection(app: Application) -> laravel::Result<()> {
    for path in ["/", "/d/0123456789abcdef0123456789abcdef0123456789abcdef"] {
        app.get(path)
            .await
            .assert_ok()
            .assert_see("data-page")
            .assert_header("x-frame-options", "DENY")
            .assert_header("x-content-type-options", "nosniff");
    }
    app.get("/healthz").await.assert_ok().assert_see("ok");
    Ok(())
}

#[laravel::test(app = application)]
async fn an_upload_becomes_a_personal_download(app: Application) -> laravel::Result<()> {
    seed().await?;
    app.get("/web/me").await.assert_status(401);
    app.get("/web/me")
        .header("x-api-key", "wrong")
        .await
        .assert_status(401);
    let me: Value = app
        .get("/web/me")
        .header("x-api-key", "jan-key")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        (me["username"].as_str(), me["is_admin"].as_bool()),
        (Some("jan"), Some(false))
    );
    assert_eq!(me["categories"][0], "Movies");

    let data = content(5000);
    let (nzb, _) = post(&[Posted {
        name: "holiday.mkv",
        data: &data,
        article: 2000,
    }]);
    app.post("/web/jobs?name=Holiday.nzb")
        .body(nzb.clone())
        .await
        .assert_status(401);
    let upload = |query: &'static str, body: String| {
        app.post(format!("/web/jobs?{query}"))
            .header("x-api-key", "jan-key")
            .header("content-type", "application/x-nzb")
            .body(body)
    };
    upload("name=x", "this is not an nzb".into())
        .await
        .assert_status(422)
        .assert_see("can't be used");
    upload("name=x", String::new()).await.assert_status(400);
    upload("name=x&category=Nope", nzb.clone())
        .await
        .assert_status(422);
    let created: Value = upload("name=Holiday.nzb&category=Movies", nzb)
        .await
        .assert_status(201)
        .json();
    assert_eq!(
        (created["name"].as_str(), created["state"].as_str()),
        (Some("Holiday"), Some("Queued"))
    );
    assert_eq!(created["remaining"], created["total"]);
    let link = created["link"].as_str().unwrap();
    assert!(link.starts_with("/d/") && link.len() == 3 + 48);
    let id = created["id"].as_i64().unwrap();

    // Only its owner and admins see it.
    assert_eq!(list(&app, "jan-key", "").await, 1);
    assert_eq!(list(&app, "sonarr-key", "?all=1").await, 0);
    assert_eq!(list(&app, "admin-key", "").await, 0);
    assert_eq!(list(&app, "admin-key", "?all=1").await, 1);

    let act = |key: &'static str, action: &'static str| {
        app.post(format!("/web/jobs/{id}/{action}"))
            .header("x-api-key", key)
    };
    act("sonarr-key", "pause").await.assert_status(404);
    act("jan-key", "pause").await.assert_ok();
    act("jan-key", "pause").await.assert_status(409);
    act("jan-key", "retry").await.assert_status(409);
    act("jan-key", "resume").await.assert_ok();
    act("jan-key", "explode").await.assert_status(404);

    // The link works without signing in and shows no files yet.
    let shared: Value = app
        .get(format!("/web/share/{}", &link[3..]))
        .await
        .assert_ok()
        .json();
    assert_eq!(
        (
            shared["state"].as_str(),
            shared["files"].as_array().map(Vec::len)
        ),
        (Some("Queued"), Some(0))
    );
    app.get(format!("{link}/file/0")).await.assert_status(404);
    app.get(format!("{link}/all.tar")).await.assert_status(404);

    // The admin page shows everybody's downloads with their owner, and the users.
    app.get("/web/admin")
        .header("x-api-key", "jan-key")
        .await
        .assert_status(403);
    let admin: Value = app
        .get("/web/admin")
        .header("x-api-key", "admin-key")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        (
            admin["jobs"][0]["owner"].as_str(),
            admin["jobs"][0]["name"].as_str()
        ),
        (Some("jan"), Some("Holiday"))
    );
    assert_eq!(
        (
            admin["status"]["waiting"].as_u64(),
            admin["status"]["done"].as_u64()
        ),
        (Some(1), Some(0))
    );
    let jan = admin["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["username"] == "jan")
        .unwrap();
    assert_eq!(
        (
            jan["downloads"].as_u64(),
            jan["active"].as_u64(),
            jan["is_admin"].as_bool()
        ),
        (Some(1), Some(1), Some(false))
    );

    app.post("/web/downloading/pause")
        .header("x-api-key", "jan-key")
        .await
        .assert_status(403);
    app.post("/web/downloading/pause")
        .header("x-api-key", "admin-key")
        .await
        .assert_ok();
    app.delete(format!("/web/jobs/{id}"))
        .header("x-api-key", "admin-key")
        .await
        .assert_ok();
    assert_eq!(list(&app, "jan-key", "").await, 0);
    Ok(())
}
