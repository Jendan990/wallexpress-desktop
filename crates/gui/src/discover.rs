//! "Discover": search an online source (Wallhaven), look at wallpapers, and download one or
//! many into the library.
//!
//! The grid looks like the Library's (same compact tiles, so you see a lot at once) and keeps
//! loading pages as you scroll. Click a tile for a bigger preview; tick tiles to download
//! several at once. Network work runs on worker threads, so the window never freezes, and
//! everything that comes back is checked by the providers crate (allowed hosts, size limits,
//! SFW only).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use wallexpress_core::library;
use wallexpress_providers::{existing_download, Photo, SearchQuery, Sort};

use crate::util::{blocking, decode_bytes, decode_file, Ctx};

const PROVIDER: &str = "wallhaven";

const THUMB_W: i32 = 156;
const THUMB_H: i32 = 98;
/// Forget decoded previews beyond this many (they are cheap to fetch again).
const CACHE_LIMIT: usize = 400;
/// Start the next page when this close (in pixels) to the end of the list.
const LOAD_AHEAD: f64 = 500.0;

const SORTS: [(&str, Sort); 6] = [
    ("Top", Sort::Toplist),
    ("Latest", Sort::Latest),
    ("Random", Sort::Random),
    ("Most relevant", Sort::Relevance),
    ("Most viewed", Sort::Views),
    ("Most favorited", Sort::Favorites),
];
const SIZES: [(&str, Option<(u32, u32)>); 4] = [
    ("Any size", None),
    ("At least 1920×1080", Some((1920, 1080))),
    ("At least 2560×1440", Some((2560, 1440))),
    ("At least 3840×2160", Some((3840, 2160))),
];
const RATIOS: [(&str, Option<&str>); 4] = [
    ("Any shape", None),
    ("16:9", Some("16x9")),
    ("16:10", Some("16x10")),
    ("21:9", Some("21x9")),
];
const CATEGORIES: [(&str, &[&str]); 4] = [
    ("All kinds", &[]),
    ("General", &["general"]),
    ("Anime", &["anime"]),
    ("People", &["people"]),
];

fn dropdown(labels: impl IntoIterator<Item = &'static str>) -> gtk::DropDown {
    let labels: Vec<&str> = labels.into_iter().collect();
    gtk::DropDown::from_strings(&labels)
}

/// What the page remembers between a search and the next page.
struct Search {
    query: SearchQuery,
    last_page: u32,
    /// Bumped by every new search, so late answers to an old one are dropped.
    generation: u64,
}

struct Ui {
    ctx: Rc<Ctx>,
    store: gio::ListStore,
    stack: gtk::Stack,
    message: adw::StatusPage,
    bar: gtk::ActionBar,
    bar_label: gtk::Label,
    download: gtk::Button,
    search: RefCell<Search>,
    busy: Cell<bool>,
    /// Ids ticked for download.
    selected: RefCell<HashSet<String>>,
    /// Ids already in the library.
    owned: RefCell<HashSet<String>>,
    /// True while we change a tick box ourselves, so its handler stays quiet.
    binding: Cell<bool>,
    previews: RefCell<HashMap<String, gdk::Texture>>,
}

impl Ui {
    fn photo_at(&self, position: u32) -> Option<Photo> {
        let item = self.store.item(position)?;
        let boxed = item.downcast::<glib::BoxedAnyObject>().ok()?;
        let photo = boxed.borrow::<Photo>().clone();
        Some(photo)
    }

    fn photos(&self) -> Vec<Photo> {
        (0..self.store.n_items())
            .filter_map(|i| self.photo_at(i))
            .collect()
    }

    /// Redraw the tiles for these ids. A tile is only redrawn when its item is replaced
    /// (announcing the very same item as "changed" is not enough), so swap in a fresh item.
    fn refresh_tiles(&self, ids: &HashSet<String>) {
        for i in 0..self.store.n_items() {
            if let Some(photo) = self.photo_at(i).filter(|p| ids.contains(&p.id)) {
                self.store.splice(i, 1, &[glib::BoxedAnyObject::new(photo)]);
            }
        }
    }

