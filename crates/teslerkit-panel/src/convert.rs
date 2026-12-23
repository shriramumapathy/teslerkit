//! The dialog that asks what a file should become.
use crate::{
    jobs::{self, Job},
    service,
};
use adw::prelude::*;
use gtk::{gio, glib};
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Image,
    Video,
    Audio,
    /// Can only be made smaller
    Pdf,
    /// Can only become a PDF
    Office,
    /// Can become any other kind of text document
    Text,
}

/// (value for teslerkit-convert, label)
type Choice = (&'static str, &'static str);

const IMAGES: &[Choice] = &[("jpg", "JPG"), ("webp", "WebP"), ("png", "PNG"), ("avif", "AVIF")];
const VIDEOS: &[Choice] = &[
    ("mp4", "MP4"),
    ("webm", "WebM"),
    ("mkv", "MKV"),
    ("gif", "GIF"),
    ("mp3", "MP3, Sound Only"),
    ("wav", "WAV, Sound Only"),
    ("flac", "FLAC, Sound Only"),
];
const SOUNDS: &[Choice] = &[("mp3", "MP3"), ("flac", "FLAC"), ("wav", "WAV")];
const PDFS: &[Choice] = &[("pdf", "PDF, Smaller")];
const OFFICE: &[Choice] = &[("pdf", "PDF")];
const TEXTS: &[Choice] = &[
    ("pdf", "PDF"),
    ("docx", "Word (DOCX)"),
    ("md", "Markdown"),
    ("html", "Web Page (HTML)"),
    ("epub", "E-Book (EPUB)"),
];
const LEVELS: &[Choice] = &[
    ("original", "As Good as the Original"),
    ("high", "High"),
    ("balanced", "Balanced"),
    ("small", "Smallest File"),
];

fn extension(file: &Path) -> String {
    let e = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    match e.as_str() {
        "jpeg" => "jpg".into(),
        "htm" => "html".into(),
        "markdown" => "md".into(),
        _ => e,
    }
}

fn kind(file: &Path) -> Option<Kind> {
    match extension(file).as_str() {
        "pdf" => return Some(Kind::Pdf),
        "doc" | "txt" | "xls" | "xlsx" | "ods" | "csv" | "ppt" | "pptx" | "odp" => {
            return Some(Kind::Office)
        }
        "docx" | "odt" | "rtf" | "md" | "html" | "epub" => return Some(Kind::Text),
        _ => {}
    }
    let (mime, _) = gio::content_type_guess(Some(file), None::<&[u8]>);
    let mime = gio::content_type_get_mime_type(&mime)?;
    match mime.split('/').next()? {
        _ if mime == "image/gif" => Some(Kind::Video),
        // Drawings and layered files need other tools.
        _ if mime.contains("svg") || mime.contains("photoshop") || mime.contains("xcf") => None,
        "image" => Some(Kind::Image),
        "video" => Some(Kind::Video),
        "audio" => Some(Kind::Audio),
        _ if mime == "application/ogg" => Some(Kind::Audio),
        _ => None,
    }
}

fn choices(kind: Kind, files: &[PathBuf]) -> Vec<Choice> {
    let all = match kind {
        Kind::Image => IMAGES,
        Kind::Video => VIDEOS,
        Kind::Audio => SOUNDS,
        Kind::Pdf => PDFS,
        Kind::Office => OFFICE,
        Kind::Text => TEXTS,
    };
    // Turning a text document into its own format would do nothing.
    let useless = |c: &Choice| kind == Kind::Text && files.iter().any(|f| extension(f) == c.0);
    all.iter().filter(|c| !useless(c)).copied().collect()
}

/// The optional program a conversion needs but this computer lacks: its name and package.
fn missing(kind: Kind, target: &str, files: &[PathBuf]) -> Option<(&'static str, &'static str)> {
    let lacks = |program: &str| glib::find_program_in_path(program).is_none();
    let office = |f: &PathBuf| ["docx", "odt", "rtf"].contains(&extension(f).as_str());
    let pandoc = kind == Kind::Text && !(target == "pdf" && files.iter().all(office));
    let libreoffice = target == "pdf" && matches!(kind, Kind::Office | Kind::Text);
    if kind == Kind::Pdf && lacks("gs") {
        Some(("Ghostscript", "ghostscript"))
    } else if pandoc && lacks("pandoc") {
        Some(("Pandoc", "pandoc"))
    } else if libreoffice && lacks("soffice") {
        Some(("LibreOffice", "libreoffice"))
    } else {
        None
    }
}

