//! Floating panel. Starts on the hotkey and exits when closed, so GTK costs nothing at idle.
mod capture;
mod convert;
mod jobs;
mod prefs;
mod recipes;
mod row;
mod service;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use service::{Adapter, Row};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

/// Enough to fill the panel. The rest follows once it is on screen.
const FIRST_ROWS: u32 = 50;
const ALL_ROWS: u32 = 2000;
const APP_ID: &str = "dev.teslerkit.Panel";

struct Ui {
    window: adw::ApplicationWindow,
    search: gtk::SearchEntry,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    list: gtk::ListView,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    paused: adw::Banner,
    setup: adw::Banner,
    jobs: gtk::Box,
    record: gtk::Button,
    toasts: adw::ToastOverlay,
    changes: RefCell<Option<gio::SignalSubscription>>,
}

impl Ui {
    fn row_at(&self, index: u32) -> Option<Row> {
        let object = self.store.item(index)?.downcast::<glib::BoxedAnyObject>().ok()?;
        let row = object.borrow::<Row>().clone();
        Some(row)
    }

    fn selected(&self) -> Option<Row> {
        self.row_at(self.selection.selected())
    }

    /// Refills the list. `follow` keeps the same item selected where it still exists.
    fn reload(&self, follow: bool, limit: u32) {
        let query = self.search.text();
        let rows = match service::list(&query, limit) {
            Ok(rows) => rows,
            Err(e) => {
                self.toast(&format!("The clipboard service is not responding: {}", e.message()));
                return;
            }
        };
        let old = (self.selected().map(|r| r.0), self.selection.selected());
        let index = match (follow, old.0) {
            (true, Some(id)) => rows
                .iter()
                .position(|r| r.0 == id)
                // The selected item is gone, for example deleted: stay at the same place.
                .unwrap_or((old.1 as usize).min(rows.len().saturating_sub(1))),
            _ => 0,
        };
        let found = !rows.is_empty();
        let objects: Vec<_> = rows.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.store.splice(0, self.store.n_items(), &objects);
        self.stack.set_visible_child_name(if found { "list" } else { "empty" });
        if found {
            self.select(index as u32);
        } else if query.is_empty() {
            self.empty.set_icon_name(Some("edit-paste-symbolic"));
            self.empty.set_title("Nothing Copied Yet");
            // Before it is turned on, some desktops have no shortcut yet.
            let hint = service::shortcut().map(|_| {
                format!("Copy something, then press {} from any app.", prefs::shortcut_label())
            });
            self.empty.set_description(hint.as_deref());
        } else {
            self.empty.set_icon_name(Some("edit-find-symbolic"));
            self.empty.set_title("No Matches");
            self.empty.set_description(None);
        }
    }

    fn select(&self, index: u32) {
        self.selection.set_selected(index);
        self.list.scroll_to(index, gtk::ListScrollFlags::NONE, None);
    }

    fn use_item(&self, id: i64, paste: bool) {
        // Close first so focus is back in the target app before the paste arrives.
        self.window.set_visible(false);
        match service::send("Activate", Some((id, paste).to_variant())) {
            Ok(()) => self.window.close(),
            Err(e) => {
                self.window.present();
                self.toast(&format!("Could not use this item: {}", e.message()));
            }
        }
    }

