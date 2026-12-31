//! Signing in with the user's browser, which has their passkeys.

use std::time::Duration;

use anyhow::{Context, Result};
use beamspeak_core::{Grant, PassProblem, parse_hex, sign_in_link};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use ureq::Agent;

const TIMEOUT: Duration = Duration::from_secs(8);
/// To find one's security key, or to make an account first.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
const MAX_REQUEST: usize = 16 * 1024;

/// Opens the account service in the browser and waits for a code from there.
/// The service sends codes for other keys than the one named to nobody.
pub async fn sign_in(accounts: &str, key: &str, alias: &str, invited: bool) -> Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let back = format!("http://{}/?code=", listener.local_addr()?);
    let link = sign_in_link(accounts, key, &back, &device_name(), alias, invited);
    if let Err(err) = open::that_detached(&link) {
        eprintln!("cannot open a browser ({err}); sign in here: {link}");
    }
    let code = async {
        loop {
            let (stream, _) = listener.accept().await?;
            // Browsers may open more connections than they use.
            if let Ok(Ok(Some(code))) = timeout(TIMEOUT, answer(stream)).await {
                return anyhow::Ok(code);
            }
        }
    };
    timeout(PATIENCE, code).await.context("nobody signed in")?
}

/// Reads one HTTP request, for the code in it.
async fn answer(mut stream: TcpStream) -> Result<Option<String>> {
    let mut request = Vec::new();
    while !request.windows(4).any(|end| end == b"\r\n\r\n") && request.len() < MAX_REQUEST {
        if stream.read_buf(&mut request).await? == 0 {
            break;
        }
    }
    let request = String::from_utf8_lossy(&request);
    let code = request
        .strip_prefix("GET /?code=")
        .and_then(|rest| rest.split_whitespace().next())
        .map(String::from);
    let (status, text) = match code {
        Some(_) => (
            "200 OK",
            "You are signed in. You can close this page and go back to BeamSpeak.",
        ),
        None => ("404 Not Found", "There is nothing here."),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>BeamSpeak</title>\
         <body style=\"background:#14161b;color:#e4e6eb;font:16px system-ui;text-align:center;\
         padding-top:30vh\">{text}"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
         Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        page.len()
    );
    stream.write_all((head + &page).as_bytes()).await?;
    stream.shutdown().await?;
    Ok(code)
}

fn device_name() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    match name.trim() {
        "" => "Desktop".into(),
        name => format!("Desktop {name}"),
    }
}

#[derive(Deserialize)]
struct Answer {
    pass: Option<String>,
    #[serde(default)]
    proofs: Vec<String>,
    issuer: Option<String>,
    #[serde(default)]
    prekeys: usize,
    #[serde(default)]
    name: String,
    error: Option<String>,
}

/// Asks for a pass for this key, linking it first if there is a code. Takes a
/// while.
pub fn get_pass(accounts: &str, key: &str, code: Option<&str>) -> Result<Grant, PassProblem> {
    let failed = |err: &dyn std::fmt::Display| PassProblem::Failed(err.to_string());
    let agent: Agent = Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let request = serde_json::json!({ "key": key, "code": code });
    let response = agent
        .post(format!("{accounts}/api/pass"))
        .content_type("text/plain")
        .send(request.to_string());
    let mut response = response.map_err(|err| failed(&err))?;
    if response.status().as_u16() == 403 {
        return Err(PassProblem::Blocked);
    }
    if response.status().is_client_error() && !matches!(response.status().as_u16(), 408 | 425 | 429)
    {
        return Err(PassProblem::SignedOut);
    }
    if !response.status().is_success() {
        return Err(failed(&response.status()));
    }
    let answer: Answer = response
        .body_mut()
        .read_json()
        .map_err(|err| failed(&err))?;
    let pass = answer.pass.as_deref().and_then(parse_hex);
    let name = answer.name;
    let issuer = answer
        .issuer
        .as_deref()
        .and_then(parse_hex)
        .and_then(|it| it.try_into().ok());
    let proofs = answer
        .proofs
        .iter()
        .filter_map(|it| parse_hex(it))
        .collect();
    pass.zip(issuer)
        .map(|(pass, issuer)| Grant {
            pass,
            proofs,
            name,
            issuer,
            prekeys: answer.prekeys,
        })
        .ok_or_else(|| PassProblem::Failed(answer.error.unwrap_or("no pass came back".into())))
}

/// Sends what a device signed to one of the service's addresses for that.
pub(crate) fn ask(accounts: &str, about: &str, request: &[u8]) -> Result<Vec<u8>, String> {
    let agent: Agent = Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let mut response = agent
        .post(format!("{accounts}/api/{about}"))
        .content_type("text/plain")
        .send(beamspeak_core::hex(request))
        .map_err(|err| err.to_string())?;
    let answer: serde_json::Value = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json()
        .map_err(|err| err.to_string())?;
    answer["answer"]
        .as_str()
        .and_then(parse_hex)
        .ok_or_else(|| {
            answer["error"]
                .as_str()
                .unwrap_or("the account service did not answer")
                .to_owned()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pass_denials_stop_but_temporary_outages_are_retryable() {
        for status in [400, 401, 403, 404, 408, 429, 503] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let accounts = format!("http://{}", listener.local_addr().unwrap());
            let client = tokio::task::spawn_blocking(move || get_pass(&accounts, "key", None));
            let (mut stream, _) = timeout(TIMEOUT, listener.accept()).await.unwrap().unwrap();
            let mut request = [0; 1024];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            let reply = format!("HTTP/1.1 {status} Error\r\nContent-Length: 0\r\n\r\n");
            stream.write_all(reply.as_bytes()).await.unwrap();
            let problem = client.await.unwrap().unwrap_err();
            match status {
                403 => assert_eq!(problem, PassProblem::Blocked),
                400 | 401 | 404 => assert_eq!(problem, PassProblem::SignedOut),
                _ => assert!(matches!(problem, PassProblem::Failed(_))),
            }
        }
    }

    #[tokio::test]
    async fn the_browser_brings_the_code() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        for (path, expected) in [("/favicon.ico", None), ("/?code=c0de", Some("c0de"))] {
            let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
            let browser = async {
                let mut stream = TcpStream::connect(address).await.unwrap();
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut answer = String::new();
                stream.read_to_string(&mut answer).await.unwrap();
                answer
            };
            let server = async { answer(listener.accept().await.unwrap().0).await };
            let (page, code) = tokio::join!(browser, server);
            assert_eq!(code.unwrap().as_deref(), expected);
            assert_eq!(page.contains("You are signed in"), expected.is_some());
        }
    }
}
