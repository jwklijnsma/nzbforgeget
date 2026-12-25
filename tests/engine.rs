//! Whole downloads against a small news server: fetch, finish, serve through the link.

mod support;

use std::collections::HashMap;

use app::engine::Engine;
use app::jobs::{self, Job, New};
use app::settings::Settings;
use laravel::Application;
use laravel::db::{self, col, values};
use laravel::testing::prelude::*;
use md5::{Digest, Md5};
use serde_json::{Value, json};
use support::{Posted, application, basic, content, news_server, post, seed};

/// A downloader of its own that talks to the test news server, in the application's folder.
async fn engine(port: u16, extra: &[(&str, &str)]) -> Engine {
    let served = laravel::resolve::<Engine>().await.unwrap();
    let dir = served.settings().data_dir.to_string_lossy().into_owned();
    let port = port.to_string();
    let mut vars: HashMap<&str, &str> = HashMap::from([
        ("DATA_DIR", dir.as_str()),
        ("NNTP_HOST", "127.0.0.1"),
        ("NNTP_PORT", port.as_str()),
        ("NNTP_SSL", "0"),
        ("NNTP_USER", "me"),
        ("NNTP_PASS", "secret"),
        ("NNTP_CONNECTIONS", "4"),
        ("NNTP_RETRIES", "1"),
        ("NNTP_CONNECT_TIMEOUT", "2"),
    ]);
    vars.extend(extra.iter().copied());
    Engine::new(Settings::read(&|name| {
        vars.get(name).map(|value| value.to_string())
    }))
}

async fn add(engine: &Engine, name: &str, category: &str, nzb: &str) -> Job {
    let new = New {
        user_id: 2,
        name,
        category,
        priority: 0,
        paused: false,
        source: "web",
        params: json!([]),
    };
    jobs::add(engine.settings(), new, nzb.as_bytes())
        .await
        .unwrap()
}

async fn job(id: i64) -> Job {
    jobs::find(id).await.unwrap().unwrap()
}

#[laravel::test(app = application)]
async fn a_download_is_fetched_and_served_by_its_link(app: Application) -> laravel::Result<()> {
    seed().await?;
    let (movie, nfo) = (content(300_000), b"about this movie".to_vec());
    let (nzb, mut articles) = post(&[
        Posted {
            name: "movie.mkv",
            data: &movie,
            article: 70_000,
        },
        Posted {
            name: "movie.nfo",
            data: &nfo,
            article: 70_000,
        },
        Posted {
            name: "movie.vol00+01.par2",
            data: &content(5000),
            article: 70_000,
        },
    ]);
    // Nothing is damaged, so the recovery volume is never asked for.
    articles.remove("movie.vol00+01.par2.1@test");
    let engine = engine(news_server(articles).await, &[]).await;
    let added = add(&engine, "My.Movie.2024.nzb", "Movies", &nzb).await;
    assert_eq!(added.name, "My.Movie.2024");

    // Paused downloads wait.
    jobs::set_status(added.id, jobs::PAUSED).await?;
    engine.tick().await?;
    assert_eq!(job(added.id).await.status, "paused");
    jobs::set_status(added.id, jobs::QUEUED).await?;

    engine.tick().await?;
    let fetched = job(added.id).await;
    assert_eq!(
        (
            fetched.status.as_str(),
            fetched.damaged,
            fetched.failed_bytes
        ),
        ("processing", false, 0)
    );
    engine.post_tick().await?;
    let done = job(added.id).await;
    assert_eq!(done.status, "done", "{:?}", done.message);
    assert_eq!(
        (done.par_status.as_str(), done.move_status.as_str()),
        ("NONE", "SUCCESS")
    );
    let dest = std::path::PathBuf::from(done.dest_dir.clone().unwrap());
    assert_eq!(
        dest,
        engine.settings().dest_dir.join("Movies/My.Movie.2024")
    );
    assert_eq!(std::fs::read(dest.join("movie.mkv"))?, movie);
    assert_eq!(std::fs::read(dest.join("movie.nfo"))?, nfo);
    assert_eq!(std::fs::read_dir(&dest)?.count(), 2);
    assert!(!engine.settings().job_dir(added.id).exists());

    // The link shows the files to anyone who has it, and nothing without the right token.
    let shared: Value = app
        .get(format!("/web/share/{}", done.token))
        .await
        .assert_ok()
        .json();
    assert_eq!(shared["state"], "Done");
    assert_eq!(
        shared["files"],
        json!([
            { "index": 0, "path": "movie.mkv", "size": 300_000 },
            { "index": 1, "path": "movie.nfo", "size": 16 },
        ])
    );
    assert!(shared.get("id").is_none());
    let file = app.get(format!("/d/{}/file/0", done.token)).await;
    file.assert_ok()
        .assert_header_contains("content-disposition", "movie.mkv");
    assert_eq!(file.bytes().as_ref(), movie.as_slice());
    app.get(format!("/d/{}/file/2", done.token))
        .await
        .assert_status(404);
    app.get(format!("/d/{}/file/0", "0".repeat(48)))
        .await
        .assert_status(404);
    app.get(format!("/web/share/{}", "0".repeat(48)))
        .await
        .assert_status(404);

    let archive = app.get(format!("/d/{}/all.tar", done.token)).await;
    archive
        .assert_ok()
        .assert_header_contains("content-disposition", "My.Movie.2024.tar");
    let tar = archive.bytes();
    assert_eq!(tar.len(), 512 + 300_000 + 32 + 512 + 512 + 1024);
    assert!(tar.starts_with(b"My.Movie.2024/movie.mkv\0"));
    assert_eq!(&tar[512..512 + 300_000], movie.as_slice());

    // Its owner sees it on the web page; removing it removes the files.
    let mine: Value = app
        .get("/web/jobs")
        .header("x-api-key", "jan-key")
        .await
        .assert_ok()
        .json();
    assert_eq!(mine["jobs"][0]["link"], format!("/d/{}", done.token));
    app.get(format!("/web/jobs/{}", done.id))
        .header("x-api-key", "sonarr-key")
        .await
        .assert_status(404);
    app.delete(format!("/web/jobs/{}", done.id))
        .header("x-api-key", "jan-key")
        .await
        .assert_ok();
    assert!(!dest.exists());
    app.get(format!("/web/share/{}", done.token))
        .await
        .assert_status(404);
    Ok(())
}

