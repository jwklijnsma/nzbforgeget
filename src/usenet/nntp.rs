//! A small NNTP client: log in and fetch article bodies.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufStream};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};

use crate::settings::{Server, Settings};

/// The provider is a third party: one article may not take more memory than this.
const MAX_ARTICLE: usize = 32 << 20;

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub struct Nntp {
    stream: BufStream<Box<dyn Stream>>,
    wait: Duration,
}

fn fail(message: impl Into<String>) -> std::io::Error {
    std::io::Error::other(message.into())
}

static TLS: LazyLock<Result<Arc<ClientConfig>, String>> = LazyLock::new(|| {
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    Ok(Arc::new(
        ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
});

/// A connection that is logged in.
pub async fn connect(settings: &Settings) -> std::io::Result<Nntp> {
    let server = settings
        .server
        .as_ref()
        .ok_or_else(|| fail("NNTP_HOST is not set"))?;
    timeout(settings.connect_timeout, open(server, settings.timeout)).await?
}

async fn open(server: &Server, wait: Duration) -> std::io::Result<Nntp> {
    let tcp = TcpStream::connect((server.host.as_str(), server.port)).await?;
    tcp.set_nodelay(true)?;
    let stream: Box<dyn Stream> = if server.tls {
        let config = TLS.clone().map_err(fail)?;
        let name =
            ServerName::try_from(server.host.clone()).map_err(|error| fail(error.to_string()))?;
        Box::new(TlsConnector::from(config).connect(name, tcp).await?)
    } else {
        Box::new(tcp)
    };
    let mut client = Nntp {
        stream: BufStream::with_capacity(1 << 16, 1 << 12, stream),
        wait,
    };
    let (code, message) = client.status().await?;
    if code != 200 && code != 201 {
        return Err(fail(format!("server refused connection: {code} {message}")));
    }
    if !server.user.is_empty() {
        let (mut code, _) = client
            .command(&format!("AUTHINFO USER {}", server.user))
            .await?;
        if code == 381 {
            (code, _) = client
                .command(&format!("AUTHINFO PASS {}", server.password))
                .await?;
        }
        if code != 281 {
            return Err(fail("NNTP authentication failed"));
        }
    }
    Ok(client)
}

impl Nntp {
    async fn status(&mut self) -> std::io::Result<(u16, String)> {
        let mut line = Vec::new();
        let mut reader = (&mut self.stream).take(4096);
        timeout(self.wait, reader.read_until(b'\n', &mut line)).await??;
        if !line.ends_with(b"\n") {
            return Err(fail("connection closed"));
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        let code = text.get(..3).and_then(|code| code.parse().ok());
        let code = code.ok_or_else(|| fail("unexpected reply"))?;
        Ok((code, text.get(4..).unwrap_or_default().to_string()))
    }

    async fn command(&mut self, command: &str) -> std::io::Result<(u16, String)> {
        // One command per line: a CR or LF in a value would start a second command.
        if command.contains(['\r', '\n', '\0']) {
            return Err(fail("control character in NNTP command"));
        }
        let line = format!("{command}\r\n");
        timeout(self.wait, self.stream.write_all(line.as_bytes())).await??;
        timeout(self.wait, self.stream.flush()).await??;
        self.status().await
    }

    /// The body of an article into `into`, as the server sent it but without the closing dot.
    /// False when the server no longer has the article.
    pub async fn body(&mut self, msgid: &str, into: &mut Vec<u8>) -> std::io::Result<bool> {
        into.clear();
        let (code, message) = self.command(&format!("BODY <{msgid}>")).await?;
        match code {
            222 => {}
            430 | 423 | 451 => return Ok(false),
            _ => return Err(fail(format!("BODY: {code} {message}"))),
        }
        loop {
            let chunk = timeout(self.wait, self.stream.fill_buf()).await??;
            if chunk.is_empty() {
                return Err(fail("connection closed inside an article"));
            }
            let read = chunk.len();
            into.extend_from_slice(chunk);
            self.stream.consume(read);
            if into.ends_with(b"\r\n.\r\n") {
                into.truncate(into.len() - 3);
                return Ok(true);
            }
            if into == b".\r\n" {
                into.clear();
                return Ok(true);
            }
            if into.len() > MAX_ARTICLE {
                return Err(fail("article is too large"));
            }
        }
    }

    pub async fn quit(mut self) {
        let _ = timeout(Duration::from_secs(2), self.command("QUIT")).await;
    }
}
