//! "Library": the pictures the daemon shuffles through. Add your own, set one, remove one.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use wallexpress_core::library;

use crate::util::{blocking, decode_file, file_name, Ctx};

const THUMB_W: i32 = 288;
const THUMB_H: i32 = 180;
/// Forget decoded thumbnails beyond this many (they are cheap to decode again).
const CACHE_LIMIT: usize = 400;

type Cache = Rc<RefCell<HashMap<String, gdk::Texture>>>;

/// The page, plus the buttons the menu bar's File menu presses.
pub struct Page {
    pub widget: gtk::Widget,
    pub add_files: gtk::Button,
    pub add_folder: gtk::Button,
}

pub fn build(ctx: Rc<Ctx>) -> Page {
    let store = gtk::StringList::new(&[]);
    let selection = gtk::SingleSelection::builder()
        .model(&store)
        .autoselect(false)
        .can_unselect(true)
        .build();
    let cache: Cache = Rc::default();

    // --- the grid ------------------------------------------------------------------------
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .width_request(156)
            .height_request(98)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        picture.add_css_class("card");
        picture.set_overflow(gtk::Overflow::Hidden);
        item.set_child(Some(&picture));
    });
    factory.connect_bind(glib::clone!(
        #[strong]
        cache,
        move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            let picture = item
                .child()
                .and_downcast::<gtk::Picture>()
                .expect("a picture");
            let path = item
                .item()
                .and_downcast::<gtk::StringObject>()
                .expect("a string")
                .string()
                .to_string();

            picture.set_tooltip_text(Some(&file_name(&path)));
            // Rows are recycled while scrolling: the widget name says which image this
            // widget is showing right now, so a slow decode can't paint the wrong one.
            picture.set_widget_name(&path);

            if let Some(texture) = cache.borrow().get(&path) {
                picture.set_paintable(Some(texture));
                return;
            }
            picture.set_paintable(None::<&gdk::Paintable>);

            let cache = Rc::clone(&cache);
            glib::spawn_future_local(async move {
                let p = path.clone();
                let decoded = blocking(move || decode_file(Path::new(&p), THUMB_W, THUMB_H)).await;
                if let Ok(image) = decoded {
                    let texture = image.into_texture();
                    let mut cache = cache.borrow_mut();
                    if cache.len() >= CACHE_LIMIT {
                        cache.clear();
                    }
                    cache.insert(path.clone(), texture.clone());
                    if picture.widget_name() == path {
                        picture.set_paintable(Some(&texture));
                    }
                }
            });
        }
    ));

    let grid = gtk::GridView::builder()
        .model(&selection)
        .factory(&factory)
        .min_columns(2)
        .max_columns(8)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&grid)
        .build();

    let empty = adw::StatusPage::builder()
        .icon_name("folder-pictures-symbolic")
        .title("Your library is empty")
        .description("Add some pictures or a whole folder, or find wallpapers in Discover.")
        .build();
    let pages = gtk::Stack::new();
    pages.add_named(&empty, Some("empty"));
    pages.add_named(&scroller, Some("grid"));

    // --- toolbar -------------------------------------------------------------------------
    let add_files_face = labelled("list-add-symbolic", "Add images");
    let add_folder_face = labelled("folder-new-symbolic", "Add folder");
    let remove_face = labelled("user-trash-symbolic", "Remove");
    let add_files = gtk::Button::builder()
        .child(&add_files_face)
        .tooltip_text("Add pictures to the library")
        .build();
    let add_folder = gtk::Button::builder()
        .child(&add_folder_face)
        .tooltip_text("Add every picture in a folder")
        .build();
    let set = gtk::Button::builder()
        .label("Set as wallpaper")
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let remove = gtk::Button::builder()
        .child(&remove_face)
        .tooltip_text("Delete the selected picture from the library")
        .css_classes(["destructive-action"])
        .sensitive(false)
        .build();
    let count = gtk::Label::builder()
        .hexpand(true)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["dim-label"])
        .build();

    let toolbar = gtk::Box::builder()
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(12)
        .margin_end(12)
        .build();
    toolbar.append(&add_files);
    toolbar.append(&add_folder);
    toolbar.append(&count);
    toolbar.append(&set);
    toolbar.append(&remove);

    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    page.append(&toolbar);
    page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    page.append(&pages);

    // On a narrow window the buttons shrink to icons, so the whole toolbar stays reachable.
    let bin = adw::BreakpointBin::builder()
        .width_request(300)
        .height_request(200)
        .child(&page)
        .build();
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        560.0,
        adw::LengthUnit::Sp,
    ));
    for face in [&add_files_face, &add_folder_face, &remove_face] {
        narrow.add_setter(face, "label", Some(&"".to_value()));
    }
    narrow.add_setter(&set, "label", Some(&"Set".to_value()));
    narrow.add_setter(&count, "visible", Some(&false.to_value()));
    bin.add_breakpoint(narrow);

    // --- keeping the list in step with the folder --------------------------------------------
    let refresh = {
        let (store, pages, count) = (store.clone(), pages.clone(), count.clone());
        move || {
            let (store, pages, count) = (store.clone(), pages.clone(), count.clone());
            glib::spawn_future_local(async move {
                let images = blocking(list_newest_first).await;
                let paths: Vec<String> = images
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
                store.splice(0, store.n_items(), &refs);
                pages.set_visible_child_name(if refs.is_empty() { "empty" } else { "grid" });
                count.set_label(&match refs.len() {
                    0 => String::new(),
                    1 => "1 image".to_string(),
                    n => format!("{n} images"),
                });
            });
        }
    };
    let refresh = Rc::new(refresh);
    refresh();

    // The folder changes when we add or remove, when the CLI adds, and when a download
    // finishes. Several events arrive together, so wait a moment and refresh once.
    if let Ok(dir) = library::library_dir() {
        if let Ok(monitor) = gio::File::for_path(dir)
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            let pending = Rc::new(Cell::new(false));
            let refresh = Rc::clone(&refresh);
            monitor.connect_changed(move |_, _, _, _| {
                if pending.replace(true) {
                    return;
                }
                let (pending, refresh) = (Rc::clone(&pending), Rc::clone(&refresh));
                glib::timeout_add_local_once(Duration::from_millis(400), move || {
                    pending.set(false);
                    refresh();
                });
            });
            // The monitor only works while it exists: give it to the page.
            page.connect_destroy(move |_| {
                monitor.cancel();
            });
        }
    }

    // --- actions -------------------------------------------------------------------------
    let selected_path = {
        let selection = selection.clone();
        move || -> Option<String> {
            selection
                .selected_item()
                .and_downcast::<gtk::StringObject>()
                .map(|s| s.string().to_string())
        }
    };

    selection.connect_selected_notify(glib::clone!(
        #[weak]
        set,
        #[weak]
        remove,
        move |s| {
            let has = s.selected() != gtk::INVALID_LIST_POSITION;
            set.set_sensitive(has);
            remove.set_sensitive(has);
        }
    ));

    let set_wallpaper = {
        let ctx = Rc::clone(&ctx);
        move |path: String| ctx.call("SetImage", Some((path,).to_variant()))
    };
    set.connect_clicked(glib::clone!(
        #[strong]
        selected_path,
        #[strong]
        set_wallpaper,
        move |_| {
            if let Some(path) = selected_path() {
                set_wallpaper(path);
            }
        }
    ));
    grid.connect_activate(glib::clone!(
        #[weak]
        store,
        #[strong]
        set_wallpaper,
        move |_, position| {
            if let Some(item) = store.string(position) {
                set_wallpaper(item.to_string());
            }
        }
    ));

    add_files.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| {
            let ctx = Rc::clone(&ctx);
            glib::spawn_future_local(async move {
                let dialog = image_dialog("Add images");
                if let Ok(files) = dialog.open_multiple_future(Some(&ctx.window)).await {
                    let paths = (0..files.n_items())
                        .filter_map(|i| files.item(i).and_downcast::<gio::File>())
                        .filter_map(|f| f.path())
                        .collect();
                    import(&ctx, paths).await;
                }
            });
        }
    ));
    add_folder.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| {
            let ctx = Rc::clone(&ctx);
            glib::spawn_future_local(async move {
                let dialog = gtk::FileDialog::builder()
                    .title("Add a folder of images")
                    .modal(true)
                    .build();
                if let Ok(folder) = dialog.select_folder_future(Some(&ctx.window)).await {
                    if let Some(path) = folder.path() {
                        import(&ctx, vec![path]).await;
                    }
                }
            });
        }
    ));

    remove.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        #[strong]
        selected_path,
        move |_| {
            let (ctx, path) = (Rc::clone(&ctx), selected_path());
            glib::spawn_future_local(async move {
                let Some(path) = path else { return };
                let dialog = adw::AlertDialog::builder()
                    .heading("Remove this image?")
                    .body(format!(
                        "“{}” will be deleted from your library. Your original file, if you \
                         added it from somewhere else, is not touched.",
                        glib::markup_escape_text(&file_name(&path))
                    ))
                    .build();
                dialog.add_responses(&[("cancel", "Cancel"), ("remove", "Remove")]);
                dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");
                if dialog.choose_future(Some(&ctx.window)).await != "remove" {
                    return;
                }
                match blocking(move || library::remove_image(Path::new(&path))).await {
                    Ok(()) => ctx.call("RefreshLibrary", None),
                    Err(e) => ctx.toast(&format!("Could not remove it: {e}")),
                }
            });
        }
    ));

    Page {
        widget: bin.upcast(),
        add_files,
        add_folder,
    }
}

