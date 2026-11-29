use anyhow::{Context, Result};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    time::{Duration, timeout},
};
use tracing::{info, warn};

#[derive(Default)]
pub struct HealthState {
    source_ready: AtomicBool,
    pulsar_ready: AtomicBool,
}

impl HealthState {
    pub fn set_source_ready(&self, ready: bool) {
        self.source_ready.store(ready, Ordering::Release);
    }

    pub fn set_pulsar_ready(&self, ready: bool) {
        self.pulsar_ready.store(ready, Ordering::Release);
    }

    pub fn is_ready(&self) -> bool {
        self.source_ready.load(Ordering::Acquire) && self.pulsar_ready.load(Ordering::Acquire)
    }
}

pub async fn serve(
    listener: TcpListener,
    state: Arc<HealthState>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    info!(address = %listener.local_addr()?, "Health endpoint listening");

    loop {
        tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        if let Err(err) = respond(stream, &state).await {
                            warn!(error = %err, "Health endpoint request failed");
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "Health endpoint accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }
}

async fn respond(mut stream: TcpStream, state: &HealthState) -> Result<()> {
    let mut request_line = Vec::with_capacity(128);
    timeout(Duration::from_millis(500), async {
        loop {
            let mut byte = [0_u8; 1];
            if stream.read(&mut byte).await? == 0 || byte[0] == b'\n' {
                break;
            }
            if byte[0] != b'\r' {
                if request_line.len() == 512 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "health request line exceeds 512 bytes",
                    ));
                }
                request_line.push(byte[0]);
            }
        }
        Ok::<_, std::io::Error>(())
    })
    .await
    .context("Timed out reading health request")??;
    let request_line = String::from_utf8_lossy(&request_line);
    let mut request_parts = request_line.lines().next().map(str::split_whitespace);
    let method = request_parts.as_mut().and_then(Iterator::next);
    let path = request_parts.as_mut().and_then(Iterator::next);

    let (status, body) = match (method, path) {
        (Some("GET"), Some("/livez")) => ("200 OK", "ok\n"),
        (Some("GET"), Some("/readyz")) if state.is_ready() => ("200 OK", "ready\n"),
        (Some("GET"), Some("/readyz")) => ("503 Service Unavailable", "not ready\n"),
        (Some("GET"), Some(_)) => ("404 Not Found", "not found\n"),
        (Some(_), Some(_)) => ("405 Method Not Allowed", "method not allowed\n"),
        _ => ("400 Bad Request", "bad request\n"),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    timeout(
        Duration::from_millis(500),
        stream.write_all(response.as_bytes()),
    )
    .await
    .context("Timed out writing health response")??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{HealthState, respond};
    use std::sync::Arc;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    #[test]
    fn readiness_requires_both_pulsar_and_source() {
        let state = HealthState::default();
        assert!(!state.is_ready());

        state.set_pulsar_ready(true);
        assert!(!state.is_ready());

        state.set_source_ready(true);
        assert!(state.is_ready());

        state.set_source_ready(false);
        assert!(!state.is_ready());
    }

    #[tokio::test]
    async fn readiness_endpoint_reports_unready_until_both_dependencies_are_ready() {
        let state = Arc::new(HealthState::default());
        assert!(
            request(state.clone(), "GET /readyz HTTP/1.1\r\n")
                .await
                .starts_with("HTTP/1.1 503")
        );

        state.set_pulsar_ready(true);
        state.set_source_ready(true);
        assert!(
            request(state, "GET /readyz HTTP/1.1\r\n")
                .await
                .starts_with("HTTP/1.1 200")
        );
    }

    async fn request(state: Arc<HealthState>, request: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            respond(stream, &state).await.unwrap();
        });

        let mut client = TcpStream::connect(address).await.unwrap();
        for byte in request.bytes() {
            client.write_all(&[byte]).await.unwrap();
        }
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        server.await.unwrap();
        String::from_utf8(response).unwrap()
    }
}
