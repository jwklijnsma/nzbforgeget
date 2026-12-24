//! The NZBGet API, the way Sonarr and Radarr use it.

mod support;

use base64::Engine as _;
use laravel::Application;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::{Posted, application, basic, content, post, seed, web_server};

async fn call(app: &Application, user: &str, method: &str, params: Value) -> Value {
    let response = app
        .post("/jsonrpc")
        .header("authorization", basic(user))
        .json(json!({ "method": method, "params": params, "id": 7 }))
        .await;
    response.assert_ok();
    let reply: Value = response.json();
    assert_eq!(reply["id"], 7);
    reply["result"].clone()
}

fn nzb() -> String {
    let data = content(2000);
    let (text, _) = post(&[Posted {
        name: "show.mkv",
        data: &data,
        article: 1000,
    }]);
    base64::engine::general_purpose::STANDARD.encode(text)
}

/// The call Sonarr makes to add a download.
async fn append(app: &Application, user: &str, name: &str) -> i64 {
    let params = json!([
        name,
        nzb(),
        "Series",
        0,
        false,
        false,
        "",
        0,
        "all",
        ["drone", "abc123"]
    ]);
    call(app, user, "append", params).await.as_i64().unwrap()
}

#[laravel::test(app = application)]
async fn a_name_and_key_are_needed(app: Application) -> laravel::Result<()> {
    seed().await?;
    let request = json!({ "method": "version" });
    app.post("/jsonrpc")
        .json(&request)
        .await
        .assert_status(401)
        .assert_header_present("www-authenticate");
    for wrong in [
        "Basic c29uYXJyOndyb25n",
        "Bearer sonarr-key",
        &basic("nobody"),
    ] {
        app.post("/jsonrpc")
            .header("authorization", wrong)
            .json(&request)
            .await
            .assert_status(401);
    }
    // The key of another user does not fit the name.
    app.post("/jan:sonarr-key/jsonrpc")
        .json(&request)
        .await
        .assert_status(401);
    app.post("/sonarr:sonarr-key/jsonrpc")
        .json(&request)
        .await
        .assert_ok();
    assert_eq!(call(&app, "sonarr", "version", json!([])).await, "21.1");
    let unknown = app
        .post("/jsonrpc")
        .header("authorization", basic("sonarr"))
        .json(json!({ "method": "nope" }))
        .await;
    assert_eq!(unknown.json()["error"]["code"], 1);
    Ok(())
}