/// One par2 packet, as far as the downloader reads it: the checksum of the packet is left empty.
fn par2_packet(kind: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let mut packet = b"PAR2\0PKT".to_vec();
    packet.extend((64 + body.len() as u64).to_le_bytes());
    packet.extend([0; 16]);
    packet.extend([7; 16]);
    packet.extend(kind);
    packet.extend(body);
    packet
}

/// The par2 packet that describes a file: its checksums, its length and its real name.
fn par2_description(name: &str, data: &[u8]) -> Vec<u8> {
    let mut body = vec![1; 16];
    body.extend(Md5::digest(data));
    body.extend(Md5::digest(&data[..data.len().min(16 * 1024)]));
    body.extend((data.len() as u64).to_le_bytes());
    body.extend(name.as_bytes());
    body.resize(body.len().next_multiple_of(4), 0);
    par2_packet(b"PAR 2.0\0FileDesc", &body)
}

#[laravel::test(app = application)]
async fn files_posted_under_scrambled_names_get_their_real_names(
    _app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let movie = content(300_000);
    // Not in the par2 set, but the first bytes say it is a Matroska file.
    let mut extra = vec![0x1A, 0x45, 0xDF, 0xA3];
    extra.extend(content(40_000));
    let index = par2_description("Some/My.Movie.2024.1080p.mkv", &movie);
    let mut volume = index.clone();
    volume.extend(par2_packet(b"PAR 2.0\0RecvSlic", &content(4000)));
    volume.extend(par2_packet(b"PAR 2.0\0RecvSlic", &content(4000)));
    let (nzb, articles) = post(&[
        Posted {
            name: "k3j2h1g0f9d8s7a6",
            data: &movie,
            article: 70_000,
        },
        Posted {
            name: "m5n6b7v8c9x0",
            data: &extra,
            article: 70_000,
        },
        Posted {
            name: "q9w8e7r6t5y4",
            data: &index,
            article: 70_000,
        },
        Posted {
            name: "z1x2c3v4b5n6",
            data: &volume,
            article: 70_000,
        },
    ]);
    let engine = engine(news_server(articles).await, &[]).await;
    let added = add(&engine, "My.Movie.2024.1080p.WEB-DL", "Movies", &nzb).await;
    engine.tick().await?;
    engine.post_tick().await?;
    let done = job(added.id).await;
    assert_eq!(done.status, "done", "{:?}", done.message);
    // Every name is right again, so there is nothing left for a par2 run to do.
    assert_eq!(done.par_status, "NONE");
    let dest = std::path::PathBuf::from(done.dest_dir.unwrap());
    let mut names: Vec<String> = std::fs::read_dir(&dest)?
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["My.Movie.2024.1080p.mkv", "m5n6b7v8c9x0.mkv"]);
    assert_eq!(std::fs::read(dest.join("My.Movie.2024.1080p.mkv"))?, movie);
    Ok(())
}

#[laravel::test(app = application)]
async fn missing_articles_without_recovery_fail_the_download(
    app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let data = content(200_000);
    let (nzb, mut articles) = post(&[Posted {
        name: "show.mkv",
        data: &data,
        article: 50_000,
    }]);
    articles.remove("show.mkv.2@test");
    let engine = engine(news_server(articles).await, &[]).await;
    let added = add(&engine, "Show.S01E01", "Series", &nzb).await;
    engine.tick().await?;
    let failed = job(added.id).await;
    assert_eq!(
        (failed.status.as_str(), failed.delete_status.as_str()),
        ("failed", "HEALTH")
    );
    assert!(failed.failed_bytes > 0);
    assert!(!engine.settings().job_dir(added.id).exists());

    // Sonarr reads this as a failed download and looks for another release.
    let history = app
        .post("/jsonrpc")
        .header("authorization", basic("jan"))
        .json(json!({ "method": "history", "params": [false] }))
        .await;
    let item = history.json()["result"][0].clone();
    assert_eq!(
        (item["Status"].as_str(), item["DeleteStatus"].as_str()),
        (Some("FAILURE/HEALTH"), Some("HEALTH"))
    );

    // Trying again fetches it from the start.
    app.post(format!("/web/jobs/{}/retry", added.id))
        .header("x-api-key", "jan-key")
        .await
        .assert_ok();
    assert_eq!(job(added.id).await.status, "queued");
    Ok(())
}