    fn update_bar(&self) {
        let n = self.selected.borrow().len();
        self.bar.set_revealed(n > 0);
        self.bar_label.set_label(&format!("{n} selected"));
    }

    fn clear_selection(&self) {
        let ids = std::mem::take(&mut *self.selected.borrow_mut());
        self.update_bar();
        self.refresh_tiles(&ids);
    }

    fn mark_owned(&self, ids: &HashSet<String>) {
        self.owned.borrow_mut().extend(ids.iter().cloned());
        self.refresh_tiles(ids);
    }

    fn remember_preview(&self, id: &str, texture: &gdk::Texture) {
        let mut cache = self.previews.borrow_mut();
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(id.to_string(), texture.clone());
    }
}

pub fn build(ctx: Rc<Ctx>) -> gtk::Widget {
    // --- search and filters --------------------------------------------------------------
    let entry = gtk::SearchEntry::builder()
        .placeholder_text("Search wallpapers")
        .hexpand(true)
        .build();
    let sort = dropdown(SORTS.iter().map(|(l, _)| *l));
    let size = dropdown(SIZES.iter().map(|(l, _)| *l));
    let ratio = dropdown(RATIOS.iter().map(|(l, _)| *l));
    let category = dropdown(CATEGORIES.iter().map(|(l, _)| *l));

    let filters = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    for (label, dd) in [
        ("Sort by", &sort),
        ("Size", &size),
        ("Shape", &ratio),
        ("Kind", &category),
    ] {
        let row = gtk::Box::builder().spacing(12).build();
        row.append(
            &gtk::Label::builder()
                .label(label)
                .xalign(0.0)
                .width_chars(8)
                .build(),
        );
        row.append(dd);
        filters.append(&row);
    }
    filters.append(
        &gtk::Label::builder()
            .label(
                "Wallpapers from Wallhaven, safe-for-work only. Pictures belong to their owners.",
            )
            .css_classes(["dim-label", "caption"])
            .wrap(true)
            .xalign(0.0)
            .max_width_chars(34)
            .margin_top(6)
            .build(),
    );
    let filter_button = gtk::MenuButton::builder()
        .label("Filters")
        .popover(&gtk::Popover::builder().child(&filters).build())
        .build();

    let top = gtk::Box::builder()
        .spacing(6)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(12)
        .build();
    top.append(&entry);
    top.append(&filter_button);

    // --- the grid ------------------------------------------------------------------------
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection = gtk::NoSelection::new(Some(store.clone()));
    let grid = gtk::GridView::builder()
        .model(&selection)
        .min_columns(2)
        .max_columns(8)
        .single_click_activate(true)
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

    // The bar that appears once something is ticked.
    let bar_label = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    let select_all = gtk::Button::builder()
        .label("Select all")
        .css_classes(["flat"])
        .build();
    let clear = gtk::Button::builder()
        .label("Clear")
        .css_classes(["flat"])
        .build();
    let download_face = adw::ButtonContent::builder()
        .icon_name("folder-download-symbolic")
        .label("Download")
        .build();
    let download = gtk::Button::builder()
        .child(&download_face)
        .css_classes(["suggested-action"])
        .build();
    let bar = gtk::ActionBar::new();
    bar.pack_start(&bar_label);
    bar.pack_end(&download);
    bar.pack_end(&clear);
    bar.pack_end(&select_all);
    bar.set_revealed(false);

    let results = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    results.append(&scroller);
    results.append(&bar);

    let message = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title("Find wallpapers")
        .build();
    let loading = gtk::Spinner::builder()
        .spinning(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .width_request(32)
        .height_request(32)
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&results, Some("results"));
    stack.add_named(&message, Some("message"));
    stack.add_named(&loading, Some("loading"));
    stack.set_visible_child_name("loading");

    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    page.append(&top);
    page.append(&stack);

    // Narrow window: the selection bar's buttons shrink so all of them stay visible.
    let bin = adw::BreakpointBin::builder()
        .width_request(300)
        .height_request(200)
        .child(&page)
        .build();
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        480.0,
        adw::LengthUnit::Sp,
    ));
    narrow.add_setter(&download_face, "label", Some(&"".to_value()));
    narrow.add_setter(&select_all, "label", Some(&"All".to_value()));
    bin.add_breakpoint(narrow);

    let ui = Rc::new(Ui {
        ctx,
        store,
        stack,
        message,
        bar,
        bar_label,
        download: download.clone(),
        search: RefCell::new(Search {
            query: SearchQuery::default(),
            last_page: 1,
            generation: 0,
        }),
        busy: Cell::new(false),
        selected: RefCell::default(),
        owned: RefCell::default(),
        binding: Cell::new(false),
        previews: RefCell::default(),
    });

    // --- tiles ---------------------------------------------------------------------------
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup({
        let ui = Rc::clone(&ui);
        move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            item.set_child(Some(&new_tile(&ui)));
        }
    });
    factory.connect_bind({
        let ui = Rc::clone(&ui);
        move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            let tile = item.child().and_downcast::<gtk::Overlay>().expect("a tile");
            let boxed = item
                .item()
                .and_downcast::<glib::BoxedAnyObject>()
                .expect("a photo");
            let photo = boxed.borrow::<Photo>().clone();
            bind_tile(&ui, &tile, photo);
        }
    });
    grid.set_factory(Some(&factory));

    grid.connect_activate({
        let ui = Rc::clone(&ui);
        move |_, position| {
            if let Some(photo) = ui.photo_at(position) {
                open_preview(&ui, photo);
            }
        }
    });

    // --- selection bar -------------------------------------------------------------------
    select_all.connect_clicked({
        let ui = Rc::clone(&ui);
        move |_| {
            let ids: HashSet<String> = ui.photos().into_iter().map(|p| p.id).collect();
            *ui.selected.borrow_mut() = ids.clone();
            ui.update_bar();
            ui.refresh_tiles(&ids);
        }
    });
    clear.connect_clicked({
        let ui = Rc::clone(&ui);
        move |_| ui.clear_selection()
    });
    download.connect_clicked({
        let ui = Rc::clone(&ui);
        move |_| download_selected(&ui)
    });

    // --- searching -----------------------------------------------------------------------
    let start = {
        let (entry, sort, size, ratio, category) = (
            entry.clone(),
            sort.clone(),
            size.clone(),
            ratio.clone(),
            category.clone(),
        );
        let ui = Rc::clone(&ui);
        Rc::new(move || {
            let query = SearchQuery {
                text: entry.text().trim().to_string(),
                page: 1,
                min_resolution: SIZES.get(size.selected() as usize).and_then(|s| s.1),
                ratio: RATIOS
                    .get(ratio.selected() as usize)
                    .and_then(|r| r.1)
                    .map(str::to_string),
                sort: SORTS
                    .get(sort.selected() as usize)
                    .map(|s| s.1)
                    .unwrap_or_default(),
                categories: CATEGORIES
                    .get(category.selected() as usize)
                    .map(|c| c.1.iter().map(|s| s.to_string()).collect())
                    .unwrap_or_default(),
            };
            fetch(&ui, query, true);
        })
    };
    entry.connect_activate({
        let start = Rc::clone(&start);
        move |_| start()
    });
    entry.connect_search_changed({
        // Typing searches by itself once you pause (SearchEntry waits a moment for us).
        let start = Rc::clone(&start);
        move |_| start()
    });
    for dd in [&sort, &size, &ratio, &category] {
        let start = Rc::clone(&start);
        dd.connect_selected_notify(move |_| start());
    }

    // --- more pages as you scroll --------------------------------------------------------
    let adjustment = scroller.vadjustment();
    adjustment.connect_value_changed({
        let ui = Rc::clone(&ui);
        move |adj| near_the_end(&ui, adj)
    });
    adjustment.connect_changed({
        let ui = Rc::clone(&ui);
        move |adj| near_the_end(&ui, adj)
    });

    // Browse something as soon as the page is first shown, not at app start.
    let started = Cell::new(false);
    page.connect_map(move |_| {
        if !started.replace(true) {
            start();
        }
    });

    bin.upcast()
}

