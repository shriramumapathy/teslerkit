//! The preferences dialog. Every change applies at once.
use crate::{
    recipes::{self, Recipe},
    row::app_name,
    service,
};
use adw::prelude::*;
use gtk::{gdk, glib};

fn accelerator_label(accelerator: &str) -> String {
    match gtk::accelerator_parse(accelerator) {
        Some((key, mods)) if !accelerator.is_empty() => gtk::accelerator_get_label(key, mods).into(),
        _ => "Not set".into(),
    }
}

pub fn shortcut_label() -> String {
    accelerator_label(&service::shortcut().unwrap_or_default())
}

fn is_modifier(key: gdk::Key) -> bool {
    use gdk::Key;
    matches!(
        key,
        Key::Control_L | Key::Control_R | Key::Shift_L | Key::Shift_R | Key::Alt_L | Key::Alt_R
            | Key::Super_L | Key::Super_R | Key::Meta_L | Key::Meta_R | Key::ISO_Level3_Shift
            | Key::Hyper_L | Key::Hyper_R
    )
}

fn shortcut_row() -> adw::ActionRow {
    let button = gtk::ToggleButton::builder()
        .label(shortcut_label())
        .valign(gtk::Align::Center)
        .build();
    let row = adw::ActionRow::builder()
        .title("Open or close TeslerKit")
        .subtitle("Click, then press the new shortcut")
        .activatable_widget(&button)
        .build();
    row.add_suffix(&button);
    button.connect_toggled(|b| {
        b.set_label(&if b.is_active() { "Press keys…".into() } else { shortcut_label() });
    });
    button.connect_has_focus_notify(|b| {
        if !b.has_focus() {
            b.set_active(false);
        }
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let b = button.downgrade();
    keys.connect_key_pressed(move |_, key, _, state| {
        let Some(b) = b.upgrade().filter(|b| b.is_active()) else {
            return glib::Propagation::Proceed;
        };
        if is_modifier(key) {
            return glib::Propagation::Stop;
        }
        let mods = state & gtk::accelerator_get_default_mod_mask();
        // Without one of these the shortcut would swallow ordinary typing.
        let strong = gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK;
        if mods.intersects(strong) {
            if !service::set_shortcut(&gtk::accelerator_name(key.to_lower(), mods)) {
                b.set_label("Already in use");
                return glib::Propagation::Stop;
            }
        } else if key != gdk::Key::Escape {
            b.set_label("Add Ctrl, Alt or Super");
            return glib::Propagation::Stop;
        }
        b.set_active(false);
        glib::Propagation::Stop
    });
    button.add_controller(keys);
    row
}

fn excluded_row(group: &adw::PreferencesGroup, app: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(app_name(app)).use_markup(false).build();
    if app_name(app) != app {
        row.set_subtitle(app);
    }
    let remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Allow again")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let (group, weak, app) = (group.downgrade(), row.downgrade(), app.to_owned());
    remove.connect_clicked(move |_| {
        if service::send("SetExcluded", Some((app.as_str(), false).to_variant())).is_ok() {
            if let (Some(group), Some(row)) = (group.upgrade(), weak.upgrade()) {
                group.remove(&row);
            }
        }
    });
    row.add_suffix(&remove);
    row
}

fn recipe_row(group: &adw::PreferencesGroup, recipe: &Recipe) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(&recipe.name)
        .subtitle(recipe.summary(true))
        .use_markup(false)
        .build();
    let remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Delete recipe")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let (group, weak, name) = (group.downgrade(), row.downgrade(), recipe.name.clone());
    remove.connect_clicked(move |_| {
        if recipes::remove(&name) {
            if let (Some(group), Some(row)) = (group.upgrade(), weak.upgrade()) {
                group.remove(&row);
            }
        }
    });
    row.add_suffix(&remove);
    row
}

pub fn show(parent: &impl IsA<gtk::Widget>) {
    let Ok(current) = service::settings() else { return };
    let general = adw::PreferencesGroup::new();
    general.add(&shortcut_row());
    let keep = adw::SpinRow::with_range(10.0, 1000.0, 10.0);
    keep.set_title("Items to keep");
    keep.set_subtitle("Pinned items are always kept");
    keep.set_value(current.keep.into());
    keep.connect_value_notify(|r| {
        let _ = service::send("SetKeep", Some((r.value() as u32,).to_variant()));
    });
    general.add(&keep);

    let excluded = adw::PreferencesGroup::builder()
        .title("Never Save From")
        .description(
            "Password managers that mark their copies are always skipped. To add an app, \
             use the menu next to something you copied from it.",
        )
        .build();
    for app in &current.excluded {
        excluded.add(&excluded_row(&excluded, app));
    }

    let saved = adw::PreferencesGroup::builder()
        .title("Recipes")
        .description("Conversions you can run with one click. Save new ones when you convert a file.")
        .build();
    for recipe in recipes::all() {
        saved.add(&recipe_row(&saved, &recipe));
    }

    let page = adw::PreferencesPage::new();
    page.add(&general);
    page.add(&saved);
    page.add(&excluded);
    let dialog = adw::PreferencesDialog::builder().title("Preferences").build();
    dialog.add(&page);
    dialog.present(Some(parent));
}
