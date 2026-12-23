//! Everything that needs the user's permission goes through the desktop portal.
use crate::{desktop::StopFlag, pipeline::Screen};
use anyhow::{Context, Result};
use ashpd::desktop::{
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    screenshot::Screenshot,
    PersistMode, Session,
};
use futures_util::StreamExt;
use std::path::PathBuf;

pub struct Active {
    _proxy: Screencast,
    session: Session<Screencast>,
}

pub async fn pick_screen() -> Result<(Screen, Active)> {
    let proxy = Screencast::new().await.context("screen sharing portal is not available")?;
    let session = proxy.create_session(Default::default()).await?;
    proxy
        .select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_cursor_mode(CursorMode::EMBEDDED)
                .set_sources(SourceType::MONITOR | SourceType::WINDOW)
                .set_multiple(false)
                .set_persist_mode(PersistMode::DoNot),
        )
        .await?;
    let response = proxy
        .start(&session, None, Default::default())
        .await?
        .response()
        .context("screen sharing was cancelled")?;
    let stream = response.streams().first().context("nothing was selected")?;
    let node = stream.pipe_wire_node_id();
    let fd = Some(proxy.open_pipe_wire_remote(&session, Default::default()).await?);
    let size_fd = Some(proxy.open_pipe_wire_remote(&session, Default::default()).await?);
    Ok((Screen { node, fd, size_fd }, Active { _proxy: proxy, session }))
}

/// Stops the recording when sharing ends from outside: the desktop's own stop button, or the
/// recorded window being closed. Otherwise the last picture would be recorded forever.
pub async fn stop_when_closed(active: Active, stop: StopFlag) {
    if let Ok(mut closed) = active.session.receive_closed().await {
        closed.next().await;
        stop.set();
    }
    // Keeps the session open for as long as the process runs.
    std::future::pending::<()>().await;
}

/// Lets the user pick an area, window or screen. Returns None if they cancel.
pub async fn screenshot() -> Result<Option<PathBuf>> {
    let request = Screenshot::request().interactive(true).send().await?;
    let shot = match request.response() {
        Ok(shot) => shot,
        Err(ashpd::Error::Response(_)) => return Ok(None),
        Err(e) => return Err(e).context("could not take a screenshot"),
    };
    let file = gst::glib::filename_from_uri(shot.uri().as_str())?.0;
    Ok(Some(file))
}