#[laravel::test(app = application)]
async fn a_damaged_download_without_par2_installed_is_not_called_done(
    _app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let data = content(100_000);
    let (nzb, mut articles) = post(&[
        Posted {
            name: "show.mkv",
            data: &data,
            article: 10_000,
        },
        Posted {
            name: "show.par2",
            data: &content(100),
            article: 10_000,
        },
        Posted {
            name: "show.vol00+05.par2",
            data: &content(60_000),
            article: 10_000,
        },
    ]);
    articles.remove("show.mkv.3@test");
    // PAR2=0: the recovery files are not fetched, so one missing article is already too much.
    let without = engine(news_server(articles.clone()).await, &[("PAR2", "0")]).await;
    let added = add(&without, "Show.S01E02", "", &nzb).await;
    without.tick().await?;
    assert_eq!(job(added.id).await.delete_status, "HEALTH");

    // With repair on, the recovery files are fetched as well; whether the repair works depends on
    // par2 being installed, but a damaged file never ends up as a finished download.
    let with = engine(news_server(articles).await, &[]).await;
    let added = add(&with, "Show.S01E03", "", &nzb).await;
    with.tick().await?;
    let fetched = job(added.id).await;
    assert_eq!(
        (fetched.status.as_str(), fetched.damaged),
        ("processing", true)
    );
    assert!(
        with.settings()
            .job_dir(added.id)
            .join("show.vol00+05.par2")
            .exists()
    );
    with.post_tick().await?;
    let after = job(added.id).await;
    assert_eq!(
        (after.status.as_str(), after.par_status.as_str()),
        ("failed", "FAILURE")
    );
    Ok(())
}

#[laravel::test(app = application)]
async fn a_news_server_that_is_down_leaves_the_download_waiting(
    _app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let data = content(1000);
    let (nzb, _) = post(&[Posted {
        name: "a.bin",
        data: &data,
        article: 500,
    }]);
    // Nothing listens on this port.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.local_addr()?.port()
    };
    let engine = engine(port, &[]).await;
    let added = add(&engine, "Waiting", "", &nzb).await;
    engine.tick().await?;
    let waiting = job(added.id).await;
    assert_eq!(waiting.status, "downloading");
    assert!(waiting.message.unwrap().starts_with("News server:"));
    Ok(())
}

#[laravel::test(app = application)]
async fn a_guest_download_is_removed_a_day_after_it_was_added(
    app: Application,
) -> laravel::Result<()> {
    let _ = &app;
    seed().await?;
    // "jan" (user 2) is the guest here; "sonarr" (user 3) is not.
    let engine = engine(1, &[("GUEST_USERS", "nobody, jan")]).await;
    engine.settings().create_dirs()?;
    assert_eq!(engine.settings().guest_hours_of("jan"), Some(24));
    assert_eq!(engine.settings().guest_hours_of("sonarr"), None);
    let data = content(3000);
    let (nzb, _) = post(&[Posted {
        name: "a.bin",
        data: &data,
        article: 2000,
    }]);
    let fresh = add(&engine, "Fresh", "", &nzb).await;
    let stale = add(&engine, "Stale", "", &nzb).await;
    let other = add(&engine, "Other", "", &nzb).await;
    let long_ago = jobs::now() - 25 * 3600;
    // Still waiting in the queue: it goes all the same.
    db::table("jobs")
        .filter(col("id").eq(stale.id))
        .update(values! { added_at: long_ago })
        .await?;
    db::table("jobs")
        .filter(col("id").eq(other.id))
        .update(values! { added_at: long_ago, user_id: 3 })
        .await?;
    let nzb_file = engine.settings().nzb_path(stale.id);
    assert!(nzb_file.is_file());

    engine.expire().await?;
    assert!(jobs::find(stale.id).await?.is_none());
    assert!(!nzb_file.exists());
    assert!(jobs::find(fresh.id).await?.is_some());
    assert!(jobs::find(other.id).await?.is_some());

    // GUEST_HOURS=0 switches it off.
    let off = self::engine(1, &[("GUEST_USERS", "jan"), ("GUEST_HOURS", "0")]).await;
    db::table("jobs")
        .filter(col("id").eq(fresh.id))
        .update(values! { added_at: long_ago })
        .await?;
    off.expire().await?;
    assert!(jobs::find(fresh.id).await?.is_some());
    Ok(())
}
