use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

/// Tiny ephemeral HTTP/1.1 static asset server bound to `127.0.0.1:0`. A route's content type
/// may carry extra response header lines after `\r\n` (e.g. `Set-Cookie`).
pub struct EphemeralServer {
    pub base_url: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    log: Arc<Mutex<Vec<RequestLog>>>,
}

/// One request the server received.
#[derive(Debug, Clone)]
pub struct RequestLog {
    pub path: String,
    pub cookie: Option<String>,
}

impl EphemeralServer {
    pub async fn start(routes: HashMap<String, (String, Vec<u8>)>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base_url = format!("http://{addr}");
        let routes = Arc::new(routes);
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let log: Arc<Mutex<Vec<RequestLog>>> = Arc::default();
        let conn_log = log.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accept_res = listener.accept() => {
                        let Ok((stream, _)) = accept_res else {
                            continue;
                        };
                        let routes = routes.clone();
                        let log = conn_log.clone();
                        tokio::spawn(async move {
                            let _ = handle_conn(stream, routes, log).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            base_url,
            shutdown_tx: Some(shutdown_tx),
            log,
        })
    }

    /// Requests received so far.
    pub fn requests(&self) -> Vec<RequestLog> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }

    pub fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for EphemeralServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

async fn handle_conn(
    mut stream: TcpStream,
    routes: Arc<HashMap<String, (String, Vec<u8>)>>,
    log: Arc<Mutex<Vec<RequestLog>>>,
) -> std::io::Result<()> {
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf).await?;
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");
    let cookie = req
        .lines()
        .find_map(|l| l.strip_prefix("Cookie: ").or_else(|| l.strip_prefix("cookie: ")))
        .map(|c| c.trim().to_string());
    if let Ok(mut l) = log.lock() {
        l.push(RequestLog { path: path.to_string(), cookie });
    }

    if method == "OPTIONS" || path == "/favicon.ico" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    if let Some((content_type, body)) = routes.get(path) {
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        if method != "HEAD" {
            stream.write_all(body).await?;
        }
    } else {
        let body = b"Not Found";
        let header = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        if method != "HEAD" {
            stream.write_all(body).await?;
        }
    }
    let _ = stream.flush().await;
    Ok(())
}
