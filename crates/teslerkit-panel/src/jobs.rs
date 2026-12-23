//! Conversions in progress. They belong to the process, not the window, so closing the panel
//! does not stop them.
use crate::service;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

pub struct Job {
    pub input: PathBuf,
    pub args: Vec<String>,
    /// A copy of a clipboard picture, deleted afterwards
    pub temporary: bool,
    /// Put the result on the clipboard
    pub copy: bool,
}

struct Active {
    job: Job,
    name: String,
    /// None until the job reports how far it is
    percent: Cell<Option<u32>>,
    process: RefCell<Option<gio::Subprocess>>,
    cancelled: Cell<bool>,
    bar: RefCell<Option<gtk::ProgressBar>>,
}

type Say = Rc<dyn Fn(&str)>;

#[derive(Default)]
struct Jobs {
    list: Vec<Rc<Active>>,
    running: bool,
    view: Option<(glib::WeakRef<gtk::Box>, Say)>,
}

thread_local!(static JOBS: RefCell<Jobs> = RefCell::default());

pub fn program() -> &'static std::ffi::OsStr {
    std::ffi::OsStr::new("teslerkit-convert")
}

pub fn add(new: Vec<Job>) {
    let new = new.into_iter().map(|job| {
        let name = job.input.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Rc::new(Active {
            job,
            name,
            percent: Cell::default(),
            process: RefCell::default(),
            cancelled: Cell::default(),
            bar: RefCell::default(),
        })
    });
    let start = JOBS.with_borrow_mut(|j| {
        j.list.extend(new);
        !std::mem::replace(&mut j.running, true)
    });
    if start {
        glib::spawn_future_local(run_all());
    }
}

/// Shows the jobs in `container` from now on, and reports results through `say`.
pub fn attach(container: &gtk::Box, say: impl Fn(&str) + 'static) {
    JOBS.with_borrow_mut(|j| j.view = Some((container.downgrade(), Rc::new(say))));
    draw();
}

fn view() -> Option<(gtk::Box, Say)> {
    let (container, say) = JOBS.with_borrow(|j| j.view.clone())?;
    Some((container.upgrade()?, say))
}