    /// Runs a change in the daemon. The list follows through the Changed signal.
    fn change(&self, method: &str, args: Option<glib::Variant>) -> bool {
        let result = service::send(method, args);
        if let Err(e) = &result {
            self.toast(&format!("That did not work: {}", e.message()));
        }
        result.is_ok()
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    fn set_paused(&self, paused: bool) {
        if self.change("SetPaused", Some((paused,).to_variant())) {
            self.paused.set_revealed(paused);
        }
    }

    fn check_setup(&self) {
        let (text, button) = match service::adapter() {
            Adapter::Active => {
                self.setup.set_revealed(false);
                return;
            }
            Adapter::Off => ("TeslerKit is not watching the clipboard yet", Some("Turn On")),
            Adapter::NeedsLogin => ("Log out and back in to finish installing TeslerKit", None),
            Adapter::NeedsWayland => ("Log out and choose Plasma (Wayland) to use TeslerKit", None),
            Adapter::Unsupported => ("TeslerKit does not support this desktop yet", None),
        };
        self.setup.set_title(text);
        self.setup.set_button_label(button);
        self.setup.set_revealed(true);
    }

    fn explain_login(&self) {
        let Some((file, line)) = service::login_line() else { return };
        let dialog = adw::AlertDialog::new(
            Some("TeslerKit Is On"),
            Some(&format!("To start it at every login, add this line to {file}:\n\n{line}")),
        );
        dialog.add_responses(&[("close", "Close"), ("copy", "Copy Line")]);
        dialog.set_response_appearance("copy", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("close");
        let clipboard = self.window.clipboard();
        dialog.connect_response(Some("copy"), move |_, _| clipboard.set_text(line));
        dialog.present(Some(&self.window));
    }

    fn confirm_clear(self: &Rc<Self>) {
        let dialog = adw::AlertDialog::new(
            Some("Clear History?"),
            Some("Everything except pinned items is deleted. This cannot be undone."),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("clear", "Clear")]);
        dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let ui = Rc::downgrade(self);
        dialog.connect_response(Some("clear"), move |_, _| {
            if let Some(ui) = ui.upgrade() {
                ui.change("Clear", None);
            }
        });
        dialog.present(Some(&self.window));
    }

    fn start_capture(&self, args: &[String]) {
        match capture::start(args) {
            Ok(()) => {
                // With a dialog open, only the dialog would close. The hidden window would stay, and
                // the next press of the shortcut would close that instead of opening the panel.
                if let Some(open) = self.window.visible_dialog() {
                    open.force_close();
                }
                self.window.set_visible(false);
                self.window.close();
            }
            Err(e) => self.toast(&format!("Could not start: {e}")),
        }
    }

    fn record_or_stop(self: &Rc<Self>) {
        if service::is_recording() {
            match service::stop_recording() {
                Ok(()) => self.window.close(),
                Err(e) => self.toast(&format!("Could not stop: {}", e.message())),
            }
            return;
        }
        let ui = Rc::downgrade(self);
        capture::show_options(&self.window, move |args| {
            if let Some(ui) = ui.upgrade() {
                ui.start_capture(&args);
            }
        });
    }

    fn show_recording_state(&self) {
        let on = service::is_recording();
        self.record.set_label(if on { "Stop Recording" } else { "Record…" });
        self.record.set_css_classes(if on { &["destructive-action"] } else { &[] });
    }

    /// Deletes at once, except for recordings and converted files, where the file itself is at stake.
    fn delete(self: &Rc<Self>, id: i64) {
        let remove = move |ui: &Ui| ui.change("DeleteItem", Some((id,).to_variant()));
        let is_file = (0..self.store.n_items())
            .filter_map(|i| self.row_at(i))
            .any(|r| r.0 == id && r.1 == service::FILE);
        let file = if is_file { capture::file(id) } else { None };
        let Some(file) = file.filter(|f| f.query_exists(gio::Cancellable::NONE)) else {
            remove(self);
            return;
        };
        let name = file.basename().unwrap_or_default().to_string_lossy().into_owned();
        let dialog = adw::AlertDialog::new(Some("Delete File?"), Some(&name));
        dialog.add_responses(&[
            ("trash", "Move File to Trash"),
            ("list", "Remove From List Only"),
            ("cancel", "Cancel"),
        ]);
        dialog.set_response_appearance("trash", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let ui = Rc::downgrade(self);
        dialog.connect_response(None, move |_, answer| {
            let Some(ui) = ui.upgrade().filter(|_| answer != "cancel") else { return };
            if answer == "trash" {
                if let Err(e) = capture::trash(&file) {
                    ui.toast(&format!("Could not move it to the trash: {}", e.message()));
                    return;
                }
            }
            remove(&ui);
        });
        dialog.present(Some(&self.window));
    }

    fn open_file(self: &Rc<Self>, id: i64, folder: bool) {
        let gone = gio::Cancellable::NONE;
        let Some(file) = capture::file(id).filter(|f| f.query_exists(gone)) else {
            self.toast("This file was moved or deleted");
            return;
        };
        let launcher = gtk::FileLauncher::new(Some(&file));
        let ui = Rc::downgrade(self);
        let done = move |result: Result<(), glib::Error>| {
            if let (Err(e), Some(ui)) = (result, ui.upgrade()) {
                ui.toast(&format!("Could not open it: {}", e.message()));
            }
        };
        if folder {
            launcher.open_containing_folder(Some(&self.window), gone, done);
        } else {
            launcher.launch(Some(&self.window), gone, done);
        }
    }

    /// Opens the convert dialog for files that were dropped or chosen.
    fn convert_files(self: &Rc<Self>, files: &[gio::File]) {
        self.convert(files.iter().filter_map(|f| f.path()).collect(), None);
    }

    fn convert(self: &Rc<Self>, files: Vec<PathBuf>, folder: Option<PathBuf>) {
        if let Some(open) = self.window.visible_dialog() {
            open.force_close();
        }
        let ui = Rc::downgrade(self);
        let result = convert::show(&self.window, files, folder, move |new| {
            jobs::add(new);
            if let Some(ui) = ui.upgrade() {
                ui.show_jobs();
            }
        });
        if let Err(text) = result {
            self.toast(&text);
        }
    }

    fn convert_item(self: &Rc<Self>, id: i64) {
        let row = (0..self.store.n_items()).filter_map(|i| self.row_at(i)).find(|r| r.0 == id);
        let Some(row) = row else { return };
        if row.1 == service::FILE {
            match capture::file(id).filter(|f| f.query_exists(gio::Cancellable::NONE)) {
                Some(file) => self.convert_files(&[file]),
                None => self.toast("This file was moved or deleted"),
            }
        } else if row.1.starts_with("image/") {
            match convert::save_image(id, &row.1) {
                Ok((file, folder)) => self.convert(vec![file], Some(folder)),
                Err(e) => self.toast(&format!("Could not open this picture: {e}")),
            }
        } else {
            self.toast("Only pictures and files can be converted");
        }
    }

    /// Runs a saved recipe on an item, without asking anything.
    fn run_recipe(self: &Rc<Self>, id: i64, name: &str) {
        let Some(recipe) = recipes::find(name) else { return };
        let row = (0..self.store.n_items()).filter_map(|i| self.row_at(i)).find(|r| r.0 == id);
        let Some(row) = row else { return };
        let (file, folder) = if row.1 == service::FILE {
            let file = capture::file(id).filter(|f| f.query_exists(gio::Cancellable::NONE));
            let Some(path) = file.and_then(|f| f.path()) else {
                self.toast("This file was moved or deleted");
                return;
            };
            (path, None)
        } else {
            match convert::save_image(id, &row.1) {
                Ok((file, folder)) => (file, Some(folder)),
                Err(e) => {
                    self.toast(&format!("Could not open this picture: {e}"));
                    return;
                }
            }
        };
        jobs::add(convert::plan(&[file], folder.as_deref(), recipe.args, recipe.copy));
        self.show_jobs();
    }

    fn choose_files(self: &Rc<Self>) {
        let ui = Rc::downgrade(self);
        let dialog = gtk::FileDialog::builder().title("Choose Files to Convert").build();
        dialog.open_multiple(Some(&self.window), gio::Cancellable::NONE, move |chosen| {
            if let (Ok(files), Some(ui)) = (chosen, ui.upgrade()) {
                let files: Vec<_> = files.iter::<gio::File>().flatten().collect();
                ui.convert_files(&files);
            }
        });
    }

    fn show_jobs(&self) {
        let toasts = self.toasts.clone();
        jobs::attach(&self.jobs, move |text| {
            toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).timeout(6).build());
        });
    }

