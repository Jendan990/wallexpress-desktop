//! "Now": the current wallpaper, shuffle controls, interval and fit mode.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use wallexpress_core::config::{format_duration, parse_duration};
use wallexpress_core::meta;

use crate::util::{blocking, decode_file, file_name, Ctx};

/// Stands in for the path in `shown` while the desktop's own wallpaper is on display.
const SYSTEM: &str = "\0system";

const FIT_MODES: [(&str, &str); 6] = [
    ("zoom", "Zoom"),
    ("scaled", "Scaled"),
    ("stretched", "Stretched"),
    ("centered", "Centered"),
    ("spanned", "Spanned"),
    ("tiled", "Tiled"),
];

pub fn build(ctx: Rc<Ctx>) -> gtk::Widget {
    // --- the preview ---------------------------------------------------------------------
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .can_shrink(true)
        .height_request(280)
        .build();
    picture.add_css_class("card");
    picture.set_overflow(gtk::Overflow::Hidden);

    let empty = adw::StatusPage::builder()
        .icon_name("image-x-generic-symbolic")
        .title("No wallpaper yet")
        .description("Press Next to shuffle to one from your library.")
        .height_request(280)
        .build();
    empty.add_css_class("card");

    let preview = gtk::Stack::new();
    preview.add_named(&empty, Some("none"));
    preview.add_named(&picture, Some("picture"));

    let title = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .css_classes(["title-3"])
        .build();
    let credit = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .use_markup(true)
        .css_classes(["dim-label"])
        .build();

    // --- controls ------------------------------------------------------------------------
    let next = gtk::Button::builder()
        .label("Next wallpaper")
        .css_classes(["suggested-action", "pill"])
        .build();
    let pause = gtk::Button::builder()
        .label("Pause")
        .css_classes(["pill"])
        .build();
    let buttons = gtk::Box::builder()
        .spacing(12)
        .halign(gtk::Align::Start)
        .build();
    buttons.append(&next);
    buttons.append(&pause);

    let status = adw::ActionRow::builder().title("Status").build();
    status.add_css_class("property");
    let interval = adw::EntryRow::builder()
        .title("Shuffle every")
        .show_apply_button(true)
        .build();
    let fit = adw::ComboRow::builder()
        .title("Fit")
        .subtitle("How a picture is placed on the screen")
        .model(&gtk::StringList::new(
            &FIT_MODES
                .iter()
                .map(|(_, label)| *label)
                .collect::<Vec<_>>(),
        ))
        .build();

    let group = adw::PreferencesGroup::builder()
        .title("Shuffle")
        .description("Intervals look like 90s, 30m or 1h. Press Enter or the tick to apply.")
        .build();
    group.add(&status);
    group.add(&interval);
    group.add(&fit);

    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    column.append(&preview);
    let caption = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    caption.append(&title);
    caption.append(&credit);
    column.append(&caption);
    column.append(&buttons);
    column.append(&group);

    let clamp = adw::Clamp::builder()
        .maximum_size(760)
        .child(&column)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build();

    // --- actions -------------------------------------------------------------------------
    next.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| ctx.call("Next", None)
    ));
    pause.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| {
            let method = if ctx.daemon.paused() {
                "Resume"
            } else {
                "Pause"
            };
            ctx.call(method, None);
        }
    ));
    interval.connect_apply(glib::clone!(
        #[strong]
        ctx,
        move |row| match parse_duration(row.text().trim()) {
            Ok(seconds) => {
                row.remove_css_class("error");
                ctx.call("SetInterval", Some((seconds,).to_variant()));
            }
            Err(message) => {
                row.add_css_class("error");
                ctx.toast(&message);
            }
        }
    ));

    // While we write the daemon's values into the widgets, their own change handlers must
    // not send them straight back.
    let updating = Rc::new(Cell::new(false));
    fit.connect_selected_notify(glib::clone!(
        #[strong]
        ctx,
        #[strong]
        updating,
        move |row| {
            if updating.get() {
                return;
            }
            if let Some((mode, _)) = FIT_MODES.get(row.selected() as usize) {
                if ctx.daemon.fit_mode() != *mode {
                    ctx.call("SetFit", Some((mode.to_string(),).to_variant()));
                }
            }
        }
    ));

    // --- showing the daemon's state --------------------------------------------------------
    let shown = Rc::new(RefCell::new(String::new()));
    let refresh = {
        let ctx = Rc::clone(&ctx);
        let (picture, preview, title, credit) = (
            picture.clone(),
            preview.clone(),
            title.clone(),
            credit.clone(),
        );
        let (pause, status, interval, fit) =
            (pause.clone(), status.clone(), interval.clone(), fit.clone());
        let page = scroller.clone();
        move || {
            let d = &ctx.daemon;
            // Without the daemon there is nothing real to show or control.
            page.set_sensitive(d.running());
            updating.set(true);

            pause.set_label(if d.paused() { "Resume" } else { "Pause" });
            status.set_subtitle(&describe(
                d.paused(),
                d.effective_interval(),
                &d.active_rule(),
            ));

            if interval.focus_child().is_none() {
                interval.set_text(&format_duration(d.base_interval()));
                interval.remove_css_class("error");
            }
            if let Some(i) = FIT_MODES.iter().position(|(m, _)| *m == d.fit_mode()) {
                fit.set_selected(i as u32);
            }
            updating.set(false);

            let current = d.current();
            if current.is_empty() {
                // Nothing of ours yet: show what the desktop has, so the preview is never blank.
                if *shown.borrow() != SYSTEM {
                    *shown.borrow_mut() = SYSTEM.to_string();
                    show_system(&ctx, &picture, &preview, &title, &credit, &shown);
                }
            } else if *shown.borrow() != current {
                *shown.borrow_mut() = current.clone();
                show_current(&current, &picture, &preview, &title, &credit, &shown);
            }
        }
    };
    refresh();
    ctx.daemon.connect_changed(move |_| refresh());

    scroller.upcast()
}