/// A button face with an icon and a text, side by side.
fn labelled(icon: &str, text: &str) -> adw::ButtonContent {
    adw::ButtonContent::builder()
        .icon_name(icon)
        .label(text)
        .build()
}

fn image_dialog(title: &str) -> gtk::FileDialog {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Images"));
    filter.add_pixbuf_formats();
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    gtk::FileDialog::builder()
        .title(title)
        .modal(true)
        .filters(&filters)
        .default_filter(&filter)
        .build()
}

fn list_newest_first() -> Vec<PathBuf> {
    let mut images = library::list_images().unwrap_or_default();
    images.sort_by_key(|p| {
        Reverse(
            p.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH),
        )
    });
    images
}

async fn import(ctx: &Rc<Ctx>, paths: Vec<PathBuf>) {
    match blocking(move || library::import_paths(&paths)).await {
        Ok((0, _)) => ctx.toast("No supported images found"),
        Ok((added, skipped)) => {
            let mut message = format!("Added {added} image{}", if added == 1 { "" } else { "s" });
            if skipped > 0 {
                message += &format!(" ({skipped} skipped: not images)");
            }
            ctx.toast(&message);
            ctx.call("RefreshLibrary", None);
        }
        Err(e) => ctx.toast(&format!("Could not add: {e}")),
    }
}
