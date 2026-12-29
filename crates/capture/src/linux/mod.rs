//! Screens come through the desktop's portal, and both they and cameras through
//! PipeWire.

mod pixels;
mod stream;

use std::thread;

use ashpd::Error;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use beamspeak_core::ShareKind;
use beamspeak_native::Capture;
use futures_channel::oneshot;
use futures_util::StreamExt;
use futures_util::future::{Either, select};

use stream::Source;

pub async fn screen() -> Result<Option<Capture>, String> {
    match choose().await {
        Ok(capture) => capture.map(Some),
        Err(Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(Error::PortalNotFound(_)) => {
            Err("This desktop has no dialog for choosing a screen.".into())
        }
        Err(error) => Err(error.to_string()),
    }
}

pub async fn camera() -> Result<Capture, String> {
    let (mut capture, stop, ready) = stream::open(Source::Camera, ShareKind::Camera, None);
    capture.keep(stop);
    ready.await.map_err(|_| "There is no camera.")?;
    Ok(capture)
}

async fn choose() -> Result<Result<Capture, String>, Error> {
    let portal = Screencast::new().await?;
    let session = portal.create_session(Default::default()).await?;
    let (source, kind) = match ask(&portal, &session).await {
        Ok(chosen) => chosen,
        Err(error) => {
            let _ = session.close().await;
            return Err(error);
        }
    };
    let (over, is_over) = oneshot::channel::<()>();
    let (mut capture, stop, ready) = stream::open(source, kind, Some(over));
    capture.keep(stop.clone());
    // The desktop shows that something is shared until the session is closed,
    // and has a button of its own for ending it.
    thread::spawn(move || {
        futures_executor::block_on(async move {
            if let Ok(closed) = session.receive_closed().await {
                let closed = std::pin::pin!(closed.into_future());
                if let Either::Left(_) = select(closed, is_over).await {
                    drop(stop);
                    return;
                }
            }
            drop(stop);
            let _ = session.close().await;
        });
    });
    Ok(match ready.await {
        Ok(()) => Ok(capture),
        Err(_) => Err("The desktop sends no pictures of it.".into()),
    })
}

async fn ask(
    portal: &Screencast,
    session: &Session<Screencast>,
) -> Result<(Source, ShareKind), Error> {
    let modes = portal.available_cursor_modes().await;
    let has_cursor = modes.is_ok_and(|it| it.contains(CursorMode::EMBEDDED));
    let options = SelectSourcesOptions::default()
        .set_sources(SourceType::MONITOR | SourceType::WINDOW)
        .set_cursor_mode(has_cursor.then_some(CursorMode::EMBEDDED))
        .set_multiple(false)
        .set_persist_mode(PersistMode::DoNot);
    portal.select_sources(session, options).await?;
    let started = portal.start(session, None, Default::default()).await?;
    let streams = started.response()?;
    let chosen = streams.streams().first();
    let chosen = chosen.ok_or(Error::Response(ResponseError::Cancelled))?;
    let kind = match chosen.source_type() {
        Some(SourceType::WINDOW) => ShareKind::Window,
        _ => ShareKind::Screen,
    };
    let remote = portal
        .open_pipe_wire_remote(session, Default::default())
        .await?;
    Ok((Source::Portal(remote, chosen.pipe_wire_node_id()), kind))
}
