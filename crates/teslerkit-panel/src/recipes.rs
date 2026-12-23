//! Saved conversions, run with one click.
use crate::convert::{self, Kind};
use gtk::{gio, prelude::*};
use std::path::PathBuf;

const SCHEMA: &str = "dev.teslerkit.convert";
const KEY: &str = "recipes";

#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub name: String,
    /// Options for teslerkit-convert
    pub args: Vec<String>,
    /// Put the result on the clipboard
    pub copy: bool,
}

fn settings() -> Option<gio::Settings> {
    // Creating settings for a missing schema aborts the program, so look first.
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

pub fn all() -> Vec<Recipe> {
    let stored: Vec<(String, Vec<String>, bool)> =
        settings().and_then(|s| s.value(KEY).get()).unwrap_or_default();
    stored.into_iter().map(|(name, args, copy)| Recipe { name, args, copy }).collect()
}

fn store(recipes: Vec<Recipe>) -> bool {
    let value: Vec<_> = recipes.into_iter().map(|r| (r.name, r.args, r.copy)).collect();
    let done = settings().is_some_and(|s| s.set_value(KEY, &value.to_variant()).is_ok());
    gio::Settings::sync();
    done
}

/// Adds a recipe, or replaces the one with the same name.
pub fn save(new: Recipe) -> bool {
    store(with(all(), new))
}

fn with(mut list: Vec<Recipe>, new: Recipe) -> Vec<Recipe> {
    match list.iter_mut().find(|r| r.name == new.name) {
        Some(old) => *old = new,
        None => list.push(new),
    }
    list
}

pub fn remove(name: &str) -> bool {
    store(all().into_iter().filter(|r| r.name != name).collect())
}

pub fn find(name: &str) -> Option<Recipe> {
    all().into_iter().find(|r| r.name == name)
}

/// The recipes that make sense for all of `files`.
pub fn fitting(files: &[PathBuf]) -> Vec<Recipe> {
    let Some(kind) = convert::common_kind(files) else { return Vec::new() };
    all().into_iter().filter(|r| r.fits(kind, files)).collect()
}

impl Recipe {
    fn option(&self, name: &str) -> Option<&str> {
        self.args.iter().find_map(|a| a.strip_prefix(name)?.strip_prefix('='))
    }

    fn fits(&self, kind: Kind, files: &[PathBuf]) -> bool {
        let Some(target) = self.option("--to") else { return false };
        // Making a PDF and making it smaller are different wishes. Only the second has a level.
        if target == "pdf" && (kind == Kind::Pdf) != self.option("--level").is_some() {
            return false;
        }
        convert::choices(kind, files).iter().any(|c| c.0 == target)
    }

    /// What it does in a few words. Copying only works for a single file.
    pub fn summary(&self, single: bool) -> String {
        let target = self.option("--to").unwrap_or_default();
        let mut parts = vec![convert::label(target).to_owned()];
        if let Some(side) = self.option("--resize") {
            parts.push(format!("up to {side} pixels"));
        }
        if let Some(megabytes) = self.option("--fit") {
            parts.push(format!("under {megabytes} MB"));
        }
        if let Some(quality) = self.option("--quality") {
            parts.push(format!("quality {quality}"));
        }
        if let Some(level) = self.option("--level") {
            parts.push(convert::level_label(level).to_lowercase());
        }
        if self.args.iter().any(|a| a == "--strip") {
            parts.push("no camera details".into());
        }
        if self.copy && single {
            parts.push("copied".into());
        }
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(name: &str, args: &[&str]) -> Recipe {
        Recipe { name: name.into(), args: args.iter().map(|a| a.to_string()).collect(), copy: true }
    }

    #[test]
    fn appear_only_where_they_work() {
        let fits = |args: &[&str], names: &[&str]| {
            let files: Vec<_> = names.iter().map(PathBuf::from).collect();
            convert::common_kind(&files).is_some_and(|k| recipe("x", args).fits(k, &files))
        };
        assert!(fits(&["--to=webp"], &["a.png", "b.jpg"]));
        assert!(!fits(&["--to=webp"], &["a.png", "b.mp4"]));
        assert!(!fits(&["--to=webp"], &["a.mp4"]));
        assert!(fits(&["--to=mp3"], &["a.mp4"]) && fits(&["--to=mp3"], &["a.wav"]));
        assert!(fits(&["--to=pdf"], &["a.docx"]) && !fits(&["--to=pdf"], &["a.pdf"]));
        let smaller = &["--to=pdf", "--level=small"];
        assert!(fits(smaller, &["a.pdf"]) && !fits(smaller, &["a.docx"]));
        assert!(!fits(&["--to=docx"], &["a.docx"]));
        assert!(!fits(&["--quality=3"], &["a.png"]) && !fits(&["--to=webp"], &[]));
    }

    #[test]
    fn describes_itself() {
        let r = recipe("x", &["--to=webp", "--quality=80", "--resize=1600", "--strip"]);
        assert_eq!(r.summary(true), "WebP, up to 1600 pixels, quality 80, no camera details, copied");
        assert_eq!(recipe("x", &["--to=mp4", "--fit=10"]).summary(false), "MP4, under 10 MB");
        assert_eq!(recipe("x", &["--to=mp3", "--level=high"]).summary(false), "MP3, high");
    }

    #[test]
    fn same_name_replaces() {
        let list = with(vec![recipe("a", &["--to=png"]), recipe("b", &["--to=png"])], recipe("a", &["--to=jpg"]));
        assert_eq!(list, [recipe("a", &["--to=jpg"]), recipe("b", &["--to=png"])]);
        assert_eq!(with(list, recipe("c", &["--to=jpg"])).len(), 3);
    }
}
