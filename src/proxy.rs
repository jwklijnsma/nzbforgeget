//! An HTTP proxy (that of a VPN container such as gluetun) for the torrent client. rqbit only speaks
//! SOCKS5, so a small SOCKS5 server on 127.0.0.1 takes its connections and asks the HTTP proxy for a
//! tunnel (CONNECT) for each of them.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use laravel::http::client::reqwest::Url;
use percent_encoding::percent_decode_str;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::engine::locked;
use crate::jobs::random_hex;

/// To reach the proxy, and for the proxy to reach the other side.
const CONNECT: Duration = Duration::from_secs(20);
/// Longest answer of a proxy before the tunnel starts.
const MAX_HEAD: u64 = 16 << 10;

/// The address of an HTTP proxy: `http://[user:password@]host:port`.
#[derive(Clone)]
pub struct Proxy {
    /// host:port
    address: String,
    user: String,
    password: String,
}

impl Proxy {
    /// The error text is for the person who set it; it never repeats the address, which may hold a password.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let full = if text.contains("://") {
            text.to_string()
        } else {
            format!("http://{text}")
        };
        let unusable = "it is not an address like http://gluetun:8888";
        let url = Url::parse(&full).map_err(|_| unusable)?;
        if url.scheme() != "http" {
            return Err("only an HTTP proxy can be used (http://…)".into());
        }
        if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
            return Err(unusable.into());
        }
        let host = url.host_str().ok_or(unusable)?;
        let port = url.port_or_known_default().ok_or(unusable)?;
        let decode = |part: &str| percent_decode_str(part).decode_utf8_lossy().into_owned();
        Ok(Self {
            address: format!("{host}:{port}"),
            user: decode(url.username()),
            password: decode(url.password().unwrap_or_default()),
        })
    }

    /// The address without the password, to show.
    pub fn shown(&self) -> String {
        if self.user.is_empty() && self.password.is_empty() {
            format!("http://{}", self.address)
        } else {
            format!("http://{}:•••@{}", self.user, self.address)
        }
    }
}

/// Why there is no tunnel.
enum Refused {
    /// The proxy itself does not work.
    Proxy(String),
    /// The proxy works, but the other side can't be reached.
    Target,
}

/// Opens a tunnel to `target` (host:port).
async fn tunnel(proxy: &Proxy, target: &str) -> Result<BufReader<TcpStream>, Refused> {
    let unreachable = |why: String| Refused::Proxy(format!("the proxy can't be reached: {why}"));
    let stream = timeout(CONNECT, TcpStream::connect(&proxy.address))
        .await
        .map_err(|_| unreachable("no answer".into()))?
        .map_err(|error| unreachable(error.to_string()))?;
    let _ = stream.set_nodelay(true);
    let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if !proxy.user.is_empty() || !proxy.password.is_empty() {
        let login = format!("{}:{}", proxy.user, proxy.password);
        let login = base64::engine::general_purpose::STANDARD.encode(login);
        request.push_str(&format!("Proxy-Authorization: Basic {login}\r\n"));
    }
    request.push_str("\r\n");
    // What comes after the answer already belongs to the tunnel: the reader keeps it.
    let mut stream = BufReader::new(stream);
    let status = timeout(CONNECT, async {
        stream.write_all(request.as_bytes()).await?;
        answer(&mut stream).await
    })
    .await
    .map_err(|_| Refused::Target)?
    .map_err(|error| Refused::Proxy(format!("the proxy gave no usable answer: {error}")))?;
    match status {
        200..=299 => Ok(stream),
        407 => Err(Refused::Proxy(
            "the proxy wants another user name or password".into(),
        )),
        400 | 404 | 405 | 501 => Err(Refused::Proxy(format!(
            "the proxy does not make tunnels (CONNECT gave HTTP {status})"
        ))),
        _ => Err(Refused::Target),
    }
}

/// Reads the answer up to the empty line; gives its status.
async fn answer(stream: &mut BufReader<TcpStream>) -> std::io::Result<u16> {
    let bad = || std::io::Error::other("not HTTP");
    let mut head = stream.take(MAX_HEAD);
    let mut line = Vec::new();
    head.read_until(b'\n', &mut line).await?;
    let first = String::from_utf8_lossy(&line).into_owned();
    let status = first
        .strip_prefix("HTTP/1.")
        .and_then(|rest| rest.split_whitespace().nth(1)?.parse().ok())
        .ok_or_else(bad)?;
    loop {
        line.clear();
        head.read_until(b'\n', &mut line).await?;
        match line.as_slice() {
            b"\r\n" | b"\n" => return Ok(status),
            line if line.ends_with(b"\n") => {}
            _ => return Err(bad()),
        }
    }
}