// --- tiles -------------------------------------------------------------------------------

/// A tile: the picture, a tick box (top left), the size (bottom left) and a mark when it is
/// already in the library (bottom right). The children are found again by order in `bind_tile`.
fn new_tile(ui: &Rc<Ui>) -> gtk::Overlay {
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .can_shrink(true)
        .width_request(THUMB_W)
        .height_request(THUMB_H)
        .build();
    picture.add_css_class("card");
    picture.set_overflow(gtk::Overflow::Hidden);

    let tick = gtk::CheckButton::builder()
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_top(6)
        .margin_start(6)
        .tooltip_text("Select for download")
        .css_classes(["selection-mode"])
        .build();
    tick.connect_toggled({
        let ui = Rc::clone(ui);
        move |tick| {
            if ui.binding.get() {
                return;
            }
            let id = tick.widget_name().to_string();
            if tick.is_active() {
                ui.selected.borrow_mut().insert(id);
            } else {
                ui.selected.borrow_mut().remove(&id);
            }
            ui.update_bar();
        }
    });

    let size = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .valign(gtk::Align::End)
        .margin_bottom(6)
        .margin_start(6)
        .css_classes(["osd", "caption-heading"])
        .build();
    let owned = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .margin_bottom(6)
        .margin_end(6)
        .tooltip_text("In your library")
        .css_classes(["osd"])
        .build();

    let tile = gtk::Overlay::builder()
        .child(&picture)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    tile.add_overlay(&tick);
    tile.add_overlay(&size);
    tile.add_overlay(&owned);
    tile
}