    fn add_actions(self: &Rc<Self>) {
        let add = |name: &str, kind: Option<&str>, run: fn(&Rc<Ui>, Option<&glib::Variant>)| {
            let kind = kind.map(|k| glib::VariantTy::new(k).unwrap());
            let action = gio::SimpleAction::new(name, kind);
            let ui = Rc::downgrade(self);
            action.connect_activate(move |_, target| {
                if let Some(ui) = ui.upgrade() {
                    run(&ui, target);
                }
            });
            self.window.add_action(&action);
        };
        fn id(target: Option<&glib::Variant>) -> i64 {
            target.and_then(|t| t.get()).unwrap_or(0)
        }
        add("item-paste", Some("x"), |ui, t| ui.use_item(id(t), true));
        add("item-copy", Some("x"), |ui, t| ui.use_item(id(t), false));
        add("item-pin", Some("(xb)"), |ui, t| {
            ui.change("SetPinned", t.cloned());
        });
        add("item-delete", Some("x"), |ui, t| ui.delete(id(t)));
        add("file-open", Some("x"), |ui, t| ui.open_file(id(t), false));
        add("file-show", Some("x"), |ui, t| ui.open_file(id(t), true));
        add("convert", Some("x"), |ui, t| ui.convert_item(id(t)));
        add("recipe", Some("(xs)"), |ui, t| {
            let (id, name): (i64, String) = t.and_then(|t| t.get()).unwrap_or_default();
            ui.run_recipe(id, &name);
        });
        add("choose-files", None, |ui, _| ui.choose_files());
        add("screenshot", None, |ui, _| ui.start_capture(&["--screenshot".into()]));
        add("record", None, |ui, _| ui.record_or_stop());
        add("exclude", Some("s"), |ui, t| {
            let app: String = t.and_then(|t| t.get()).unwrap_or_default();
            if ui.change("SetExcluded", Some((app.as_str(), true).to_variant())) {
                ui.toast(&format!("Nothing new from {} will be saved", row::app_name(&app)));
            }
        });
        add("pause", None, |ui, _| ui.set_paused(!ui.paused.is_revealed()));
        add("clear", None, |ui, _| ui.confirm_clear());
        add("preferences", None, |ui, _| prefs::show(&ui.window));
    }

