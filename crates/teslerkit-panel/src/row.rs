//! One line of the history. Rows are recycled, so everything is set again in `bind`.
use crate::{
    recipes,
    service::{self, Row},
};
use gtk::{gdk, gdk_pixbuf, gio, glib, prelude::*};
use std::{cell::Cell, rc::Rc};

const THUMB: (i32, i32) = (320, 90);

pub fn factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let view = RowView::new();
        item.set_child(Some(&view.root));
        // Safe: the key is private to this file and always holds this type.
        unsafe { item.set_data("view", view) };
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let object = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let view = unsafe { item.data::<RowView>("view").unwrap().as_ref() };
        view.bind(&object.borrow::<Row>());
    });
    factory.connect_unbind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let view = unsafe { item.data::<RowView>("view").unwrap().as_ref() };
        view.showing.set(0);
        view.picture.set_paintable(gdk::Paintable::NONE);
    });
    factory
}

struct RowView {
    root: gtk::Box,
    icon: gtk::Image,
    text: gtk::Label,
    picture: gtk::Picture,
    caption: gtk::Label,
    pin: gtk::Image,
    menu: gtk::MenuButton,
    /// Id of the item on show, so a late thumbnail cannot land on a recycled row.
    showing: Rc<Cell<i64>>,
}

impl RowView {
    fn new() -> Self {
        let text = gtk::Label::builder()
            .xalign(0.0)
            .lines(2)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let picture = gtk::Picture::builder()
            .halign(gtk::Align::Start)
            .content_fit(gtk::ContentFit::ScaleDown)
            .height_request(THUMB.1)
            .alternative_text("Copied image")
            .build();
        let caption = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption", "dim-label"])
            .build();
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        body.append(&text);
        body.append(&picture);
        body.append(&caption);
        let pin = gtk::Image::from_icon_name("view-pin-symbolic");
        pin.set_tooltip_text(Some("Pinned"));
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("More actions")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let root = gtk::Box::builder().spacing(6).margin_top(6).margin_bottom(6).build();
        let icon = gtk::Image::from_icon_name("video-x-generic-symbolic");
        root.append(&icon);
        root.append(&body);
        root.append(&pin);
        root.append(&menu);
        Self { root, icon, text, picture, caption, pin, menu, showing: Rc::default() }
    }

    fn bind(&self, (id, mime, preview, app, created, pinned): &Row) {
        let is_image = mime.starts_with("image/");
        self.showing.set(*id);
        self.text.set_visible(!is_image);
        self.picture.set_visible(is_image);
        self.icon.set_visible(mime == service::FILE);
        if mime == service::FILE {
            let (kind, _) = gio::content_type_guess(Some(preview.as_str()), None::<&[u8]>);
            self.icon.set_from_gicon(&gio::content_type_get_symbolic_icon(&kind));
        }
        self.pin.set_visible(*pinned);
        self.text.set_text(preview);
        let age = age(glib::real_time() / 1_000_000 - created);
        self.caption.set_text(&match app.is_empty() {
            true => age,
            false => format!("{} · {age}", app_name(app)),
        });
        // Built when opened, so it always lists the current recipes.
        let (id, mime, preview, app, pinned) =
            (*id, mime.clone(), preview.clone(), app.clone(), *pinned);
        self.menu.set_create_popup_func(move |button| {
            button.set_menu_model(Some(&menu(id, &mime, &preview, &app, pinned)));
        });
        if is_image {
            self.load_thumbnail(id);
        }
    }

    fn load_thumbnail(&self, id: i64) {
        let (showing, picture) = (self.showing.clone(), self.picture.downgrade());
        glib::spawn_future_local(async move {
            let decoded = gio::spawn_blocking(move || decode(&service::content(id)?)).await;
            let (Ok(Some(t)), Some(picture)) = (decoded, picture.upgrade()) else { return };
            if showing.get() == id {
                let format = match t.alpha {
                    true => gdk::MemoryFormat::R8g8b8a8,
                    false => gdk::MemoryFormat::R8g8b8,
                };
                let texture = gdk::MemoryTexture::new(t.width, t.height, format, &t.pixels, t.stride);
                picture.set_paintable(Some(&texture));
            }
        });
    }
}