fn bind_tile(ui: &Rc<Ui>, tile: &gtk::Overlay, photo: Photo) {
    let picture = tile
        .child()
        .and_downcast::<gtk::Picture>()
        .expect("a picture");
    // The overlays were added in this order (see `new_tile`); `first_child` is the picture.
    let tick = picture
        .next_sibling()
        .and_downcast::<gtk::CheckButton>()
        .expect("a tick box");
    let size = tick
        .next_sibling()
        .and_downcast::<gtk::Label>()
        .expect("a label");
    let owned = size
        .next_sibling()
        .and_downcast::<gtk::Image>()
        .expect("an image");

    // Tiles are recycled while scrolling: the widget name says which wallpaper a widget is
    // showing right now, so a slow download can't paint the wrong one.
    picture.set_widget_name(&photo.id);
    tick.set_widget_name(&photo.id);
    size.set_label(&format!("{}×{}", photo.width, photo.height));
    owned.set_visible(ui.owned.borrow().contains(&photo.id));

    ui.binding.set(true);
    tick.set_active(ui.selected.borrow().contains(&photo.id));
    ui.binding.set(false);

    if let Some(texture) = ui.previews.borrow().get(&photo.id) {
        picture.set_paintable(Some(texture));
        return;
    }
    picture.set_paintable(None::<&gdk::Paintable>);

    let ui = Rc::clone(ui);
    glib::spawn_future_local(async move {
        let id = photo.id.clone();
        if let Some(texture) = fetch_preview(photo).await {
            ui.remember_preview(&id, &texture);
            if picture.widget_name() == id {
                picture.set_paintable(Some(&texture));
            }
        }
    });
}

