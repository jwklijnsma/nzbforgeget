//! What the tests share: an application with its own folder and database, users, NZB files and a
//! small news server.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use app::jobs::key_hash;
use app::schema;
use app::usenet::yenc;
use base64::Engine as _;
use laravel::Application;
use laravel::db::{self, values};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// A new empty folder for one test.
pub fn temp_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!(
        "nzbforgeget-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn application() -> Application {
    application_with(&[])
}

/// An application with the torrent client switched on.
pub fn torrent_application() -> Application {
    application_with(&[("TORRENTS", "1"), ("TORRENT_DHT", "0")])
}

fn application_with(extra: &[(&'static str, &str)]) -> Application {
    let mut vars = vec![
        ("DB_CONNECTION", "sqlite".to_string()),
        ("DATABASE_URL", "sqlite::memory:".to_string()),
        ("DATA_DIR", temp_dir().to_string_lossy().into_owned()),
    ];
    vars.extend(extra.iter().map(|(name, value)| (*name, value.to_string())));
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(vars)
        .with_config(|config, _| {
            // One connection that stays open, or every query would get its own empty database.
            let mut memory = laravel::config::database::ConnectionConfig::new("sqlite::memory:");
            memory.max_connections = 1;
            memory.idle_timeout = None;
            memory.max_lifetime = None;
            config.database.default = "memory".into();
            config.database.add_connection("memory", memory);
        })
        .create()
}

/// The tables, an admin and two users. A user's API key is `<name>-key`.
pub async fn seed() -> laravel::Result<()> {
    schema::create().await?;
    for (name, admin) in [("admin", true), ("jan", false), ("sonarr", false)] {
        db::table("users")
            .insert(values! { username: name, key_hash: key_hash(&format!("{name}-key")), is_admin: admin })
            .await?;
    }
    Ok(())
}

pub fn basic(name: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{name}:{name}-key"));
    format!("Basic {encoded}")
}

/// Bytes that hold every value, so every yEnc escape is exercised.
pub fn content(length: usize) -> Vec<u8> {
    (0..length).map(|i| (i * 31 + i / 251 + 7) as u8).collect()
}

/// One file of a post: its name, its content and the size of its articles.
pub struct Posted<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
    pub article: usize,
}

/// The NZB of a post and the articles a news server has for it, by message id.
pub fn post(files: &[Posted<'_>]) -> (String, HashMap<String, Vec<u8>>) {
    let mut articles = HashMap::new();
    let mut nzb = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE nzb PUBLIC \"-//newzBin//DTD NZB 1.1//EN\" \
         \"http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd\">\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n",
    );
    for file in files {
        let pieces: Vec<&[u8]> = file.data.chunks(file.article).collect();
        nzb.push_str(&format!(
            "<file poster=\"p\" date=\"1700000000\" subject=\"[1/1] &quot;{}&quot; yEnc (1/{})\">\
             <groups><group>alt.binaries.test</group></groups><segments>\n",
            file.name,
            pieces.len()
        ));
        let mut offset = 0;
        for (index, piece) in pieces.iter().enumerate() {
            let msgid = format!("{}.{}@test", file.name, index + 1);
            let body = yenc::encode(
                file.name,
                index as u32 + 1,
                offset,
                file.data.len() as u64,
                piece,
            );
            nzb.push_str(&format!(
                "<segment bytes=\"{}\" number=\"{}\">{msgid}</segment>\n",
                body.len(),
                index + 1
            ));
            articles.insert(msgid, body);
            offset += piece.len() as u64;
        }
        nzb.push_str("</segments></file>\n");
    }
    nzb.push_str("</nzb>\n");
    (nzb, articles)
}

/// A web server on a free local port that answers every request with `body`. Gives the port.
pub async fn web_server(body: Vec<u8>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut request = [0u8; 4096];
                let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut request).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    port
}

/// An HTTP proxy on a free local port that wants this login (`user:password`, or nothing). Gives the
/// port, and the addresses it made tunnels to.
pub async fn http_proxy(login: &str) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let wanted = base64::engine::general_purpose::STANDARD.encode(login);
    let wanted = (!login.is_empty()).then(|| format!("Proxy-Authorization: Basic {wanted}"));
    let tunnels = Arc::new(Mutex::new(Vec::new()));
    let made = tunnels.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let (wanted, made) = (wanted.clone(), made.clone());
            tokio::spawn(async move {
                let mut socket = BufReader::new(socket);
                let mut head = Vec::new();
                loop {
                    let mut line = String::new();
                    socket.read_line(&mut line).await.unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    head.push(line.trim().to_string());
                }
                let target = head[0].split(' ').nth(1).unwrap().to_string();
                if !head[0].starts_with("CONNECT ")
                    || wanted.is_some_and(|line| !head.contains(&line))
                {
                    let _ = socket.write_all(b"HTTP/1.1 407 No\r\n\r\n").await;
                    return;
                }
                let Ok(mut other) = tokio::net::TcpStream::connect(&target).await else {
                    let _ = socket.write_all(b"HTTP/1.1 502 No\r\n\r\n").await;
                    return;
                };
                made.lock().unwrap().push(target);
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nX-Proxy: yes\r\n\r\n")
                    .await;
                let _ = tokio::io::copy_bidirectional(&mut socket, &mut other).await;
            });
        }
    });
    (port, tunnels)
}

/// A news server on a free local port that has `articles`. Gives the port.
pub async fn news_server(articles: HashMap<String, Vec<u8>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let articles = Arc::new(articles);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let articles = articles.clone();
            tokio::spawn(async move {
                let (read, mut write) = socket.into_split();
                let mut lines = BufReader::new(read).lines();
                let _ = write.write_all(b"200 test server ready\r\n").await;
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply: Vec<u8> = if line.starts_with("AUTHINFO USER") {
                        b"381 password please\r\n".to_vec()
                    } else if line.starts_with("AUTHINFO PASS") {
                        b"281 welcome\r\n".to_vec()
                    } else if let Some(id) = line
                        .strip_prefix("BODY <")
                        .and_then(|rest| rest.strip_suffix('>'))
                    {
                        match articles.get(id) {
                            Some(body) => {
                                [b"222 0 body\r\n".as_slice(), body.as_slice(), b".\r\n"].concat()
                            }
                            None => b"430 no such article\r\n".to_vec(),
                        }
                    } else if line == "QUIT" {
                        let _ = write.write_all(b"205 bye\r\n").await;
                        break;
                    } else {
                        b"500 what\r\n".to_vec()
                    };
                    if write.write_all(&reply).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}
