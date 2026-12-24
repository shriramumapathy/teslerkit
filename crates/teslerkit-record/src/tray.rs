//! The red recording indicator in the system tray. On GNOME the extension shows one instead.
//! Bars and panels that have no tray show nothing; there the panel's stop button remains.
use crate::desktop::{StopFlag, PATIENCE};
use std::time::{Duration, Instant};
use zbus::{interface, object_server::SignalEmitter, Connection};

const PATH: &str = "/StatusNotifierItem";
type Picture = (i32, i32, Vec<u8>);

struct Indicator {
    stop: StopFlag,
    since: Instant,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl Indicator {
    /// A click on it.
    fn activate(&self, _x: i32, _y: i32) {
        self.stop.set();
    }
    // Hosts call these for the other buttons, and some complain if they are missing.
    fn context_menu(&self, _x: i32, _y: i32) {}
    fn secondary_activate(&self, _x: i32, _y: i32) {}
    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }
    #[zbus(property)]
    fn id(&self) -> &str {
        "teslerkit-recording"
    }
    #[zbus(property)]
    fn title(&self) -> &str {
        "TeslerKit is recording"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }
    /// Empty, so that hosts use the picture. Icon themes do not agree on a red one.
    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<Picture> {
        [22, 24, 32, 48, 64].map(stop_button).into()
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<Picture>, String, String) {
        let text = format!("Recording {}", clock(self.since.elapsed()));
        (String::new(), Vec::new(), text, "Click to stop".into())
    }
    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Shows the indicator until `hide` is called or the program ends.
pub async fn show(bus: Connection, stop: StopFlag) {
    let extension = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if extension.split(':').any(|d| d.eq_ignore_ascii_case("GNOME")) {
        return;
    }
    if !matches!(tokio::time::timeout(PATIENCE, register(&bus, stop)).await, Ok(Ok(()))) {
        return;
    }
    let Ok(emitter) = SignalEmitter::new(&bus, PATH) else { return };
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _ = Indicator::new_tool_tip(&emitter).await;
    }
}

pub async fn hide(bus: &Connection) {
    let _ = bus.object_server().remove::<Indicator, _>(PATH).await;
    let _ = bus.release_name(name()).await;
}

fn name() -> String {
    format!("org.kde.StatusNotifierItem-{}-1", std::process::id())
}

async fn register(bus: &Connection, stop: StopFlag) -> zbus::Result<()> {
    bus.object_server().at(PATH, Indicator { stop, since: Instant::now() }).await?;
    bus.request_name(name()).await?;
    let watcher = "org.kde.StatusNotifierWatcher";
    bus.call_method(Some(watcher), "/StatusNotifierWatcher", Some(watcher), "RegisterStatusNotifierItem", &name())
        .await?;
    Ok(())
}

fn clock(time: Duration) -> String {
    let s = time.as_secs();
    if s < 3600 {
        format!("{}:{:02}", s / 60, s % 60)
    } else {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    }
}

/// A white square on a red disc, as ARGB bytes.
fn stop_button(size: i32) -> Picture {
    let half = f64::from(size) / 2.0;
    let mut bytes = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (f64::from(x) + 0.5 - half, f64::from(y) + 0.5 - half);
            // How much of the pixel is inside, for a smooth edge.
            let disc = (half * 0.92 - dx.hypot(dy) + 0.5).clamp(0.0, 1.0);
            let white = dx.abs().max(dy.abs()) < half * 0.34;
            let colour = if white { [255, 255, 255] } else { [224, 27, 36] };
            bytes.push((disc * 255.0) as u8);
            bytes.extend(colour);
        }
    }
    (size, size, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_the_time() {
        assert_eq!(clock(Duration::from_secs(5)), "0:05");
        assert_eq!(clock(Duration::from_secs(3725)), "1:02:05");
    }

    #[test]
    fn draws_a_red_disc_with_a_white_square() {
        let (w, h, bytes) = stop_button(24);
        let at = |x: usize, y: usize| &bytes[(y * 24 + x) * 4..][..4];
        assert_eq!((w * h * 4) as usize, bytes.len());
        assert_eq!(at(0, 0)[0], 0);
        assert_eq!(at(12, 12), [255, 255, 255, 255]);
        assert_eq!(at(12, 3), [255, 224, 27, 36]);
    }
}
