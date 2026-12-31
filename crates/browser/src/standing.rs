//! Finding out what a server wants from the user before they connect.

use std::time::Duration;

use beamspeak_core::{PassProblem, accounts_in, greeting, hex};
use gloo_timers::future::sleep;
use tokio::sync::mpsc;
use wasm_bindgen_futures::spawn_local;

use crate::sign_in::get_pass;
use crate::socket::{Socket, SocketEvent};

const PATIENCE: Duration = Duration::from_secs(5);

/// How the user stands with a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// It has no accounts.
    Open,
    /// They have to sign in at this service first.
    SignedOut(String),
    /// As the account of this name. Empty if it has no name of its own yet.
    SignedIn(String),
}

/// Asks the server at `url` and its account service about the user with this
/// public key. `None` if either does not answer.
pub async fn look_up(url: &str, key: &[u8; 32]) -> Option<Standing> {
    let (sender, mut events) = mpsc::unbounded_channel();
    let report = sender.clone();
    let socket = Socket::open(url, move |event| {
        let _ = report.send(Some(event));
    });
    let socket = socket.ok()?;
    spawn_local(async move {
        sleep(PATIENCE).await;
        let _ = sender.send(None);
    });
    let accounts = loop {
        match events.recv().await?? {
            SocketEvent::Opened => socket.send(&greeting(key)),
            SocketEvent::Received(answer) => {
                if let Some(accounts) = accounts_in(&answer, url) {
                    break accounts;
                }
            }
            SocketEvent::Closed => return None,
        }
    };
    drop(socket);
    if accounts.is_empty() {
        return Some(Standing::Open);
    }
    match get_pass(&accounts, &hex(key), None).await {
        Ok(grant) => Some(Standing::SignedIn(grant.name)),
        Err(PassProblem::SignedOut) => Some(Standing::SignedOut(accounts)),
        Err(PassProblem::Blocked | PassProblem::Failed(_)) => None,
    }
}