/// Clipboard pictures have no file yet. Returns a temporary one, and where results should go.
pub fn save_image(id: i64, mime: &str) -> std::io::Result<(PathBuf, PathBuf)> {
    let missing = || std::io::Error::other("it is no longer in the history");
    let bytes = service::content(id).ok_or_else(missing)?;
    let extension = mime.strip_prefix("image/").filter(|e| e.chars().all(|c| c.is_alphanumeric()));
    let now = glib::DateTime::now_local().and_then(|n| n.format("%Y-%m-%d %H-%M-%S"));
    let name = now.map_err(std::io::Error::other)?;
    let dir = glib::user_runtime_dir().join("teslerkit");
    fs::create_dir_all(&dir)?;
    let file = dir.join(format!("Image {name}.{}", extension.unwrap_or("png")));
    fs::write(&file, &bytes)?;
    let folder = glib::user_special_dir(glib::UserDirectory::Pictures)
        .unwrap_or_else(|| glib::home_dir().join("Pictures"));
    Ok((file, folder))
}

struct Form {
    files: Vec<PathBuf>,
    folder: Option<PathBuf>,
    kind: Kind,
    choices: Vec<Choice>,
    format: adw::ComboRow,
    quality: gtk::Scale,
    level: adw::ComboRow,
    limit: adw::ExpanderRow,
    megabytes: adw::SpinRow,
    strip: adw::SwitchRow,
    preview: gtk::Label,
    needs: adw::ActionRow,
    go: gtk::Button,
    estimate: RefCell<Option<gio::Subprocess>>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl Form {
    fn target(&self) -> &'static str {
        // Nothing is selected for a moment while the list is being built.
        self.choices.get(self.format.selected() as usize).unwrap_or(&self.choices[0]).0
    }

    fn is_movie(&self) -> bool {
        ["mp4", "webm", "mkv"].contains(&self.target())
    }

    fn has_level(&self) -> bool {
        matches!(self.kind, Kind::Video | Kind::Audio | Kind::Pdf)
    }

    fn arguments(&self) -> Vec<String> {
        let mut args = vec![format!("--to={}", self.target())];
        if self.kind == Kind::Image {
            args.push(format!("--quality={}", self.quality.value() as u32));
            if self.strip.is_active() {
                args.push("--strip".into());
            }
        } else if self.has_level() {
            args.push(format!("--level={}", LEVELS[self.level.selected() as usize].0));
            if self.is_movie() && self.limit.enables_expansion() {
                args.push(format!("--fit={}", self.megabytes.value() as u32));
            }
        }
        args
    }

    /// Shows only the options that matter for the chosen format.
    fn refresh(self: &Rc<Self>) {
        let limited = self.is_movie() && self.limit.enables_expansion();
        let lossless = ["wav", "flac"].contains(&self.target());
        self.level.set_visible(self.has_level() && !lossless && !limited);
        self.limit.set_visible(self.is_movie());
        let missing = missing(self.kind, self.target(), &self.files);
        self.go.set_sensitive(missing.is_none());
        self.needs.set_visible(missing.is_some());
        if let Some((name, package)) = missing {
            self.needs.set_title(&format!("This needs {name}, a free program"));
            self.needs.set_subtitle(&format!("sudo apt install {package}"));
        }
        self.schedule_estimate();
    }

    fn stop_estimate(&self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        if let Some(process) = self.estimate.take() {
            process.send_signal(15);
        }
    }

    /// Pictures convert fast enough to simply try it and show the real size.
    fn schedule_estimate(self: &Rc<Self>) {
        self.stop_estimate();
        if self.kind != Kind::Image || self.files.len() != 1 {
            return;
        }
        self.preview.set_text("Checking the size…");
        let form = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(Duration::from_millis(250), move || {
            if let Some(form) = form.upgrade() {
                form.timer.take();
                glib::spawn_future_local(async move { form.estimate().await });
            }
        });
        self.timer.replace(Some(timer));
    }

