//! Decides which clipboard changes are worth storing.
use std::time::{Duration, Instant};

const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const IMAGES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];
/// Password managers add this type to copies that must not be recorded.
const SECRET: &str = "x-kde-passwordManagerHint";
/// KDE's own clipboard marks what it puts back after an app has closed.
const REFILL: &str = "application/x-kde-onlyReplaceEmpty";
/// Marks what this program put on the clipboard itself.
pub const OURS: &str = "application/x-teslerkit";
/// A clipboard manager that puts something back does so at once.
const REFILL_TIME: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq)]
pub struct Wanted {
    /// The type to ask the app for
    pub ask: String,
    /// The type to store it as
    pub store: String,
}

#[derive(Default)]
pub struct Filter {
    cleared: Option<Instant>,
}

impl Filter {
    /// The app that owned the clipboard is gone.
    pub fn cleared(&mut self, now: Instant) {
        self.cleared = Some(now);
    }

    /// When an app closes, a clipboard manager may offer the same content again, without the
    /// secret marker and with another app in front. The original was already stored or skipped
    /// on purpose, so the second offer must never be stored.
    pub fn offered(&mut self, types: &[String], now: Instant) -> Option<Wanted> {
        let has = |name: &str| types.iter().any(|t| t == name);
        let refill = self.cleared.take().is_some_and(|t| now.duration_since(t) < REFILL_TIME);
        if refill || has(SECRET) || has(REFILL) || has(OURS) {
            return None;
        }
        if let Some(text) = TEXT.into_iter().find(|t| has(t)) {
            return Some(Wanted { ask: text.into(), store: "text/plain".into() });
        }
        let image = IMAGES.into_iter().find(|t| has(t))?;
        Some(Wanted { ask: image.into(), store: image.into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn prefers_text_and_knows_images() {
        let mut f = Filter::default();
        let now = Instant::now();
        let got = f.offered(&types(&["image/png", "text/plain", "UTF8_STRING"]), now).unwrap();
        assert_eq!((got.ask.as_str(), got.store.as_str()), ("UTF8_STRING", "text/plain"));
        assert_eq!(f.offered(&types(&["text/html", "image/png"]), now).unwrap().store, "image/png");
        assert_eq!(f.offered(&types(&["text/uri-list"]), now), None);
    }

    #[test]
    fn never_stores_secrets_refills_or_its_own() {
        let mut f = Filter::default();
        let now = Instant::now();
        for mark in [SECRET, REFILL, OURS] {
            assert_eq!(f.offered(&types(&["text/plain", mark]), now), None, "{mark}");
        }
        f.cleared(now);
        assert_eq!(f.offered(&types(&["text/plain"]), now + Duration::from_millis(20)), None);
        // Only what follows directly is a refill.
        assert!(f.offered(&types(&["text/plain"]), now + Duration::from_millis(30)).is_some());
        f.cleared(now);
        assert!(f.offered(&types(&["text/plain"]), now + Duration::from_secs(1)).is_some());
    }
}