/// The small preview image of a wallpaper, fetched and decoded on a worker thread.
async fn fetch_preview(photo: Photo) -> Option<gdk::Texture> {
    blocking(move || {
        let provider = wallexpress_providers::by_id(PROVIDER).ok_or("source not found")?;
        let bytes = provider.thumbnail(&photo).map_err(|e| e.to_string())?;
        decode_bytes(&bytes)
    })
    .await
    .ok()
    .map(|image| image.into_texture())
}

// --- searching ---------------------------------------------------------------------------

/// Load the next page when the list is nearly scrolled to its end.
fn near_the_end(ui: &Rc<Ui>, adjustment: &gtk::Adjustment) {
    let more = {
        let s = ui.search.borrow();
        s.query.page < s.last_page
    };
    if !more || ui.busy.get() || ui.store.n_items() == 0 {
        return;
    }
    let left = adjustment.upper() - (adjustment.value() + adjustment.page_size());
    if left < LOAD_AHEAD {
        let next = {
            let s = ui.search.borrow();
            SearchQuery {
                page: s.query.page + 1,
                ..s.query.clone()
            }
        };
        fetch(ui, next, false);
    }
}

/// Run a search on a worker thread and show what comes back.
fn fetch(ui: &Rc<Ui>, query: SearchQuery, fresh: bool) {
    let generation = {
        let mut s = ui.search.borrow_mut();
        if fresh {
            s.generation += 1;
        } else if ui.busy.get() {
            return;
        }
        s.generation
    };
    ui.busy.set(true);
    if fresh {
        ui.stack.set_visible_child_name("loading");
    }

    let ui = Rc::clone(ui);
    glib::spawn_future_local(async move {
        let q = query.clone();
        let result = blocking(move || {
            let provider = wallexpress_providers::by_id(PROVIDER).ok_or("source not found")?;
            let found = provider.search(&q).map_err(|e| e.to_string())?;
            // Which of these are in the library already (one cheap folder check each).
            let have: HashSet<String> = library::library_dir()
                .map(|dir| {
                    found
                        .photos
                        .iter()
                        .filter(|p| existing_download(&dir, p.provider, &p.id).is_some())
                        .map(|p| p.id.clone())
                        .collect()
                })
                .unwrap_or_default();
            Ok::<_, String>((found, have))
        })
        .await;

        if ui.search.borrow().generation != generation {
            return; // a newer search replaced this one
        }
        ui.busy.set(false);

        match result {
            Err(message) => {
                if fresh {
                    ui.message.set_icon_name(Some("dialog-warning-symbolic"));
                    ui.message.set_title("Couldn’t load wallpapers");
                    ui.message
                        .set_description(Some(&glib::markup_escape_text(&message)));
                    ui.stack.set_visible_child_name("message");
                } else {
                    ui.ctx.toast(&message);
                    // Stop asking for more until the next search; otherwise scrolling at the
                    // end of the list would repeat the failing request.
                    ui.search.borrow_mut().last_page = 0;
                }
            }
            Ok((found, have)) => {
                if fresh {
                    ui.store.remove_all();
                    ui.selected.borrow_mut().clear();
                    ui.owned.borrow_mut().clear();
                    ui.update_bar();
                }
                if found.photos.is_empty() && fresh {
                    ui.message.set_icon_name(Some("system-search-symbolic"));
                    ui.message.set_title("Nothing found");
                    ui.message
                        .set_description(Some("Try other words, or loosen the size and shape."));
                    ui.stack.set_visible_child_name("message");
                    ui.search.borrow_mut().last_page = 0;
                    return;
                }
                let empty_page = found.photos.is_empty();
                ui.owned.borrow_mut().extend(have);
                for photo in found.photos {
                    ui.store.append(&glib::BoxedAnyObject::new(photo));
                }
                {
                    let mut s = ui.search.borrow_mut();
                    s.query = query;
                    s.query.page = found.page;
                    s.last_page = if empty_page { 0 } else { found.last_page };
                }
                ui.stack.set_visible_child_name("results");
            }
        }
    });
}

// --- downloading -------------------------------------------------------------------------