    async fn estimate(&self) {
        let mut argv = vec![jobs::program().to_owned(), "--estimate".into()];
        argv.extend(self.arguments().iter().map(Into::into));
        argv.extend(["--".into(), self.files[0].clone().into_os_string()]);
        let argv: Vec<_> = argv.iter().map(|a| a.as_os_str()).collect();
        let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
        let Ok(process) = gio::Subprocess::newv(&argv, flags) else {
            self.preview.set_text("");
            return;
        };
        self.estimate.replace(Some(process.clone()));
        let output = process.communicate_utf8_future(None).await;
        // A newer estimate may have replaced this one meanwhile.
        if self.estimate.borrow().as_ref() != Some(&process) {
            return;
        }
        self.estimate.take();
        let after = output.ok().and_then(|(text, _)| {
            text?.lines().last()?.strip_prefix("size ")?.parse::<u64>().ok()
        });
        let before = fs::metadata(&self.files[0]).map(|m| m.len()).unwrap_or(0);
        self.preview.set_text(&match after {
            Some(after) => {
                format!("{} → {}", glib::format_size(before), jobs::compare(before, after))
            }
            None => "This picture is damaged or not supported".into(),
        });
    }
}

fn combo(title: &str, options: &[Choice], selected: usize) -> adw::ComboRow {
    let labels: Vec<_> = options.iter().map(|o| o.1).collect();
    adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(&labels))
        .selected(selected as u32)
        .build()
}