#[laravel::test(app = application)]
async fn the_config_names_the_categories_and_folders(app: Application) -> laravel::Result<()> {
    seed().await?;
    let config = call(&app, "sonarr", "config", json!([])).await;
    let value = |name: &str| {
        let found = config
            .as_array()
            .unwrap()
            .iter()
            .find(|option| option["Name"] == name);
        found.unwrap_or_else(|| panic!("{name} is missing"))["Value"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(value("Category2.Name"), "Series");
    assert!(value("Category2.DestDir").ends_with("/complete/Series"));
    assert!(value("DestDir").starts_with('/'));
    assert_eq!(value("KeepHistory"), "30");
    Ok(())
}

#[laravel::test(app = application)]
async fn a_download_goes_through_queue_and_history(app: Application) -> laravel::Result<()> {
    seed().await?;
    let id = append(&app, "sonarr", "Show.S01E01.nzb").await;
    assert!(id > 0);
    assert_eq!(
        call(
            &app,
            "sonarr",
            "append",
            json!(["x", "bm90IGFuIG56Yg==", "", 0, false, false])
        )
        .await,
        -1
    );
    // Prowlarr hands over the address of the NZB instead of the file; an address that gives no
    // NZB is refused, and so is every address when FETCH_URLS is off (the default is on).
    let (text, _) = post(&[Posted {
        name: "linked.mkv",
        data: &content(100),
        article: 100,
    }]);
    let good = format!(
        "http://127.0.0.1:{}/get?id=1&apikey=k",
        web_server(text.clone().into_bytes()).await
    );
    let bad = format!(
        "http://127.0.0.1:{}/nothing",
        web_server(b"<html>no</html>".to_vec()).await
    );
    let by_link = call(
        &app,
        "sonarr",
        "append",
        json!(["Linked", good, "", 0, false, false]),
    )
    .await;
    assert!(by_link.as_i64().unwrap() > id);
    assert_eq!(
        call(
            &app,
            "sonarr",
            "append",
            json!(["x", bad, "", 0, false, false])
        )
        .await,
        -1
    );
    assert_eq!(
        call(
            &app,
            "sonarr",
            "append",
            json!(["x", "http://127.0.0.1:9/x", "", 0, false, false])
        )
        .await,
        -1
    );
    // The file as it is, base64 without padding, and an older Latin-1 file all work too.
    let latin1: Vec<u8> = text
        .replace("poster=\"p\"", "poster=\"caf\u{e9}\"")
        .chars()
        .map(|c| c as u8)
        .collect();
    let unpadded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&latin1);
    for body in [text.as_str(), unpadded.as_str()] {
        assert!(
            call(
                &app,
                "sonarr",
                "append",
                json!(["Plain", body, "", 0, false, false])
            )
            .await
            .as_i64()
            .unwrap()
                > id
        );
    }
    assert_eq!(
        call(
            &app,
            "sonarr",
            "editqueue",
            json!(["GroupFinalDelete", "", [id + 1, id + 2, id + 3]])
        )
        .await,
        true
    );

    let queue = call(&app, "sonarr", "listgroups", json!([0])).await;
    let item = &queue[0];
    assert_eq!(queue.as_array().unwrap().len(), 1);
    assert_eq!(item["NZBID"], id);
    assert_eq!(item["NZBName"], "Show.S01E01");
    assert_eq!(item["Category"], "Series");
    assert_eq!(item["Status"], "QUEUED");
    assert_eq!(
        item["Parameters"],
        json!([{ "Name": "drone", "Value": "abc123" }])
    );
    assert_eq!(item["RemainingSizeLo"], item["FileSizeLo"]);
    assert_eq!(item["PausedSizeLo"], 0);
    assert_eq!(item["ActiveDownloads"], 0);

    // Each user has their own queue; an admin sees all of it.
    assert_eq!(call(&app, "jan", "listgroups", json!([])).await, json!([]));
    assert_eq!(
        call(
            &app,
            "jan",
            "editqueue",
            json!(["GroupFinalDelete", 0, "", id])
        )
        .await,
        false
    );
    assert_eq!(
        call(&app, "admin", "listgroups", json!([]))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Sonarr's form (command, offset, text, id) and NZBGet's newer one (command, text, [ids]).
    assert_eq!(
        call(
            &app,
            "sonarr",
            "editqueue",
            json!(["GroupPause", 0, "", id])
        )
        .await,
        true
    );
    let paused = call(&app, "sonarr", "listgroups", json!([])).await;
    assert_eq!(paused[0]["Status"], "PAUSED");
    assert_eq!(paused[0]["PausedSizeLo"], paused[0]["FileSizeLo"]);
    assert_eq!(
        call(
            &app,
            "sonarr",
            "editqueue",
            json!(["GroupResume", "", [id]])
        )
        .await,
        true
    );
    assert_eq!(
        call(
            &app,
            "sonarr",
            "editqueue",
            json!(["GroupSetParameter", "x=1", [id]])
        )
        .await,
        true
    );
    let queue = call(&app, "sonarr", "listgroups", json!([])).await;
    assert_eq!(queue[0]["Status"], "QUEUED");
    assert_eq!(
        queue[0]["Parameters"][1],
        json!({ "Name": "x", "Value": "1" })
    );

    let status = call(&app, "sonarr", "status", json!([])).await;
    assert_eq!(status["DownloadPaused"], false);
    assert_eq!(status["RemainingSizeLo"], queue[0]["FileSizeLo"]);
    assert_eq!(
        call(&app, "sonarr", "pausedownload", json!([])).await,
        false
    );
    assert_eq!(call(&app, "admin", "pausedownload", json!([])).await, true);
    assert_eq!(
        call(&app, "sonarr", "status", json!([])).await["DownloadPaused"],
        true
    );

    // Finished: it moves from the queue to the history.
    app::schema::statement(
        "UPDATE jobs SET status = 'done', unpack_status = 'SUCCESS', move_status = 'SUCCESS', \
         dest_dir = '/downloads/Series/Show.S01E01', finished_at = 1700000000",
    )
    .await?;
    assert_eq!(
        call(&app, "sonarr", "listgroups", json!([])).await,
        json!([])
    );
    let history = call(&app, "sonarr", "history", json!([false])).await;
    let item = &history[0];
    assert_eq!(item["ID"], id);
    assert_eq!(item["Name"], "Show.S01E01");
    assert_eq!(item["Status"], "SUCCESS/UNPACK");
    assert_eq!(item["DestDir"], "/downloads/Series/Show.S01E01");
    for field in ["ParStatus", "ScriptStatus", "DeleteStatus", "MarkStatus"] {
        assert_eq!(item[field], "NONE", "{field}");
    }
    assert_eq!(item["Parameters"][0]["Value"], "abc123");

    // Removed by the client after import: hidden, then gone for good.
    assert_eq!(
        call(
            &app,
            "sonarr",
            "editqueue",
            json!(["HistoryDelete", 0, "", id])
        )
        .await,
        true
    );
    assert_eq!(
        call(&app, "sonarr", "history", json!([false])).await,
        json!([])
    );
    assert_eq!(
        call(&app, "sonarr", "history", json!([true]))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        call(
            &app,
            "sonarr",
            "editqueue",
            json!(["HistoryRedownload", 0, "", id])
        )
        .await,
        true
    );
    assert_eq!(
        call(&app, "sonarr", "listgroups", json!([])).await[0]["Status"],
        "QUEUED"
    );
    assert_eq!(
        call(
            &app,
            "sonarr",
            "editqueue",
            json!(["GroupFinalDelete", 0, "", id])
        )
        .await,
        true
    );
    assert_eq!(
        call(&app, "admin", "listgroups", json!([])).await,
        json!([])
    );
    assert!(append(&app, "sonarr", "Show.S01E02").await > id);
    Ok(())
}