/// Download one wallpaper into the library (nothing happens if it is already there).
/// Returns where it is, and whether it was new.
async fn save(photo: Photo) -> Result<(PathBuf, bool), String> {
    blocking(move || {
        let provider = wallexpress_providers::by_id(PROVIDER).ok_or("source not found")?;
        wallexpress_providers::save_photo(provider.as_ref(), &photo).map_err(|e| e.to_string())
    })
    .await
}

/// Download everything that is ticked, one after the other (kind to the server, and the
/// progress is easy to follow).
fn download_selected(ui: &Rc<Ui>) {
    let chosen = ui.selected.borrow().clone();
    let photos: Vec<Photo> = ui
        .photos()
        .into_iter()
        .filter(|p| chosen.contains(&p.id))
        .collect();
    if photos.is_empty() {
        return;
    }

    ui.download.set_sensitive(false);
    let ui = Rc::clone(ui);
    glib::spawn_future_local(async move {
        let total = photos.len();
        let (mut added, mut already) = (0, 0);
        let mut failed: Vec<String> = Vec::new();
        let mut done_ids = HashSet::new();

        for (i, photo) in photos.into_iter().enumerate() {
            ui.bar_label
                .set_label(&format!("Downloading {} of {total}…", i + 1));
            let id = photo.id.clone();
            match save(photo).await {
                Ok((_, true)) => {
                    added += 1;
                    done_ids.insert(id);
                }
                Ok((_, false)) => {
                    already += 1;
                    done_ids.insert(id);
                }
                Err(message) => failed.push(message),
            }
        }

        // What succeeded is no longer "selected"; anything that failed stays ticked to retry.
        ui.selected.borrow_mut().retain(|id| !done_ids.contains(id));
        ui.mark_owned(&done_ids);
        ui.update_bar();
        ui.download.set_sensitive(true);

        if added > 0 {
            ui.ctx.call("RefreshLibrary", None);
        }
        let mut message = match added {
            0 => String::from("Nothing new was added"),
            1 => String::from("Added 1 wallpaper"),
            n => format!("Added {n} wallpapers"),
        };
        if already > 0 {
            message += &format!(" ({already} already in your library)");
        }
        if let Some(first) = failed.first() {
            message += &format!(". {} failed: {first}", failed.len());
        }
        ui.ctx.toast(&message);
    });
}

// --- the preview -------------------------------------------------------------------------