    fn on_key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window);
        let inside = |kind| focus.as_ref().is_some_and(|w| w.ancestor(kind).is_some());
        // Dialogs and open menus handle their own keys.
        if self.window.visible_dialog().is_some() || inside(gtk::Popover::static_type()) {
            return glib::Propagation::Proceed;
        }
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let step = |by: i64| {
            let last = self.store.n_items().saturating_sub(1) as i64;
            self.select((self.selection.selected() as i64 + by).clamp(0, last) as u32);
        };
        match key {
            gdk::Key::Escape => self.window.close(),
            // Buttons keep their own use of the remaining keys.
            _ if inside(gtk::Button::static_type()) || self.store.n_items() == 0 => {
                return glib::Propagation::Proceed
            }
            gdk::Key::Down => step(1),
            gdk::Key::Up => step(-1),
            gdk::Key::Page_Down => step(8),
            gdk::Key::Page_Up => step(-8),
            gdk::Key::Return | gdk::Key::KP_Enter => {
                if let Some(row) = self.selected() {
                    self.use_item(row.0, !shift);
                }
            }
            gdk::Key::Delete if shift => {
                if let Some(row) = self.selected() {
                    self.delete(row.0);
                }
            }
            gdk::Key::e if ctrl => {
                if let Some(row) = self.selected() {
                    self.convert_item(row.0);
                }
            }
            gdk::Key::p if ctrl => {
                if let Some(row) = self.selected() {
                    self.change("SetPinned", Some((row.0, !row.5).to_variant()));
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }
}

fn build(app: &adw::Application) -> Rc<Ui> {
    let menu = gio::Menu::new();
    menu.append(Some("Pause or Resume Saving"), Some("win.pause"));
    menu.append(Some("Clear History…"), Some("win.clear"));
    let more = gio::Menu::new();
    more.append(Some("Preferences"), Some("win.preferences"));
    menu.append_section(None, &more);

    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search clipboard")
        .hexpand(true)
        .build();
    let header = adw::HeaderBar::builder().title_widget(&search).build();
    header.pack_start(
        &gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main menu")
            .menu_model(&menu)
            .build(),
    );
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    let list = gtk::ListView::builder()
        .model(&selection)
        .factory(&row::factory())
        .single_click_activate(true)
        .css_classes(["navigation-sidebar"])
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let empty = adw::StatusPage::builder().css_classes(["compact"]).vexpand(true).build();
    let stack = gtk::Stack::new();
    stack.add_named(&scroll, Some("list"));
    stack.add_named(&empty, Some("empty"));
    let tools = gtk::Button::builder()
        .label("Convert or Compress Files…")
        .tooltip_text("You can also drop files here")
        .action_name("win.choose-files")
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    let jobs = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
    let record = gtk::Button::builder().label("Record…").action_name("win.record").build();
    let shot = gtk::Button::builder().label("Screenshot").action_name("win.screenshot").build();
    let buttons = gtk::Box::builder()
        .spacing(6)
        .homogeneous(true)
        .margin_top(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    buttons.append(&shot);
    buttons.append(&record);
    let paused = adw::Banner::builder()
        .title("Paused: nothing you copy is saved")
        .button_label("Resume")
        .action_name("win.pause")
        .build();
    let setup = adw::Banner::new("");

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&stack));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.add_top_bar(&setup);
    view.add_top_bar(&paused);
    view.set_content(Some(&toasts));
    view.add_bottom_bar(&jobs);
    view.add_bottom_bar(&buttons);
    view.add_bottom_bar(&tools);
    view.set_bottom_bar_style(adw::ToolbarStyle::Raised);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("TeslerKit")
        .default_width(420)
        .default_height(540)
        .content(&view)
        .build();

    let ui = Rc::new(Ui {
        window: window.clone(),
        search: search.clone(),
        store,
        selection,
        list: list.clone(),
        stack,
        empty,
        paused,
        setup: setup.clone(),
        jobs: jobs.clone(),
        record,
        toasts,
        changes: RefCell::default(),
    });
    ui.add_actions();

    let u = ui.clone();
    search.connect_search_changed(move |_| u.reload(false, ALL_ROWS));
    let u = ui.clone();
    list.connect_activate(move |_, index| {
        if let Some(row) = u.row_at(index) {
            u.use_item(row.0, true);
        }
    });
    let u = ui.clone();
    setup.connect_button_clicked(move |_| {
        if service::enable_adapter() {
            u.explain_login();
        }
        // The desktop needs a moment to load it.
        let u = u.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || u.check_setup());
    });

    // Keep typing in the search box while the other keys drive the list.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let u = ui.clone();
    keys.connect_key_pressed(move |_, key, _, state| u.on_key(key, state));
    window.add_controller(keys);

    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    let u = ui.clone();
    drop.connect_drop(move |_, value, _, _| match value.get::<gdk::FileList>() {
        Ok(files) => {
            u.convert_files(&files.files());
            true
        }
        Err(_) => false,
    });
    window.add_controller(drop);

    ui.reload(false, FIRST_ROWS);
    ui.show_recording_state();
    ui.show_jobs();
    capture::recover_if_needed();
    window.present();
    search.grab_focus();

    // Anything the first picture does not need comes after it.
    let built = ui.clone();
    glib::idle_add_local_once(move || {
        ui.paused.set_revealed(service::settings().is_ok_and(|s| s.paused));
        ui.check_setup();
        let u = Rc::downgrade(&ui);
        let changes = service::on_changed(move || {
            if let Some(ui) = u.upgrade() {
                ui.reload(true, ALL_ROWS);
            }
        });
        ui.changes.replace(changes);
        if ui.store.n_items() >= FIRST_ROWS {
            ui.reload(true, ALL_ROWS);
        }
    });
    built
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    // A second hotkey press reaches this same process and closes the panel.
    app.connect_activate(|app| match app.windows().first() {
        Some(w) => w.close(),
        None => {
            build(app);
        }
    });
    // "teslerkit-panel FILE…" goes straight to the convert dialog.
    app.connect_open(|app, files, _| {
        if let Some(w) = app.windows().first() {
            w.close();
        }
        build(app).convert_files(files);
    });
    app.run()
}