struct Thumbnail {
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
    pixels: glib::Bytes,
}

fn decode(bytes: &glib::Bytes) -> Option<Thumbnail> {
    let stream = gio::MemoryInputStream::from_bytes(bytes);
    let none = gio::Cancellable::NONE;
    let p = gdk_pixbuf::Pixbuf::from_stream_at_scale(&stream, THUMB.0, THUMB.1, true, none).ok()?;
    Some(Thumbnail {
        width: p.width(),
        height: p.height(),
        stride: p.rowstride() as usize,
        alpha: p.has_alpha(),
        pixels: p.read_pixel_bytes(),
    })
}

fn menu(id: i64, mime: &str, name: &str, app: &str, pinned: bool) -> gio::Menu {
    let entry = |label: &str, action: &str, target: glib::Variant| {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some(action), Some(&target));
        item
    };
    let main = gio::Menu::new();
    let is_file = mime == service::FILE;
    if is_file {
        let file = gio::Menu::new();
        file.append_item(&entry("Open", "win.file-open", id.to_variant()));
        file.append_item(&entry("Show in Folder", "win.file-show", id.to_variant()));
        main.append_section(None, &file);
    }
    if is_file || mime.starts_with("image/") {
        let tools = gio::Menu::new();
        tools.append_item(&entry("Convert or Compress…", "win.convert", id.to_variant()));
        // The name says what kind of file it is; copied pictures have none.
        let file = if is_file { name.into() } else { mime.replace("image/", "picture.").into() };
        let ready = gio::Menu::new();
        for recipe in recipes::fitting(&[file]) {
            ready.append_item(&entry(&recipe.name, "win.recipe", (id, &recipe.name).to_variant()));
        }
        if ready.n_items() > 0 {
            tools.append_submenu(Some("Recipes"), &ready);
        }
        main.append_section(None, &tools);
    }
    main.append_item(&entry("Paste", "win.item-paste", id.to_variant()));
    main.append_item(&entry("Copy Without Pasting", "win.item-copy", id.to_variant()));
    let pin = if pinned { "Unpin" } else { "Pin" };
    main.append_item(&entry(pin, "win.item-pin", (id, !pinned).to_variant()));
    let danger = gio::Menu::new();
    danger.append_item(&entry(if is_file { "Delete…" } else { "Delete" }, "win.item-delete", id.to_variant()));
    if !app.is_empty() && !is_file && app != "Screenshot" && app != "Converted" {
        let label = format!("Never Save From {}", app_name(app));
        danger.append_item(&entry(&label, "win.exclude", app.to_variant()));
    }
    main.append_section(None, &danger);
    main
}

/// "org.gnome.TextEditor" reads better as "TextEditor".
pub fn app_name(id: &str) -> &str {
    if id.matches('.').count() < 2 {
        return id;
    }
    id.rsplit('.').next().filter(|s| !s.is_empty()).unwrap_or(id)
}

fn age(seconds: i64) -> String {
    match seconds {
        ..60 => "just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86400 => format!("{} h ago", seconds / 3600),
        86400..172800 => "yesterday".into(),
        _ => format!("{} days ago", seconds / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_captions() {
        assert_eq!(app_name("org.gnome.TextEditor"), "TextEditor");
        assert_eq!(app_name("firefox"), "firefox");
        assert_eq!(app_name("app.v2"), "app.v2");
        assert_eq!(app_name("a.b."), "a.b.");
        assert_eq!(age(-5), "just now");
        assert_eq!(age(120), "2 min ago");
        assert_eq!(age(7300), "2 h ago");
        assert_eq!(age(90000), "yesterday");
        assert_eq!(age(200000), "2 days ago");
    }
}