fn describe(paused: bool, effective: u32, rule: &str) -> String {
    let by_rule = if rule.is_empty() {
        String::new()
    } else {
        format!(" · schedule “{rule}”")
    };
    if paused {
        "Paused".to_string()
    } else if effective == 0 {
        format!("Paused{by_rule}")
    } else {
        format!("Every {}{by_rule}", format_duration(effective))
    }
}

fn show_system(
    ctx: &Rc<Ctx>,
    picture: &gtk::Picture,
    preview: &gtk::Stack,
    title: &gtk::Label,
    credit: &gtk::Label,
    shown: &Rc<RefCell<String>>,
) {
    preview.set_visible_child_name("none");
    title.set_label("");
    credit.set_label("");
    if !ctx.daemon.running() {
        shown.borrow_mut().clear(); // try again when the daemon appears
        return;
    }

    let (ctx, picture, preview, title, credit, shown) = (
        Rc::clone(ctx),
        picture.clone(),
        preview.clone(),
        title.clone(),
        credit.clone(),
        Rc::clone(shown),
    );
    glib::spawn_future_local(async move {
        let path = match ctx.daemon.call("SystemWallpaper", None).await {
            Ok(v) => v.child_value(0).get::<String>().unwrap_or_default(),
            Err(_) => String::new(),
        };
        if path.is_empty() || *shown.borrow() != SYSTEM {
            return;
        }
        let p = path.clone();
        let decoded = blocking(move || decode_file(Path::new(&p), 1600, 900)).await;
        // Something of ours may have been set while this was loading.
        if *shown.borrow() != SYSTEM {
            return;
        }
        if let Ok(image) = decoded {
            picture.set_paintable(Some(&image.into_texture()));
            preview.set_visible_child_name("picture");
            title.set_label("Your current wallpaper");
            credit.set_label("Not set by WallExpress yet. Press Next to start shuffling.");
        }
    });
}

fn show_current(
    path: &str,
    picture: &gtk::Picture,
    preview: &gtk::Stack,
    title: &gtk::Label,
    credit: &gtk::Label,
    shown: &Rc<RefCell<String>>,
) {
    if path.is_empty() {
        preview.set_visible_child_name("none");
        title.set_label("");
        credit.set_label("");
        return;
    }

    title.set_label(&file_name(path));
    match meta::load(Path::new(path)) {
        Some(m) => {
            let who = match &m.author {
                Some(a) => format!(
                    "{} · by {}",
                    glib::markup_escape_text(&m.provider),
                    glib::markup_escape_text(a)
                ),
                None => glib::markup_escape_text(&m.provider).to_string(),
            };
            credit.set_markup(&format!(
                "<a href=\"{}\">{who}</a>",
                glib::markup_escape_text(&m.page_url)
            ));
        }
        None => credit.set_label("From your own images"),
    }

    let (path, picture, preview, shown) = (
        path.to_string(),
        picture.clone(),
        preview.clone(),
        Rc::clone(shown),
    );
    glib::spawn_future_local(async move {
        let p = path.clone();
        let decoded = blocking(move || decode_file(Path::new(&p), 1600, 900)).await;
        // The wallpaper may have changed again while this was decoding.
        if *shown.borrow() != path {
            return;
        }
        match decoded {
            Ok(image) => {
                picture.set_paintable(Some(&image.into_texture()));
                preview.set_visible_child_name("picture");
            }
            Err(_) => preview.set_visible_child_name("none"),
        }
    });
}