/// Asks what to do with `files`, then calls `begin`. Fails with a text for the user if nothing can
/// be done with them.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    files: Vec<PathBuf>,
    folder: Option<PathBuf>,
    begin: impl Fn(Vec<Job>) + 'static,
) -> Result<(), String> {
    let first = files.first().ok_or("Only files on this computer can be converted")?;
    let name = |f: &Path| f.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if let Some(odd) = files.iter().find(|f| kind(f).is_none()) {
        return Err(format!("{} cannot be converted yet", name(odd)));
    }
    let kind = kind(first).ok_or("This type cannot be converted yet")?;
    if files.iter().any(|f| self::kind(f) != Some(kind)) {
        return Err("Drop files of different kinds separately".into());
    }

    // Start with the same format, which compresses; for PNG that is rarely what helps.
    let same = extension(first);
    let choices = choices(kind, &files);
    let start = choices.iter().position(|c| c.0 == same && c.0 != "png").unwrap_or(0);

    let options = adw::PreferencesGroup::new();
    let format = combo("Format", &choices, start);
    options.add(&format);
    let quality = gtk::Scale::with_range(gtk::Orientation::Horizontal, 10.0, 100.0, 5.0);
    quality.set_value(80.0);
    quality.set_draw_value(true);
    quality.set_value_pos(gtk::PositionType::Right);
    quality.set_width_request(190);
    quality.set_valign(gtk::Align::Center);
    let quality_row = adw::ActionRow::builder().title("Quality").build();
    quality_row.add_suffix(&quality);
    quality_row.set_visible(kind == Kind::Image);
    options.add(&quality_row);
    let level = combo("Quality", LEVELS, 2);
    options.add(&level);
    let limit = adw::ExpanderRow::builder()
        .title("Limit File Size")
        .subtitle("For email and chat apps")
        .show_enable_switch(true)
        .enable_expansion(false)
        .build();
    let megabytes = adw::SpinRow::with_range(1.0, 10_000.0, 1.0);
    megabytes.set_title("Megabytes at Most");
    megabytes.set_value(10.0);
    limit.add_row(&megabytes);
    options.add(&limit);
    let strip = adw::SwitchRow::builder()
        .title("Remove Location and Camera Details")
        .visible(kind == Kind::Image)
        .build();
    options.add(&strip);
    // With the command at hand, the user can install the program and simply try again.
    let copy = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copy the Command")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let needs = adw::ActionRow::builder().subtitle_selectable(true).build();
    needs.add_suffix(&copy);
    let row = needs.downgrade();
    copy.connect_clicked(move |button| {
        if let Some(text) = row.upgrade().and_then(|r| r.subtitle()) {
            button.clipboard().set_text(&text);
        }
    });
    options.add(&needs);

    let preview = gtk::Label::builder()
        .css_classes(["dim-label"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .visible(kind == Kind::Image && files.len() == 1)
        .build();
    let place = match &folder {
        Some(_) => "Saved in Pictures",
        None => "Saved next to the original, which stays as it is",
    };
    let place = gtk::Label::builder()
        .label(place)
        .css_classes(["caption", "dim-label"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    let go = gtk::Button::builder()
        .label("Convert")
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&options);
    content.append(&preview);
    content.append(&go);
    content.append(&place);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .build();
    let title = match files.len() {
        1 => name(first),
        n => format!("{n} files"),
    };
    let header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new("Convert or Compress", &title))
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&scroll));
    let dialog = adw::Dialog::builder()
        .title("Convert or Compress")
        .content_width(400)
        .child(&view)
        .default_widget(&go)
        .focus_widget(&go)
        .build();

    let form = Rc::new(Form {
        files,
        folder,
        kind,
        choices,
        format,
        quality,
        level,
        limit,
        megabytes,
        strip,
        preview,
        needs,
        go: go.clone(),
        estimate: RefCell::default(),
        timer: RefCell::default(),
    });
    let refresh = || {
        let form = Rc::downgrade(&form);
        move || {
            if let Some(form) = form.upgrade() {
                form.refresh();
            }
        }
    };
    let r = refresh();
    form.format.connect_selected_notify(move |_| r());
    let r = refresh();
    form.quality.connect_value_changed(move |_| r());
    let r = refresh();
    form.limit.connect_enable_expansion_notify(move |_| r());
    let r = refresh();
    form.strip.connect_active_notify(move |_| r());
    form.refresh();

    let started = Rc::new(std::cell::Cell::new(false));
    let (f, s, d) = (form.clone(), started.clone(), dialog.downgrade());
    go.connect_clicked(move |_| {
        // A second click while the dialog fades out must not start everything twice.
        if s.replace(true) {
            return;
        }
        let mut args = f.arguments();
        if let Some(folder) = &f.folder {
            args.push(format!("--output-dir={}", folder.display()));
        }
        let new = f.files.iter().map(|input| Job {
            input: input.clone(),
            args: args.clone(),
            temporary: f.folder.is_some(),
        });
        begin(new.collect());
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    dialog.connect_closed(move |_| {
        form.stop_estimate();
        if form.folder.is_some() && !started.get() {
            let _ = fs::remove_file(&form.files[0]);
        }
    });
    dialog.present(Some(parent));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_what_it_can_convert() {
        let of = |name: &str| kind(Path::new(name));
        for name in ["a.png", "a.JPG", "a.heic", "a.webp", "a.avif"] {
            assert_eq!(of(name), Some(Kind::Image), "{name}");
        }
        for name in ["a.mp4", "a.mov", "a.webm", "a.mkv", "a.gif"] {
            assert_eq!(of(name), Some(Kind::Video), "{name}");
        }
        for name in ["a.mp3", "a.flac", "a.m4a", "a.ogg", "a.wav"] {
            assert_eq!(of(name), Some(Kind::Audio), "{name}");
        }
        assert_eq!(of("a.PDF"), Some(Kind::Pdf));
        for name in ["a.xlsx", "a.pptx", "a.doc", "a.csv"] {
            assert_eq!(of(name), Some(Kind::Office), "{name}");
        }
        for name in ["a.docx", "a.md", "a.htm", "a.epub", "a.odt"] {
            assert_eq!(of(name), Some(Kind::Text), "{name}");
        }
        for name in ["a.svg", "a.zip", "a"] {
            assert_eq!(of(name), None, "{name}");
        }
    }

    #[test]
    fn offers_only_useful_formats() {
        let of = |names: &[&str]| {
            let files: Vec<_> = names.iter().map(PathBuf::from).collect();
            let kind = kind(&files[0]).unwrap();
            choices(kind, &files).iter().map(|c| c.0).collect::<Vec<_>>()
        };
        assert_eq!(of(&["a.docx"]), ["pdf", "md", "html", "epub"]);
        assert_eq!(of(&["a.docx", "b.markdown"]), ["pdf", "html", "epub"]);
        assert_eq!(of(&["a.pdf"]), ["pdf"]);
        assert_eq!(of(&["a.xlsx"]), ["pdf"]);
        assert!(of(&["a.png"]).contains(&"png"));
    }
}
