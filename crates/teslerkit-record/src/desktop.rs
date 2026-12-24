//! Talks to the rest of the desktop: the stop button, notifications and the history.
use anyhow::{Context, Result};
use futures_util::StreamExt;
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use zbus::{interface, Connection};

/// Set once the recording should end, whoever asked for it.
#[derive(Clone, Default)]
pub struct StopFlag(Arc<AtomicBool>);

impl StopFlag {
    /// Returns whether it was already set.
    pub fn set(&self) -> bool {
        self.0.swap(true, Ordering::Relaxed)
    }
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

struct Recorder(StopFlag);

#[interface(name = "dev.teslerkit.Recorder1")]
impl Recorder {
    fn stop(&self) {
        self.0.set();
    }
}

const NAME: &str = "dev.teslerkit.Recorder";

pub async fn connect() -> Result<Connection> {
    Connection::session().await.context("no desktop session")
}

pub async fn is_recording(bus: &Connection) -> Result<bool> {
    let bus = zbus::fdo::DBusProxy::new(bus).await?;
    Ok(bus.name_has_owner(NAME.try_into()?).await?)
}

/// Holding the name is what shows the stop button, and it allows one recording at a time.
pub async fn announce(bus: &Connection, stop: StopFlag) -> Result<()> {
    bus.object_server().at("/dev/teslerkit/Recorder", Recorder(stop)).await?;
    let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
    bus.request_name_with_flags(NAME, flags)
        .await
        .context("a recording is already running")?;
    Ok(())
}

pub async fn withdraw(bus: &Connection) {
    let _ = bus.release_name(NAME).await;
}

const NOTIFY: (&str, &str) = ("org.freedesktop.Notifications", "/org/freedesktop/Notifications");

pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

async fn send(bus: &Connection, title: &str, body: &str, actions: &[&str]) -> Result<u32> {
    let hints = std::collections::HashMap::<&str, zbus::wire::Variant<'_>>::new();
    let body = body.replace('&', "&amp;").replace('<', "&lt;");
    let args = ("TeslerKit", 0u32, "camera-video", title, body, actions, hints, -1i32);
    let reply = bus.call_method(Some(NOTIFY.0), NOTIFY.1, Some(NOTIFY.0), "Notify", &args).await?;
    Ok(reply.body().deserialize()?)
}

pub async fn notify(bus: &Connection, title: &str, body: &str) {
    show(bus, title, body).await;
}

/// Shows a hint until it is hidden again. A stuck notification service must not hold up a recording.
pub async fn show(bus: &Connection, title: &str, body: &str) -> Option<u32> {
    tokio::time::timeout(PATIENCE, send(bus, title, body, &[])).await.ok()?.ok()
}

pub async fn hide(bus: &Connection, id: u32) {
    let id = (id,);
    let close = bus.call_method(Some(NOTIFY.0), NOTIFY.1, Some(NOTIFY.0), "CloseNotification", &id);
    let _ = tokio::time::timeout(PATIENCE, close).await;
}

/// Shows a notification with one button. Returns whether it was pressed within a minute.
pub async fn ask(bus: &Connection, title: &str, body: &str, button: &str) -> Result<bool> {
    let proxy = zbus::Proxy::new(bus, NOTIFY.0, NOTIFY.1, NOTIFY.0).await?;
    let mut pressed = proxy.receive_signal("ActionInvoked").await?;
    let mut closed = proxy.receive_signal("NotificationClosed").await?;
    let id = send(bus, title, body, &["yes", button]).await?;
    let answer = async {
        loop {
            tokio::select! {
                biased;
                Some(m) = pressed.next() => {
                    if m.body().deserialize::<(u32, String)>()? == (id, "yes".into()) {
                        return Ok(true);
                    }
                }
                Some(m) = closed.next() => {
                    if m.body().deserialize::<(u32, u32)>()?.0 == id {
                        return Ok(false);
                    }
                }
                else => return Ok(false),
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(60), answer).await.unwrap_or(Ok(false))
}

async fn daemon<B>(bus: &Connection, method: &str, body: &B) -> Result<()>
where
    B: zbus::export::serde::Serialize + zbus::wire::DynamicType,
{
    bus.call_method(
        Some("dev.teslerkit.Daemon"),
        "/dev/teslerkit/Daemon",
        Some("dev.teslerkit.Daemon1"),
        method,
        body,
    )
    .await?;
    Ok(())
}

pub async fn add_file(bus: &Connection, path: &Path) -> Result<()> {
    daemon(bus, "AddFile", &(path.to_str().context("path is not UTF-8")?, "Recording")).await
}

pub async fn add_image(bus: &Connection, data: Vec<u8>) -> Result<()> {
    daemon(bus, "AddItem", &("image/png", "Screenshot", data)).await
}
