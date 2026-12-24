//! The WebSocket to the server.

use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio::time::{interval, timeout};
use tokio_tungstenite::tungstenite::Message as Frame;
use tokio_tungstenite::{MaybeTlsStream, connect_async};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(10);
/// The connection is dead if not even pings are answered for this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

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
    let connecting = timeout(CONNECT_TIMEOUT, connect_async(url));
    let (socket, _) = connecting.await.context("the server did not respond")??;
    if let MaybeTlsStream::Plain(tcp) = socket.get_ref() {
        tcp.set_nodelay(true)?;
    }
    report(SocketEvent::Opened);

    let (mut sink, mut stream) = socket.split();
    let write = async {
        let mut ping = interval(PING_INTERVAL);
        loop {
            let frame = tokio::select! {
                Some(message) = outgoing.recv() => Frame::Binary(message.into()),
                _ = ping.tick() => Frame::Ping(Default::default()),
            };
            sink.send(frame).await?;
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
