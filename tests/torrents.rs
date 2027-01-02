//! Torrents: whole downloads from a second torrent client on this computer, found through a small
//! tracker, and the Transmission API.

mod support;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use app::engine::Engine;
use app::jobs::{self, Job, New};
use app::settings::Settings;
use app::{schema, torrents};
use base64::Engine as _;
use laravel::Application;
use laravel::db::{self, col, values};
use laravel::testing::prelude::*;
use librqbit::spawn_utils::BlockingSpawner;
use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
};
use serde_json::{Value, json};
use support::{
    application, basic, content, http_proxy, seed, temp_dir, torrent_application, web_server,
};

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Somebody who shares a torrent called "Holiday" with two files.
struct Swarm {
    _seeder: Arc<Session>,
    file: Vec<u8>,
    hash: String,
    tracker: String,
    /// Where the seeder listens.
    port: u16,
}

async fn swarm() -> Swarm {
    swarm_with(&[]).await
}

/// With more trackers in the torrent file.
async fn swarm_with(more: &[String]) -> Swarm {
    let port = free_port();
    // The tracker's answer: one peer, 127.0.0.1:port.
    let mut reply = b"d8:intervali60e5:peers6:".to_vec();
    reply.extend(Ipv4Addr::LOCALHOST.octets());
    reply.extend(port.to_be_bytes());
    reply.push(b'e');
    let tracker = format!("http://127.0.0.1:{}/announce", web_server(reply).await);

    let dir = temp_dir().join("Holiday");
    std::fs::create_dir_all(dir.join("extras")).unwrap();
    std::fs::write(dir.join("holiday.mkv"), content(700_000)).unwrap();
    std::fs::write(dir.join("extras/notes.txt"), b"sun").unwrap();
    let options = CreateTorrentOptions {
        name: Some("Holiday"),
        trackers: [more, std::slice::from_ref(&tracker)].concat(),
        piece_length: Some(65536),
    };
    let torrent = librqbit::create_torrent(&dir, options, &BlockingSpawner::new(1))
        .await
        .unwrap();
    let file = torrent.as_bytes().unwrap();
    let options = SessionOptions {
        dht: None,
        disable_trackers: true,
        disable_local_service_discovery: true,
        listen: Some(ListenerOptions {
            listen_addr: (Ipv4Addr::LOCALHOST, port).into(),
            ipv4_only: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let seeder = Session::new_with_opts(dir.clone(), options).await.unwrap();
    let options = AddTorrentOptions {
        overwrite: true,
        output_folder: Some(dir.to_string_lossy().into_owned()),
        disable_trackers: true,
        ..Default::default()
    };
    let handle = seeder
        .add_torrent(AddTorrent::from_bytes(file.clone()), Some(options))
        .await
        .unwrap()
        .into_handle()
        .unwrap();
    handle.wait_until_completed().await.unwrap();
    Swarm {
        _seeder: seeder,
        hash: torrent.info_hash().as_string(),
        file: file.to_vec(),
        tracker,
        port,
    }
}

/// A downloader of its own in the application's folder, with the torrent client on.
async fn engine(extra: &[(&str, &str)]) -> Engine {
    let served = laravel::resolve::<Engine>().await.unwrap();
    let dir = served.settings().data_dir.to_string_lossy().into_owned();
    let port = free_port().to_string();
    let mut vars: HashMap<&str, &str> = HashMap::from([
        ("DATA_DIR", dir.as_str()),
        ("TORRENTS", "1"),
        ("TORRENT_DHT", "0"),
        ("TORRENT_PORT", port.as_str()),
    ]);
    vars.extend(extra.iter().copied());
    Engine::new(Settings::read(&|name| {
        vars.get(name).map(|value| value.to_string())
    }))
}

async fn add(engine: &Engine, user_id: i64, content: &[u8]) -> Result<Job, String> {
    let new = New {
        user_id,
        name: "123.torrent",
        category: "Movies",
        priority: 0,
        paused: false,
        source: "web",
        params: json!([]),
    };
    jobs::add(engine.settings(), new, content).await
}

async fn job(id: i64) -> Job {
    jobs::find(id).await.unwrap().unwrap()
}

/// Ticks like the server does until the download is as wanted.
async fn until(engine: &Engine, id: i64, wanted: impl Fn(&Job) -> bool) -> Job {
    for _ in 0..600 {
        engine.torrent_tick().await.unwrap();
        engine.post_tick().await.unwrap();
        let job = job(id).await;
        if wanted(&job) {
            return job;
        }
        assert_ne!(job.status, jobs::FAILED, "{:?}", job.message);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let job = job(id).await;
    panic!("still {} ({:?})", job.status, job.message);
}

fn done(job: &Job) -> bool {
    job.status == jobs::DONE
}

#[laravel::test(app = torrent_application)]
async fn a_torrent_is_fetched_served_and_seeded(app: Application) -> laravel::Result<()> {
    seed().await?;
    let swarm = swarm().await;
    let engine = engine(&[]).await;
    let added = add(&engine, 2, &swarm.file).await.unwrap();
    assert_eq!(
        (added.name.as_str(), added.total_bytes, added.files),
        ("Holiday", 700_003, 2)
    );
    assert_eq!(added.info_hash.as_deref(), Some(swarm.hash.as_str()));

    // The Usenet downloader leaves it alone.
    engine.tick().await?;
    assert_eq!(job(added.id).await.status, jobs::QUEUED);

    let finished = until(&engine, added.id, done).await;
    assert!(finished.seeding);
    let dest = engine.settings().dest_dir.join("Movies/Holiday");
    assert_eq!(finished.dest_dir.as_deref(), dest.to_str());
    assert_eq!(
        std::fs::read(dest.join("holiday.mkv")).unwrap(),
        content(700_000)
    );
    assert_eq!(
        std::fs::read(dest.join("extras/notes.txt")).unwrap(),
        b"sun"
    );
    app.get(format!("/d/{}/file/0", finished.token))
        .await
        .assert_ok()
        .assert_see("sun");

    // Seeding from its own folder, and carried on after a restart.
    let own = engine.settings().torrent_dir(added.id);
    assert!(own.join("holiday.mkv").exists());
    engine.torrent_tick().await?;
    assert!(engine.live().torrents.contains_key(&added.id));
    drop(engine);
    let engine = self::engine(&[]).await;
    engine.torrent_tick().await?;
    engine.torrent_tick().await?;
    assert!(engine.live().torrents.contains_key(&added.id));

    // Stopped: its own copy goes, the result stays.
    app.post(format!("/web/jobs/{}/unseed", added.id))
        .header("x-api-key", "jan-key")
        .await
        .assert_ok();
    engine.torrent_tick().await?;
    assert!(engine.live().torrents.is_empty());
    assert!(!own.exists());
    assert!(dest.join("holiday.mkv").exists());
    Ok(())
}

#[laravel::test(app = torrent_application)]
async fn a_magnet_link_is_looked_up_first(app: Application) -> laravel::Result<()> {
    let _ = app;
    seed().await?;
    let swarm = swarm().await;
    let engine = engine(&[("TORRENT_SEED_HOURS", "0")]).await;
    let magnet = format!("magnet:?xt=urn:btih:{}&tr={}", swarm.hash, swarm.tracker);
    let added = add(&engine, 2, magnet.as_bytes()).await.unwrap();
    // Nothing is known yet but its hash.
    assert_eq!(
        (added.name.as_str(), added.total_bytes),
        (swarm.hash.as_str(), 0)
    );

    let finished = until(&engine, added.id, done).await;
    assert_eq!(
        (finished.name.as_str(), finished.total_bytes, finished.files),
        ("Holiday", 700_003, 2)
    );
    // Without seeding nothing but the result is kept.
    assert!(!finished.seeding);
    engine.torrent_tick().await?;
    assert!(engine.live().torrents.is_empty());
    assert!(!engine.settings().torrent_dir(added.id).exists());
    assert_eq!(jobs::result_files(&finished).len(), 2);
    Ok(())
}

#[laravel::test(app = torrent_application)]
async fn torrents_wait_pause_and_go(app: Application) -> laravel::Result<()> {
    let _ = app;
    seed().await?;
    let swarm = swarm().await;
    let engine = engine(&[("TORRENT_ACTIVE", "1")]).await;
    // One that nobody has takes the only place.
    let lost = add(
        &engine,
        2,
        format!("magnet:?xt=urn:btih:{HASH}&tr={}", swarm.tracker).as_bytes(),
    )
    .await
    .unwrap();
    let wanted = add(&engine, 2, &swarm.file).await.unwrap();
    for _ in 0..3 {
        engine.torrent_tick().await?;
    }
    assert_eq!(job(lost.id).await.status, jobs::DOWNLOADING);
    assert_eq!(job(wanted.id).await.status, jobs::QUEUED);

    // Paused, it makes room.
    jobs::set_status(lost.id, jobs::PAUSED).await?;
    until(&engine, wanted.id, done).await;
    assert_eq!(job(lost.id).await.status, jobs::PAUSED);

    // The same torrent for somebody else: fetched for them too, the first one stops seeding.
    let other = add(&engine, 3, &swarm.file).await.unwrap();
    let other = until(&engine, other.id, done).await;
    assert!(other.dest_dir.unwrap().ends_with("Movies/Holiday.2"));
    assert!(!job(wanted.id).await.seeding);

    // Removed, nothing of it stays.
    jobs::delete(engine.settings(), &job(lost.id).await).await?;
    jobs::delete(engine.settings(), &job(wanted.id).await).await?;
    engine.torrent_tick().await?;
    assert!(!engine.settings().dest_dir.join("Movies/Holiday").exists());
    assert!(!engine.settings().torrent_path(wanted.id).exists());
    assert!(!engine.settings().magnet_path(lost.id).exists());
    Ok(())
}

#[laravel::test(app = torrent_application)]
async fn pausing_a_running_torrent_keeps_what_it_has(app: Application) -> laravel::Result<()> {
    let _ = app;
    seed().await?;
    let swarm = swarm().await;
    let engine = engine(&[]).await;
    let added = add(&engine, 2, &swarm.file).await.unwrap();
    engine.torrent_tick().await?;
    engine.set_paused(true);
    for _ in 0..10 {
        engine.torrent_tick().await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(engine.settings().torrent_dir(added.id).exists());
    jobs::set_status(added.id, jobs::PAUSED).await?;
    engine.set_paused(false);
    for _ in 0..5 {
        engine.torrent_tick().await?;
    }
    assert_eq!(job(added.id).await.status, jobs::PAUSED);
    jobs::set_status(added.id, jobs::QUEUED).await?;
    until(&engine, added.id, done).await;

    // Fetched again from the start.
    jobs::requeue(engine.settings(), &job(added.id).await).await?;
    assert!(!engine.settings().dest_dir.join("Movies/Holiday").exists());
    until(&engine, added.id, done).await;
    assert!(engine.settings().dest_dir.join("Movies/Holiday").exists());
    Ok(())
}

#[laravel::test(app = torrent_application)]
async fn with_a_proxy_everything_goes_through_it(app: Application) -> laravel::Result<()> {
    let _ = app;
    seed().await?;
    // A UDP tracker can't be asked through the proxy, so it may not be asked at all.
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let direct = format!("udp://{}/announce", udp.local_addr().unwrap());
    let swarm = swarm_with(std::slice::from_ref(&direct)).await;
    let (port, tunnels) = http_proxy("me:p@ss").await;
    let proxy = format!("http://me:p%40ss@127.0.0.1:{port}");
    let engine = engine(&[("TORRENT_PROXY", &proxy), ("TORRENT_SEED_HOURS", "0")]).await;
    let peer = format!("127.0.0.1:{}", swarm.port);
    let tracker = swarm.tracker.split('/').nth(2).unwrap().to_string();

    let file = add(&engine, 2, &swarm.file).await.unwrap();
    until(&engine, file.id, done).await;
    let used = std::mem::take(&mut *tunnels.lock().unwrap());
    assert!(used.contains(&peer) && used.contains(&tracker), "{used:?}");

    let magnet = format!(
        "magnet:?xt=urn:btih:{}&tr={direct}&tr={}",
        swarm.hash, swarm.tracker
    );
    let magnet = add(&engine, 3, magnet.as_bytes()).await.unwrap();
    until(&engine, magnet.id, done).await;
    let used = std::mem::take(&mut *tunnels.lock().unwrap());
    assert!(used.contains(&peer) && used.contains(&tracker), "{used:?}");
    assert_eq!(engine.proxy_problem(), None);

    // Nobody can connect from outside.
    let own = engine.settings().torrents.as_ref().unwrap().port;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", own))
            .await
            .is_err()
    );

    let lost = format!("magnet:?xt=urn:btih:{HASH}&tr={direct}");
    let lost = add(&engine, 2, lost.as_bytes()).await.unwrap();
    engine.torrent_tick().await?;
    let lost = job(lost.id).await;
    assert_eq!(lost.status, jobs::FAILED);
    assert!(lost.message.unwrap().contains("no http or https tracker"));
    let mut buffer = [0; 64];
    assert!(udp.try_recv(&mut buffer).is_err());
    Ok(())
}

#[laravel::test(app = torrent_application)]
async fn a_proxy_that_does_not_work_is_not_gone_around(app: Application) -> laravel::Result<()> {
    seed().await?;
    let swarm = swarm().await;
    let (port, tunnels) = http_proxy("me:secret").await;
    let set = |key: &'static str, address: String| {
        app.post("/web/torrents/proxy")
            .header("x-api-key", key)
            .body(address)
    };
    let shown = async || -> Value {
        let reply = app.get("/web/admin").header("x-api-key", "admin-key").await;
        reply.assert_ok().json()["status"]["torrents"]["proxy"].clone()
    };
    assert!(shown().await.is_null());
    set("jan-key", format!("127.0.0.1:{port}"))
        .await
        .assert_status(403);
    for bad in ["socks5://x:1", "http://x/path", "http://"] {
        set("admin-key", bad.into()).await.assert_status(422);
    }
    set("admin-key", format!("http://me:wrong@127.0.0.1:{port}"))
        .await
        .assert_ok();
    let now = shown().await;
    assert_eq!(now["address"], format!("http://me:•••@127.0.0.1:{port}"));
    assert_eq!(now["env"], false);

    let engine = engine(&[("TORRENT_SEED_HOURS", "0")]).await;
    let added = add(&engine, 2, &swarm.file).await.unwrap();
    for _ in 0..40 {
        engine.torrent_tick().await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(job(added.id).await.status, jobs::DOWNLOADING);
    assert!(engine.proxy_problem().unwrap().contains("password"));
    assert!(tunnels.lock().unwrap().is_empty());

    // Changed while it runs: the torrent carries on through the new one.
    set("admin-key", format!("me:secret@127.0.0.1:{port}"))
        .await
        .assert_ok();
    until(&engine, added.id, done).await;
    assert!(!tunnels.lock().unwrap().is_empty());

    // Switched off: direct again.
    set("admin-key", String::new()).await.assert_ok();
    assert!(shown().await.is_null());
    tunnels.lock().unwrap().clear();
    let other = add(&engine, 3, &swarm.file).await.unwrap();
    until(&engine, other.id, done).await;
    assert!(tunnels.lock().unwrap().is_empty());

    // An address in the environment that can't be used is not ignored either.
    let engine = self::engine(&[("TORRENT_PROXY", "socks5://127.0.0.1:1")]).await;
    let stuck = add(&engine, 1, &swarm.file).await.unwrap();
    engine.torrent_tick().await?;
    let stuck = job(stuck.id).await;
    assert_eq!(stuck.status, jobs::QUEUED);
    assert!(stuck.message.unwrap().contains("only an HTTP proxy"));
    Ok(())
}

#[test]
fn magnet_links_and_files_are_recognised_and_cleaned() {
    assert!(torrents::is_torrent(b" magnet:?xt=urn:btih:00"));
    assert!(torrents::is_torrent(b"d8:announce3:abce"));
    for other in ["<?xml version=\"1.0\"?><nzb/>", "download", "", "d"] {
        assert!(!torrents::is_torrent(other.as_bytes()), "{other}");
    }
    // `so` picks files by range: a huge range must not be worked out.
    let link = format!(
        "magnet:?xt=urn:btih:{HASH}&dn=My%20Holiday&so=0-99999999999999&tr=udp%3A%2F%2Ft.example%3A80&tr=file%3A%2F%2F%2Fetc&ws=http%3A%2F%2Fx"
    );
    let facts = torrents::read(link.as_bytes()).unwrap();
    assert_eq!(
        (facts.hash.as_str(), facts.name.as_deref()),
        (HASH, Some("My Holiday"))
    );
    let clean = facts.magnet.unwrap();
    for gone in ["so=", "ws=", "etc"] {
        assert!(!clean.contains(gone), "{clean}");
    }
    assert!(clean.contains("t.example"));

    for bad in [
        "magnet:?dn=x",
        "magnet:?xt=urn:btih:nothex",
        "d3:fooe",
        "d4:infod4:name3:abcee",
    ] {
        assert!(torrents::read(bad.as_bytes()).is_err(), "{bad}");
    }
    // A file name that leads out of the folder.
    let evil = [
        b"d4:infod5:filesld6:lengthi1e4:pathl2:..4:evileee4:name1:a12:piece lengthi16384e6:pieces20:".as_slice(),
        &[0; 20],
        b"ee",
    ]
    .concat();
    assert!(torrents::read(&evil).is_err());
}

#[laravel::test(app = torrent_application)]
async fn seeding_stops_at_its_limits(app: Application) -> laravel::Result<()> {
    let _ = app;
    seed().await?;
    let engine = engine(&[("TORRENT_SEED_RATIO", "2")]).await;
    let options = engine.settings().torrents.clone().unwrap();
    let magnet = format!("magnet:?xt=urn:btih:{HASH}");
    let mut job = add(&engine, 2, magnet.as_bytes()).await.unwrap();
    job.total_bytes = 1000;
    job.finished_at = Some(1_000_000);
    let enough = |job: &Job, uploaded, hours: i64| {
        torrents::seeded_enough(&options, job, uploaded, 1_000_000 + hours * 3600)
    };
    assert!(!enough(&job, 1999, 23));
    assert!(enough(&job, 2000, 0));
    assert!(enough(&job, 0, 24));
    // What the client asked for wins: a tracker may want more than the settings say.
    job.params = json!({ "ratio": 3.0 });
    assert!(!enough(&job, 2999, 1000));
    assert!(enough(&job, 3000, 0));
    job.params = json!({ "ratio": 3.0, "minutes": 7200 });
    assert!(!enough(&job, 0, 119));
    assert!(enough(&job, 0, 120));
    Ok(())
}

#[laravel::test(app = torrent_application)]
async fn sonarr_talks_to_it_as_to_transmission(app: Application) -> laravel::Result<()> {
    seed().await?;
    let conflict = app
        .post("/transmission/rpc")
        .header("authorization", basic("sonarr"))
        .await;
    let session = conflict
        .assert_status(409)
        .headers()
        .get("x-transmission-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    app.post("/transmission/rpc")
        .header("x-transmission-session-id", &session)
        .await
        .assert_status(401);
    let call = async |name: &str, method: &str, arguments: Value| -> Value {
        app.post("/transmission/rpc")
            .header("authorization", basic(name))
            .header("x-transmission-session-id", &session)
            .json(json!({ "method": method, "arguments": arguments }))
            .await
            .assert_ok()
            .json()
    };

    let config = call("sonarr", "session-get", json!({})).await;
    let folder = config["arguments"]["download-dir"].as_str().unwrap();
    assert!(folder.ends_with("/complete"));
    let series = format!("{folder}/Series");
    let link = format!("magnet:?xt=urn:btih:{HASH}&dn=Show.S01E01");
    let added = call(
        "sonarr",
        "torrent-add",
        json!({ "filename": link, "download-dir": series }),
    )
    .await;
    assert_eq!(added["result"], "success");
    assert_eq!(added["arguments"]["torrent-added"]["hashString"], HASH);
    let again = call("sonarr", "torrent-add", json!({ "filename": link })).await;
    assert_eq!(again["arguments"]["torrent-duplicate"]["hashString"], HASH);
    for outside in ["/etc", &format!("{folder}/../x"), &format!("{folder}/a/b")] {
        let refused = call(
            "sonarr",
            "torrent-add",
            json!({ "filename": link, "download-dir": outside }),
        )
        .await;
        assert_ne!(refused["result"], "success", "{outside}");
    }

    let get = json!({ "fields": ["id", "hashString", "name", "downloadDir", "status", "totalSize", "nonsense"] });
    let list = call("sonarr", "torrent-get", get.clone()).await;
    let torrent = &list["arguments"]["torrents"][0];
    assert_eq!(
        (
            &torrent["name"],
            &torrent["downloadDir"],
            &torrent["status"]
        ),
        (&json!("Show.S01E01"), &json!(series), &json!(3))
    );
    assert!(torrent.get("nonsense").is_none());
    // Somebody else's torrents are not shown or touched, and NZBGet clients don't see torrents.
    let id = torrent["id"].as_i64().unwrap();
    let others = call("jan", "torrent-get", get.clone()).await;
    assert_eq!(others["arguments"]["torrents"], json!([]));
    call("jan", "torrent-remove", json!({ "ids": [HASH] })).await;
    let groups: Value = app
        .post("/jsonrpc")
        .header("authorization", basic("sonarr"))
        .json(json!({ "method": "listgroups", "params": [] }))
        .await
        .assert_ok()
        .json();
    assert_eq!(groups["result"], json!([]));

    call(
        "sonarr",
        "torrent-set",
        json!({ "ids": [HASH.to_uppercase()], "seedRatioMode": 1, "seedRatioLimit": 1.5, "seedIdleMode": 1, "seedIdleLimit": 60 }),
    )
    .await;
    assert_eq!(job(id).await.params, json!({ "ratio": 1.5, "minutes": 60 }));
    call("sonarr", "torrent-stop", json!({ "ids": [id] })).await;
    assert_eq!(job(id).await.status, jobs::PAUSED);
    call("sonarr", "torrent-start", json!({ "ids": id })).await;
    assert_eq!(job(id).await.status, jobs::QUEUED);

    // Finished, seeding and then stopped: now Sonarr may remove it.
    let dest = Path::new(&series).join("Show.S01E01.2");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("show.mkv"), b"x").unwrap();
    db::table("jobs")
        .filter(col("id").eq(id))
        .update(values! {
            status: jobs::DONE, seeding: true, total_bytes: 1, finished_at: jobs::now(),
            dest_dir: dest.to_string_lossy().into_owned(),
        })
        .await?;
    let all = json!({ "ids": [HASH] });
    let list = call("sonarr", "torrent-get", all.clone()).await;
    let torrent = &list["arguments"]["torrents"][0];
    assert_eq!(
        (
            &torrent["status"],
            &torrent["leftUntilDone"],
            &torrent["isFinished"]
        ),
        (&json!(6), &json!(0), &json!(false))
    );
    assert_eq!(
        (&torrent["downloadDir"], &torrent["name"]),
        (&json!(series), &json!("Show.S01E01.2"))
    );
    call("sonarr", "torrent-stop", all.clone()).await;
    let list = call("sonarr", "torrent-get", all.clone()).await;
    let torrent = &list["arguments"]["torrents"][0];
    assert_eq!(
        (
            &torrent["status"],
            &torrent["isFinished"],
            &torrent["seedRatioLimit"]
        ),
        (&json!(0), &json!(true), &json!(0.0))
    );
    // Without naming torrents nothing is removed.
    let refused = call(
        "sonarr",
        "torrent-remove",
        json!({ "delete-local-data": true }),
    )
    .await;
    assert_ne!(refused["result"], "success");
    call(
        "sonarr",
        "torrent-remove",
        json!({ "ids": [HASH], "delete-local-data": true }),
    )
    .await;
    assert!(jobs::find(id).await?.is_none());
    assert!(!dest.exists());

    // A .torrent file, as base64.
    let file = base64::engine::general_purpose::STANDARD.encode(swarm().await.file);
    let added = call("sonarr", "torrent-add", json!({ "metainfo": file })).await;
    assert_eq!(added["arguments"]["torrent-added"]["name"], "Holiday");
    Ok(())
}

#[laravel::test(app = application)]
async fn torrents_are_off_unless_switched_on(app: Application) -> laravel::Result<()> {
    seed().await?;
    let me: Value = app
        .get("/web/me")
        .header("x-api-key", "jan-key")
        .await
        .assert_ok()
        .json();
    assert_eq!(me["torrents"], false);
    app.post("/web/jobs")
        .header("x-api-key", "jan-key")
        .body(format!("magnet:?xt=urn:btih:{HASH}"))
        .await
        .assert_status(422)
        .assert_see("switched off");
    Ok(())
}

#[laravel::test(app = application)]
async fn an_older_database_gets_the_new_columns(app: Application) -> laravel::Result<()> {
    let _ = app;
    schema::create().await?;
    for column in ["kind", "info_hash", "uploaded_bytes", "seeding"] {
        db::default_connection()?
            .query(laravel::db::AssertSqlSafe(format!(
                "ALTER TABLE jobs DROP COLUMN {column}"
            )))
            .statement()
            .await?;
    }
    schema::statement(
        "INSERT INTO jobs (user_id, name, category, priority, status, source, token, params, total_bytes, \
         done_bytes, failed_bytes, files, damaged, par_status, unpack_status, move_status, delete_status, \
         hidden, added_at) VALUES (1, 'old', '', 0, 'done', 'web', 't', '[]', 1, 1, 0, 1, 0, 'NONE', 'NONE', \
         'SUCCESS', 'NONE', 0, 1)",
    )
    .await?;
    schema::create().await?;
    schema::create().await?;
    let old = jobs::list(None).await?.remove(0);
    assert_eq!((old.kind.as_str(), old.seeding), (jobs::NZB, false));
    Ok(())
}
