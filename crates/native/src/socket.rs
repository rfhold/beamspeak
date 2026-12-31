//! The WebSocket to the server.

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use beamspeak_protocol as pb;
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpStream, lookup_host};
use tokio::sync::mpsc;
use tokio::time::{interval, timeout};
use tokio_tungstenite::client_async_tls;
use tokio_tungstenite::tungstenite::Message as Frame;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const ADDRESS_TIMEOUT: Duration = Duration::from_secs(2);
const PING_INTERVAL: Duration = Duration::from_secs(5);
/// The connection is dead if not even pings are answered for this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

pub enum SocketEvent {
    Opened,
    Received(Vec<u8>),
    /// Always the last event.
    Closed(String),
}

/// Carries messages both ways until the connection ends.
pub async fn run(
    url: &str,
    outgoing: mpsc::UnboundedReceiver<Vec<u8>>,
    report: impl Fn(SocketEvent),
) {
    let reason = match connect(url, outgoing, &report).await {
        Ok(()) => "connection lost".into(),
        Err(err) => format!("{err:#}"),
    };
    report(SocketEvent::Closed(reason));
}

async fn connect(
    url: &str,
    mut outgoing: mpsc::UnboundedReceiver<Vec<u8>>,
    report: impl Fn(SocketEvent),
) -> Result<()> {
    // Dependencies enable several TLS backends, so rustls needs to be told.
    // This fails harmlessly if one was already chosen.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let connecting = timeout(CONNECT_TIMEOUT, async {
        let tcp = dial(url).await?;
        Ok(client_async_tls(url, tcp).await?)
    });
    let connected: Result<_> = connecting.await.context("the server did not respond")?;
    let (socket, _) = connected?;
    report(SocketEvent::Opened);

    let (mut sink, mut stream) = socket.split();
    let write = async {
        let mut ping = interval(PING_INTERVAL);
        loop {
            let frame = tokio::select! {
                Some(message) = outgoing.recv() => Frame::Binary(message.into()),
                _ = ping.tick() => Frame::Ping(Default::default()),
            };
            timeout(IDLE_TIMEOUT, sink.send(frame)).await??;
        }
    };
    let read = async {
        while let Some(frame) = timeout(IDLE_TIMEOUT, stream.next()).await? {
            if let Frame::Binary(message) = frame? {
                report(SocketEvent::Received(message.into()));
            }
        }
        Ok(())
    };
    tokio::select! {
        result = write => result,
        result = read => result,
    }
}

/// Tries every address that the name has, as some may be of machines that are
/// gone.
async fn dial(url: &str) -> Result<TcpStream> {
    let address =
        pb::connection_address(url).context("use wss:// or a local development server")?;
    let mut problem = anyhow!("the server has no address");
    for address in lookup_host(&address).await? {
        if url.starts_with("ws://") && !address.ip().is_loopback() {
            continue;
        }
        match timeout(ADDRESS_TIMEOUT, TcpStream::connect(address)).await {
            Ok(Ok(tcp)) => {
                tcp.set_nodelay(true)?;
                return Ok(tcp);
            }
            Ok(Err(err)) => problem = err.into(),
            Err(_) => problem = anyhow!("the server did not respond"),
        }
    }
    Err(problem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refuses_remote_plaintext_before_dialing() {
        let err = dial("ws://example.invalid").await.unwrap_err();
        assert!(err.to_string().contains("wss://"));
    }
}
