//! Screenshot and record buttons. The work happens in teslerkit-record, which outlives the panel.
use crate::service;
use adw::prelude::*;
use gtk::{gio, glib};
use std::{fs, path::Path, process::Command};

const SCHEMA: &str = "dev.teslerkit.recording";
const CORNERS: [(&str, &str); 4] = [
    ("bottom-right", "Bottom right"),
    ("bottom-left", "Bottom left"),
    ("top-right", "Top right"),
    ("top-left", "Top left"),
];
const SIZES: [(&str, &str); 3] = [("small", "Small"), ("medium", "Medium"), ("large", "Large")];

pub fn start(args: &[String]) -> std::io::Result<()> {
    Command::new("teslerkit-record").args(args).spawn().map(|_| ())
}

/// A finished recording is an MP4, so a leftover MKV means one was cut off.
pub fn recover_if_needed() {
    let dir = glib::user_special_dir(glib::UserDirectory::Videos)
        .unwrap_or_else(|| glib::home_dir().join("Videos"));
    let lost = fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.starts_with("Recording ") && name.ends_with(".mkv") && !name.contains("(unfinished)")
    });
    if lost {
        let _ = start(&["--recover".into()]);
    }
}

/// Returns (device, name) of every camera. Many cameras also have a second device that only
/// carries metadata; those have a higher index.
fn cameras(root: &Path) -> Vec<(String, String)> {
    let read = |dir: &Path, file: &str| {
        fs::read_to_string(dir.join(file)).map(|s| s.trim().to_owned()).unwrap_or_default()
    };
    let mut found: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| read(&e.path(), "index") == "0")
        .map(|e| (format!("/dev/{}", e.file_name().to_string_lossy()), read(&e.path(), "name")))
        .collect();
    found.sort_by_key(|(device, _)| (device.len(), device.clone()));
    found
}

fn combo(title: &str, labels: &[&str], selected: usize) -> adw::ComboRow {
    adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(labels))
        .selected(selected as u32)
        .build()
}

/// A drop-down that stores the value belonging to the chosen label.
fn choice(settings: &gio::Settings, key: &'static str, title: &str, options: &[(&'static str, &str)]) -> adw::ComboRow {
    let labels: Vec<_> = options.iter().map(|o| o.1).collect();
    let current = settings.string(key);
    let row = combo(title, &labels, options.iter().position(|o| o.0 == current).unwrap_or(0));
    let values: Vec<_> = options.iter().map(|o| o.0).collect();
    let settings = settings.clone();
    row.connect_selected_notify(move |r| {
        let _ = settings.set_string(key, values[r.selected() as usize]);
    });
    row
}

fn arguments(settings: &gio::Settings, camera: Option<&str>) -> Vec<String> {
    let mut args = match camera {
        Some(device) => vec![
            format!("--camera={device}"),
            format!("--corner={}", settings.string("corner")),
            format!("--size={}", settings.string("size")),
        ],
        None => vec!["--no-camera".into()],
    };
    for (key, flag) in [("microphone", "--no-mic"), ("system-sound", "--no-system-audio")] {
        if !settings.boolean(key) {
            args.push(flag.into());
        }
    }
    args
}

/// Asks how to record, then calls `begin` with the arguments for teslerkit-record.
pub fn show_options(parent: &impl IsA<gtk::Widget>, begin: impl Fn(Vec<String>) + 'static) {
    // Creating settings for a missing schema aborts the program, so look first.
    let known = gio::SettingsSchemaSource::default().and_then(|s| s.lookup(SCHEMA, true));
    if known.is_none() {
        begin(Vec::new());
        return;
    }
    let settings = gio::Settings::new(SCHEMA);
    let found = cameras(Path::new("/sys/class/video4linux"));

    let picture = adw::PreferencesGroup::new();
    let use_camera = adw::SwitchRow::builder().title("Camera").build();
    if found.is_empty() {
        use_camera.set_subtitle("No camera found");
        use_camera.set_sensitive(false);
    } else {
        settings.bind("use-camera", &use_camera, "active").build();
    }
    picture.add(&use_camera);
    let saved = settings.string("camera");
    let chosen = found.iter().position(|c| c.0 == saved).unwrap_or(0);
    let names: Vec<_> = found.iter().map(|c| c.1.as_str()).collect();
    let device = combo("Which Camera", &names, chosen);
    let corner = choice(&settings, "corner", "Position", &CORNERS);
    let size = choice(&settings, "size", "Size", &SIZES);
    for (row, useful) in [(&device, found.len() > 1), (&corner, true), (&size, true)] {
        picture.add(row);
        if useful {
            use_camera.bind_property("active", row, "visible").sync_create().build();
        } else {
            row.set_visible(false);
        }
    }

    let sound = adw::PreferencesGroup::new();
    for (key, title) in [("microphone", "Microphone"), ("system-sound", "System Sound")] {
        let row = adw::SwitchRow::builder().title(title).build();
        settings.bind(key, &row, "active").build();
        sound.add(&row);
    }

    let go = gtk::Button::builder()
        .label("Choose Screen and Record")
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&picture);
    content.append(&sound);
    content.append(&go);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scroll));
    let dialog = adw::Dialog::builder()
        .title("Record")
        .content_width(380)
        .child(&view)
        .default_widget(&go)
        .focus_widget(&go)
        .build();
    go.connect_clicked(move |_| {
        let camera = found.get(device.selected() as usize).filter(|_| use_camera.is_active());
        if let Some((path, _)) = camera {
            let _ = settings.set_string("camera", path);
        }
        gio::Settings::sync();
        begin(arguments(&settings, camera.map(|c| c.0.as_str())));
    });
    dialog.present(Some(parent));
}

/// The file behind a recording in the history.
pub fn file(id: i64) -> Option<gio::File> {
    let uri = service::content(id)?;
    Some(gio::File::for_uri(std::str::from_utf8(&uri).ok()?.trim()))
}

pub fn trash(file: &gio::File) -> Result<(), glib::Error> {
    file.trash(gio::Cancellable::NONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cameras_and_skips_metadata_devices() {
        let root = std::env::temp_dir().join(format!("teslerkit-cams-{}", std::process::id()));
        for (dir, index, name) in
            [("video10", "0", "USB Cam\n"), ("video0", "0\n", "Built-in\n"), ("video1", "1\n", "Built-in\n")]
        {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("index"), index).unwrap();
            fs::write(root.join(dir).join("name"), name).unwrap();
        }
        let expect = [("/dev/video0", "Built-in"), ("/dev/video10", "USB Cam")];
        assert_eq!(cameras(&root), expect.map(|(a, b)| (a.to_owned(), b.to_owned())));
        fs::remove_dir_all(&root).unwrap();
        assert!(cameras(&root).is_empty());
    }
}