/// A larger look at one wallpaper: the small preview straight away, then the full picture
/// as soon as it has downloaded (to a cache folder that is cleaned up when you close this).
fn open_preview(ui: &Rc<Ui>, photo: Photo) {
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .can_shrink(true)
        .hexpand(true)
        .vexpand(true)
        .build();

    // Over the picture: the size and source on the left, "loading" on the right.
    let info = gtk::Label::builder()
        .use_markup(true)
        .label(format!(
            "{}×{} · <a href=\"{}\">{}</a>",
            photo.width,
            photo.height,
            glib::markup_escape_text(&photo.page_url),
            glib::markup_escape_text(photo.provider),
        ))
        .halign(gtk::Align::Start)
        .valign(gtk::Align::End)
        .margin_bottom(12)
        .margin_start(12)
        .css_classes(["osd", "caption-heading"])
        .build();
    let loading = gtk::Spinner::builder()
        .spinning(true)
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .margin_bottom(12)
        .margin_end(12)
        .tooltip_text("Loading the full size…")
        .css_classes(["osd"])
        .build();
    let overlay = gtk::Overlay::builder().child(&picture).build();
    overlay.add_overlay(&info);
    overlay.add_overlay(&loading);

    let owned_now = ui.owned.borrow().contains(&photo.id);
    let add = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("folder-download-symbolic")
                .label(if owned_now { "In library" } else { "Add" })
                .build(),
        )
        .tooltip_text("Add to my library")
        .sensitive(!owned_now)
        .build();
    let set = gtk::Button::builder()
        .label("Set")
        .tooltip_text("Download and use it as the wallpaper")
        .css_classes(["suggested-action"])
        .build();
    let header = adw::HeaderBar::new();
    header.pack_start(&add);
    header.pack_end(&set);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&overlay));
    let dialog = adw::Dialog::builder()
        .title("Preview")
        .content_width(960)
        .content_height(620)
        .child(&view)
        .build();

    // The cache file for the full-size picture (when it isn't in the library already).
    let temp: Rc<RefCell<Option<PathBuf>>> = Rc::default();
    let closed = Rc::new(Cell::new(false));
    dialog.connect_closed({
        let (temp, closed) = (Rc::clone(&temp), Rc::clone(&closed));
        move |_| {
            closed.set(true);
            if let Some(path) = temp.borrow_mut().take() {
                let _ = std::fs::remove_file(path);
            }
        }
    });

    // Add / Set: both go through the library; Set then asks the daemon to show it.
    for (button, use_now) in [(&add, false), (&set, true)] {
        let (ui, photo, add) = (Rc::clone(ui), photo.clone(), add.clone());
        button.connect_clicked(move |button| {
            let (ui, photo, add, button) =
                (Rc::clone(&ui), photo.clone(), add.clone(), button.clone());
            button.set_sensitive(false);
            glib::spawn_future_local(async move {
                let id = photo.id.clone();
                match save(photo).await {
                    Ok((path, is_new)) => {
                        ui.mark_owned(&HashSet::from([id]));
                        add.set_sensitive(false);
                        if is_new {
                            ui.ctx.call("RefreshLibrary", None);
                        }
                        if use_now {
                            ui.ctx.call(
                                "SetImage",
                                Some((path.to_string_lossy().into_owned(),).to_variant()),
                            );
                        } else {
                            ui.ctx.toast("Added to your library");
                        }
                    }
                    Err(message) => {
                        button.set_sensitive(true);
                        ui.ctx.toast(&message);
                    }
                }
            });
        });
    }

    // Load: small preview first (usually cached by the grid), then the real picture.
    {
        let (ui, photo, picture, loading) = (
            Rc::clone(ui),
            photo.clone(),
            picture.clone(),
            loading.clone(),
        );
        glib::spawn_future_local(async move {
            let cached = ui.previews.borrow().get(&photo.id).cloned();
            let small = match cached {
                Some(texture) => Some(texture),
                None => fetch_preview(photo.clone()).await,
            };
            if let (Some(texture), false) = (small, closed.get()) {
                picture.set_paintable(Some(&texture));
            }

            let id = photo.id.clone();
            let full = blocking(move || -> Result<(PathBuf, bool, _), String> {
                let provider = wallexpress_providers::by_id(PROVIDER).ok_or("source not found")?;
                // Already downloaded? Use that copy; otherwise fetch into the cache folder.
                let library_copy = library::library_dir()
                    .ok()
                    .and_then(|dir| existing_download(&dir, photo.provider, &id));
                let (path, is_temp) = match library_copy {
                    Some(path) => (path, false),
                    None => {
                        let dir = glib::user_cache_dir().join("wallexpress").join("preview");
                        let path = provider.download(&photo, &dir).map_err(|e| e.to_string())?;
                        (path, true)
                    }
                };
                let image = decode_file(&path, 2200, 1400)?;
                Ok((path, is_temp, image))
            })
            .await;

            match full {
                Ok((path, is_temp, image)) => {
                    if is_temp {
                        if closed.get() {
                            let _ = std::fs::remove_file(&path);
                            return;
                        }
                        *temp.borrow_mut() = Some(path);
                    }
                    if !closed.get() {
                        picture.set_paintable(Some(&image.into_texture()));
                    }
                }
                Err(message) => {
                    if !closed.get() {
                        ui.ctx
                            .toast(&format!("Couldn’t load the full size: {message}"));
                    }
                }
            }
            loading.set_visible(false);
        });
    }

    dialog.present(Some(&ui.ctx.window));
}