fn draw() {
    let Some((container, _)) = view() else { return };
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
    let list = JOBS.with_borrow(|j| j.list.clone());
    // A long queue must not push the history off the panel.
    for active in list.iter().take(3) {
        let name = gtk::Label::builder()
            .label(&active.name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let bar = gtk::ProgressBar::builder().valign(gtk::Align::Center).width_request(110).build();
        let cancel = gtk::Button::builder()
            .icon_name("process-stop-symbolic")
            .tooltip_text(format!("Cancel {}", active.name))
            .css_classes(["flat"])
            .build();
        let target = active.clone();
        cancel.connect_clicked(move |_| stop(&target));
        let row = gtk::Box::builder().spacing(9).margin_start(12).margin_end(6).build();
        row.append(&name);
        row.append(&bar);
        row.append(&cancel);
        container.append(&row);
        active.bar.replace(Some(bar));
        show_progress(active);
    }
    if list.len() > 3 {
        let more = gtk::Label::new(Some(&format!("{} more waiting", list.len() - 3)));
        more.set_css_classes(&["caption", "dim-label"]);
        container.append(&more);
    }
}

fn show_progress(active: &Active) {
    if let Some(bar) = active.bar.borrow().as_ref() {
        match active.percent.get() {
            Some(p) => bar.set_fraction(p as f64 / 100.0),
            None if active.process.borrow().is_some() => bar.pulse(),
            None => {}
        }
    }
}

fn stop(active: &Rc<Active>) {
    active.cancelled.set(true);
    match active.process.borrow().as_ref() {
        // The job deletes its unfinished file and ends; run_all then moves on.
        Some(process) => process.send_signal(15),
        None => remove(active),
    }
}

fn remove(active: &Rc<Active>) {
    JOBS.with_borrow_mut(|j| j.list.retain(|a| !Rc::ptr_eq(a, active)));
    if active.job.temporary {
        let _ = std::fs::remove_file(&active.job.input);
    }
    draw();
}

/// One at a time: a single job already uses every processor core.
async fn run_all() {
    let app = gio::Application::default();
    let _alive = app.as_ref().map(|a| a.hold());
    while let Some(active) = JOBS.with_borrow(|j| j.list.first().cloned()) {
        let result = run(&active).await;
        remove(&active);
        if active.cancelled.get() {
            continue;
        }
        let (title, text) = match &result {
            Ok(text) => ("Conversion finished", text.clone()),
            Err(text) => ("Conversion failed", format!("{}: {text}", active.name)),
        };
        // A closed window can still exist for a while, but nobody would see the message.
        let visible = view().filter(|(c, _)| c.root().is_some_and(|w| w.is_mapped()));
        if let Some((_, say)) = visible {
            say(&text);
        } else if let Some(app) = &app {
            let note = gio::Notification::new(title);
            note.set_body(Some(&text));
            app.send_notification(None, &note);
        }
    }
    JOBS.with_borrow_mut(|j| j.running = false);
}

async fn run(active: &Rc<Active>) -> Result<String, String> {
    let before = std::fs::metadata(&active.job.input).map(|m| m.len()).unwrap_or(0);
    let mut argv = vec![program().to_owned()];
    argv.extend(active.job.args.iter().map(Into::into));
    argv.extend(["--".into(), active.job.input.clone().into_os_string()]);
    let argv: Vec<_> = argv.iter().map(|a| a.as_os_str()).collect();
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
    let process = gio::Subprocess::newv(&argv, flags).map_err(|e| e.message().to_owned())?;
    active.process.replace(Some(process.clone()));

    let pulse = {
        let active = active.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
            if active.percent.get().is_none() {
                show_progress(&active);
            }
            glib::ControlFlow::Continue
        })
    };
    // Read both at once, or a talkative tool could fill one pipe and stall.
    let errors = {
        let stream = process.stderr_pipe();
        glib::spawn_future_local(async move { last_line(stream, |_| {}).await })
    };
    let last = last_line(process.stdout_pipe(), |line| {
        if let Some(p) = line.strip_prefix("progress ").and_then(|p| p.parse().ok()) {
            active.percent.set(Some(p));
            show_progress(active);
        }
    })
    .await;
    let error = errors.await.unwrap_or_default();
    let ended = process.wait_future().await;
    pulse.remove();
    if ended.is_err() || !process.is_successful() {
        let text = error.strip_prefix("Error: ").unwrap_or("something went wrong");
        return Err(text.to_owned());
    }
    let path = PathBuf::from(last.strip_prefix("saved ").ok_or("nothing was saved")?);
    let after = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let id = service::add_file(&path.to_string_lossy(), "Converted");
    let copied = active.job.copy
        && id.is_some_and(|id| service::send("Activate", Some((id, false).to_variant())).is_ok());
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let done = if copied { "saved and copied" } else { "saved" };
    Ok(format!("{name} {done}, {}", compare(before, after)))
}

async fn last_line(stream: Option<gio::InputStream>, mut each: impl FnMut(&str)) -> String {
    let mut last = String::new();
    let Some(stream) = stream else { return last };
    let lines = gio::DataInputStream::new(&stream);
    while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
        each(&line);
        last = line.to_string();
    }
    last
}

pub fn compare(before: u64, after: u64) -> String {
    let size = glib::format_size(after);
    let change = (100.0 * (after as f64 - before as f64) / before.max(1) as f64).round();
    match change {
        c if c <= -1.0 => format!("{size} ({:.0}% smaller)", -c),
        c if (1.0..1000.0).contains(&c) => format!("{size} ({c:.0}% larger)"),
        _ => size.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::compare;

    #[test]
    fn describes_the_change_in_size() {
        assert!(compare(1000, 250).ends_with("(75% smaller)"));
        assert!(compare(1000, 1500).ends_with("(50% larger)"));
        assert!(!compare(1000, 1001).contains('%'));
        assert!(!compare(0, 500).contains("smaller"));
    }
}
