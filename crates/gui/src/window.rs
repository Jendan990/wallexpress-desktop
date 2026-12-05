//! The main window: header with the page switcher, a banner when the daemon is away, and
//! the pages themselves.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::daemon::Daemon;
use crate::util::Ctx;
use crate::{discover, library, now, schedules};

pub fn present(app: &adw::Application) {
    // A second launch just brings the existing window forward.
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("WallExpress")
        .default_width(980)
        .default_height(640)
        .width_request(360)
        .height_request(300)
        .build();
    let toasts = adw::ToastOverlay::new();
    window.set_content(Some(&toasts));
    window.present();

    connect(&window, &toasts);
}

/// Show "connecting", then the app, or an error page with a Retry button.
fn connect(window: &adw::ApplicationWindow, toasts: &adw::ToastOverlay) {
    let waiting = adw::StatusPage::builder().title("Connecting…").build();
    waiting.set_child(Some(
        &gtk::Spinner::builder()
            .spinning(true)
            .width_request(32)
            .height_request(32)
            .build(),
    ));
    toasts.set_child(Some(&chrome(&waiting, None)));

    let (window, toasts) = (window.clone(), toasts.clone());
    glib::spawn_future_local(async move {
        match Daemon::connect().await {
            Ok(daemon) => {
                let ctx = Rc::new(Ctx {
                    daemon,
                    toasts: toasts.clone(),
                    window: window.clone(),
                });
                toasts.set_child(Some(&main_view(&window, Rc::clone(&ctx))));
                // Not running (and not installed as a service)? Start it for the user.
                if let Err(message) = ctx.daemon.start().await {
                    ctx.toast(&message);
                }
            }
            Err(e) => {
                let retry = gtk::Button::builder()
                    .label("Try again")
                    .halign(gtk::Align::Center)
                    .css_classes(["suggested-action", "pill"])
                    .build();
                let failed = adw::StatusPage::builder()
                    .icon_name("dialog-warning-symbolic")
                    .title("Can't reach the WallExpress daemon")
                    .description(format!(
                        "{}\n\nInstall wallexpressd and its D-Bus service file (see the README), \
                         or start it with “wallexpressd”.",
                        glib::markup_escape_text(e.message())
                    ))
                    .child(&retry)
                    .build();
                toasts.set_child(Some(&chrome(&failed, None)));
                let (window, toasts) = (window.clone(), toasts.clone());
                retry.connect_clicked(move |_| connect(&window, &toasts));
            }
        }
    });
}

/// A header bar around some content.
fn chrome(content: &impl IsA<gtk::Widget>, header: Option<&adw::HeaderBar>) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(header.unwrap_or(&adw::HeaderBar::new()));
    view.set_content(Some(content));
    view
}

fn main_view(window: &adw::ApplicationWindow, ctx: Rc<Ctx>) -> adw::ToolbarView {
    let stack = adw::ViewStack::new();
    let add = |page: gtk::Widget, name: &str, title: &str, icon: &str| {
        stack.add_titled_with_icon(&page, Some(name), title, icon);
    };
    add(
        now::build(Rc::clone(&ctx)),
        "now",
        "Now",
        "image-x-generic-symbolic",
    );
    let library_page = library::build(Rc::clone(&ctx));
    add(
        library_page.widget.clone(),
        "library",
        "Library",
        "folder-pictures-symbolic",
    );
    add(
        schedules::build(Rc::clone(&ctx)),
        "schedules",
        "Schedules",
        "document-open-recent-symbolic",
    );
    add(
        discover::build(Rc::clone(&ctx)),
        "discover",
        "Discover",
        "system-search-symbolic",
    );

    install_actions(window, &ctx, &stack, &library_page);

    // Header: the switcher in the middle on wide windows; on narrow ones it moves to a bar
    // at the bottom.
    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    header.pack_end(&menu_button());

    let bar = adw::ViewSwitcherBar::builder().stack(&stack).build();
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        620.0,
        adw::LengthUnit::Sp,
    ));
    narrow.add_setter(&bar, "reveal", Some(&true.to_value()));
    narrow.add_setter(
        &header,
        "title-widget",
        Some(&adw::WindowTitle::new("WallExpress", "").to_value()),
    );
    window.add_breakpoint(narrow);
    // When the daemon goes away, say so (and offer to start it again).
    let banner = adw::Banner::builder()
        .title("The wallpaper daemon isn’t running")
        .button_label("Start")
        .build();
    banner.set_revealed(!ctx.daemon.running());
    banner.connect_button_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| ctx.call("ListSchedules", None) // any call starts the daemon
    ));
    ctx.daemon.connect_changed(glib::clone!(
        #[weak]
        banner,
        move |d| banner.set_revealed(!d.running())
    ));

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.add_top_bar(&banner);
    view.set_content(Some(&stack));
    view.add_bottom_bar(&bar);
    view
}

/// The actions behind the menu bar and the keyboard shortcuts (`app.*`). They need the
/// running window, so they are set up here rather than at startup; until then the menu
/// items are simply greyed out.
fn install_actions(
    window: &adw::ApplicationWindow,
    ctx: &Rc<Ctx>,
    stack: &adw::ViewStack,
    library: &library::Page,
) {
    let Some(app) = window.application() else {
        return;
    };
    let add = |name: &str, f: Box<dyn Fn()>| {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| f());
        app.add_action(&action);
    };

    add("next", {
        let ctx = Rc::clone(ctx);
        Box::new(move || ctx.call("Next", None))
    });
    add("toggle-pause", {
        let ctx = Rc::clone(ctx);
        Box::new(move || {
            let method = if ctx.daemon.paused() {
                "Resume"
            } else {
                "Pause"
            };
            ctx.call(method, None);
        })
    });
    for (name, button) in [
        ("add-images", &library.add_files),
        ("add-folder", &library.add_folder),
    ] {
        let (stack, button) = (stack.clone(), button.clone());
        add(
            name,
            Box::new(move || {
                stack.set_visible_child_name("library");
                button.emit_clicked();
            }),
        );
    }

    // app.show-page('now' | 'library' | 'schedules' | 'discover')
    let show = gio::SimpleAction::new("show-page", Some(glib::VariantTy::STRING));
    let stack = stack.clone();
    show.connect_activate(move |_, page| {
        if let Some(name) = page.and_then(|p| p.get::<String>()) {
            stack.set_visible_child_name(&name);
        }
    });
    app.add_action(&show);
}

fn menu_button() -> gtk::MenuButton {
    // The usual GNOME "hamburger" menu. (The full menu bar, for global-menu extensions and
    // the like, is built in main.rs.)
    let menu = gtk::gio::Menu::new();
    let help = gtk::gio::Menu::new();
    help.append(Some("Keyboard Shortcuts"), Some("app.shortcuts"));
    help.append(Some("About WallExpress"), Some("app.about"));
    menu.append_section(None, &help);
    let quit = gtk::gio::Menu::new();
    quit.append(Some("Quit"), Some("app.quit"));
    menu.append_section(None, &quit);
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .primary(true)
        .tooltip_text("Main menu")
        .build()
}