/// The SOCKS5 server in front of the HTTP proxy. It stops, with its tunnels, when this is dropped.
pub struct Bridge {
    /// For rqbit. With a password, so no other program on this computer can use it.
    pub url: String,
    problem: Arc<Mutex<Option<String>>>,
    task: JoinHandle<()>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Bridge {
    pub async fn start(proxy: Proxy) -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|error| error.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let secret = random_hex(16).map_err(|error| error.to_string())?;
        // socks5h: the names of trackers are looked up by the proxy, not here.
        let url = format!("socks5h://rqbit:{secret}@127.0.0.1:{port}");
        let problem = Arc::new(Mutex::new(None));
        let seen = problem.clone();
        let task = tokio::spawn(async move {
            let mut tunnels = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok((client, _)) => {
                            let (proxy, secret, seen) = (proxy.clone(), secret.clone(), seen.clone());
                            tunnels.spawn(async move {
                                let _ = serve(client, &proxy, &secret, &seen).await;
                            });
                        }
                        // Out of file descriptors, for example.
                        Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                    },
                    Some(_) = tunnels.join_next() => {}
                }
            }
        });
        Ok(Self { url, problem, task })
    }

    /// What is wrong with the proxy, as of the last connection.
    pub fn problem(&self) -> Option<String> {
        locked(&self.problem).clone()
    }
}

/// One connection of rqbit.
async fn serve(
    mut client: TcpStream,
    proxy: &Proxy,
    secret: &str,
    problem: &Mutex<Option<String>>,
) -> std::io::Result<()> {
    let _ = client.set_nodelay(true);
    let Ok(Some(target)) = timeout(CONNECT, greet(&mut client, secret)).await? else {
        return Ok(());
    };
    let opened = tunnel(proxy, &target).await;
    *locked(problem) = match &opened {
        Err(Refused::Proxy(why)) => Some(why.clone()),
        _ => None,
    };
    let code = if opened.is_ok() { 0 } else { 5 };
    client.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    if let Ok(mut stream) = opened {
        copy_bidirectional(&mut client, &mut stream).await?;
    }
    Ok(())
}

/// The SOCKS5 greeting (RFC 1928 and 1929): where to connect to, or None when it is refused.
async fn greet(client: &mut TcpStream, secret: &str) -> std::io::Result<Option<String>> {
    if client.read_u8().await? != 5 {
        return Ok(None);
    }
    let methods = short(client).await?;
    if !methods.contains(&2) {
        client.write_all(&[5, 0xff]).await?;
        return Ok(None);
    }
    client.write_all(&[5, 2]).await?;
    client.read_u8().await?;
    let (_, password) = (short(client).await?, short(client).await?);
    let right = password == secret.as_bytes();
    client.write_all(&[1, u8::from(!right)]).await?;
    if !right {
        return Ok(None);
    }
    let mut request = [0; 4];
    client.read_exact(&mut request).await?;
    let host = match request {
        [5, 1, _, 1] => {
            let ip = Ipv4Addr::from(client.read_u32().await?);
            return Ok(Some(
                SocketAddr::from((ip, client.read_u16().await?)).to_string(),
            ));
        }
        [5, 1, _, 4] => {
            let ip = Ipv6Addr::from(client.read_u128().await?);
            return Ok(Some(
                SocketAddr::from((ip, client.read_u16().await?)).to_string(),
            ));
        }
        [5, 1, _, 3] => short(client).await?,
        _ => return Ok(None),
    };
    let port = client.read_u16().await?;
    // The name ends up in the request to the proxy.
    let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"-._".contains(byte);
    if host.is_empty() || !host.iter().all(plain) {
        return Ok(None);
    }
    Ok(Some(format!("{}:{port}", String::from_utf8_lossy(&host))))
}

/// A length of one byte and that many bytes.
async fn short(client: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0; client.read_u8().await?.into()];
    client.read_exact(&mut bytes).await?;
    Ok(bytes)
}
