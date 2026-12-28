use super::*;
use beamspeak_core::{Status, hex};
use beamspeak_native::synthetic::ToneAudio;
use serde_json::{Value, json};
use tokio::sync::oneshot;

fn sign_in(accounts: &str, key: &[u8], file: &Path) -> Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .build()
        .into();
    let post = |path, input: Value| -> Result<Value> {
        let body = agent
            .post(format!("{accounts}api/{path}"))
            .content_type("application/json")
            .send(input.to_string())?
            .body_mut()
            .read_to_vec()?;
        Ok(serde_json::from_slice(&body)?)
    };
    let code = std::fs::read_to_string(file)?;
    let session = post("review", json!({"code":code.trim()}))?;
    let callback = "io.beamspeak:/signed-in?code=";
    let reply = post(
        "approve",
        json!({
            "session":session["session"], "key":hex(key), "device":"Test", "return":callback
        }),
    )?;
    let once = reply["go"].as_str().and_then(|s| s.strip_prefix(callback));
    Ok(once.context("no callback")?.into())
}

#[tokio::test]
async fn a_reviewer_hears_robin_without_a_microphone() -> Result<()> {
    let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
    let options = Options { port, seconds: 90 };
    let (ready, start) = oneshot::channel();
    let dir = tempfile::tempdir()?;
    let service = serve(options, dir.path(), move |url, _, accounts, file| {
        let _ = ready.send((url.to_owned(), accounts.to_owned(), file.to_owned()));
    });
    let exercise = async {
        let (url, accounts, file) = start.await?;
        let identity = Identity::generate()?;
        let key = identity.public_key();
        let (sound, recorder) = ToneAudio::new(0.0);
        let mut client = connect(&url, "Reviewer", identity, Box::new(sound))?;
        client
            .state
            .wait_for(|s| matches!(s.status, Status::SignIn(_)))
            .await?;
        let code = tokio::task::spawn_blocking(move || sign_in(&accounts, &key, &file)).await??;
        client.signed_in(code);
        client.state.wait_for(|s| s.is_online()).await?;
        let robin = loop {
            if let Talk::Chat(chat) = client.chat.recv().await.context("stopped")?
                && let Entry::Message { user, .. } = chat.entry
            {
                break user;
            }
        };
        client.update(move |c| c.contact(ContactAction::Ask(robin)));
        client
            .state
            .wait_for(|s| !s.directs.is_empty() && !s.contacts.people.is_empty())
            .await?;
        client.update(|c| {
            c.set_muted(true);
            c.open_direct(&["Robin".into()]);
        });
        client
            .phone
            .wait_for(|phone| {
                phone
                    .as_ref()
                    .is_some_and(|s| s.is_online() && s.keep.is_some())
            })
            .await?;
        client.update(|c| c.set_call(true));
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let heard = recorder.take();
            if (heard.hz - 500.0).abs() < 20.0 && heard.left > 0.005 {
                return Ok(());
            }
        }
    };
    tokio::select! {
        result = service => { result?; bail!("review ended before a tone arrived") },
        result = exercise => result,
    }
}
