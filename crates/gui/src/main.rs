//! WallExpress, the app: a GTK 4 + libadwaita window on top of the daemon.

mod daemon;
mod discover;
mod library;
mod now;
mod schedules;
mod util;
mod window;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.wallexpress.WallExpress";
const APP_NAME: &str = "WallExpress";

fn main() -> glib::ExitCode {
    // The name people see (window list, about box) instead of the "org.wallexpress..." id.
    // The desktop shell takes it from the .desktop file; see packaging/ for installing one.
    glib::set_application_name(APP_NAME);
    glib::set_prgname(Some(APP_ID));

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|app| {
        use_bundled_icon();
        gtk::Window::set_default_icon_name(APP_ID);
        install_app_actions(app);
        app.set_menubar(Some(&menu_bar()));
    });
    app.connect_activate(window::present);
    app.run()
}

/// When run from a source checkout (`cargo run`), the icon isn't installed anywhere yet, so
/// look for it in the repository's packaging folder too.
fn use_bundled_icon() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let theme = gtk::IconTheme::for_display(&display);
    let from_checkout = std::env::current_exe().ok().and_then(|exe| {
        exe.ancestors()
            .map(|dir| dir.join("packaging/icons"))
            .find(|dir| dir.is_dir())
    });
    if let Some(dir) = from_checkout {
        theme.add_search_path(dir);
    }
}

/// Actions that don't depend on the window: quit, about, the shortcuts list.
fn install_app_actions(app: &adw::Application) {
    let quit = gio::SimpleAction::new("quit", None);
    quit.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| app.quit()
    ));
    app.add_action(&quit);

    let about = gio::SimpleAction::new("about", None);
    about.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| {
            adw::AboutDialog::builder()
                .application_name(APP_NAME)
                .application_icon(APP_ID)
                .developer_name("WallExpress")
                .version(env!("CARGO_PKG_VERSION"))
                .comments("Wallpaper schedules, your own pictures, and wallpapers from the web.")
                .license_type(gtk::License::MitX11)
                .build()
                .present(app.active_window().as_ref());
        }
    ));
    app.add_action(&about);

    let shortcuts = gio::SimpleAction::new("shortcuts", None);
    shortcuts.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| show_shortcuts(app.active_window().as_ref())
    ));
    app.add_action(&shortcuts);

    // Keyboard shortcuts. Menu items show them automatically.
    for (action, keys) in [
        ("app.quit", &["<Control>q"][..]),
        ("app.shortcuts", &["<Control>question", "<Control>F1"]),
        ("app.next", &["<Control>n"]),
        ("app.toggle-pause", &["<Control>p"]),
        ("app.add-images", &["<Control>o"]),
        ("app.add-folder", &["<Control><Shift>o"]),
        ("app.show-page('now')", &["<Alt>1"]),
        ("app.show-page('library')", &["<Alt>2"]),
        ("app.show-page('schedules')", &["<Alt>3"]),
        ("app.show-page('discover')", &["<Alt>4"]),
    ] {
        app.set_accels_for_action(action, keys);
    }
}

/// The application menu bar. GNOME's own windows don't show one, so neither do we, but it is
/// exported on the session bus, which is what global-menu extensions and similar tools read.
fn menu_bar() -> gio::Menu {
    let item = |menu: &gio::Menu, label: &str, action: &str| menu.append(Some(label), Some(action));

    let file = gio::Menu::new();
    let add = gio::Menu::new();
    item(&add, "_Add Images…", "app.add-images");
    item(&add, "Add _Folder…", "app.add-folder");
    file.append_section(None, &add);
    let quit = gio::Menu::new();
    item(&quit, "_Quit", "app.quit");
    file.append_section(None, &quit);

    let wallpaper = gio::Menu::new();
    item(&wallpaper, "_Next Wallpaper", "app.next");
    item(&wallpaper, "_Pause or Resume", "app.toggle-pause");

    let view = gio::Menu::new();
    item(&view, "_Now", "app.show-page('now')");
    item(&view, "_Library", "app.show-page('library')");
    item(&view, "_Schedules", "app.show-page('schedules')");
    item(&view, "_Discover", "app.show-page('discover')");

    let help = gio::Menu::new();
    item(&help, "_Keyboard Shortcuts", "app.shortcuts");
    item(&help, "_About WallExpress", "app.about");

    let bar = gio::Menu::new();
    bar.append_submenu(Some("_File"), &file);
    bar.append_submenu(Some("_Wallpaper"), &wallpaper);
    bar.append_submenu(Some("_View"), &view);
    bar.append_submenu(Some("_Help"), &help);
    bar
}

/// The keyboard shortcuts window (Ctrl+?).
#[allow(deprecated)] // GtkShortcutsWindow is deprecated in GTK 4.18 but still works everywhere
fn show_shortcuts(parent: Option<&gtk::Window>) {
    // The builder finds these classes by name, so make sure they are registered.
    gtk::ShortcutsWindow::static_type();
    gtk::ShortcutsSection::static_type();
    gtk::ShortcutsGroup::static_type();
    gtk::ShortcutsShortcut::static_type();

    let group = |title: &str, rows: &[(&str, &str)]| {
        let mut xml = format!(
            "<child><object class=\"GtkShortcutsGroup\"><property name=\"title\">{title}</property>"
        );
        for (label, keys) in rows {
            xml += &format!(
                "<child><object class=\"GtkShortcutsShortcut\">\
                 <property name=\"title\">{label}</property>\
                 <property name=\"accelerator\">{keys}</property></object></child>"
            );
        }
        xml + "</object></child>"
    };
    let xml = format!(
        "<interface><object class=\"GtkShortcutsWindow\" id=\"window\">\
         <property name=\"modal\">1</property>\
         <child><object class=\"GtkShortcutsSection\">\
         <property name=\"section-name\">shortcuts</property>\
         <property name=\"max-height\">12</property>{}{}{}</object></child>\
         </object></interface>",
        group(
            "Wallpaper",
            &[
                ("Next wallpaper", "&lt;Control&gt;n"),
                ("Pause or resume", "&lt;Control&gt;p"),
            ]
        ),
        group(
            "Pages",
            &[
                ("Now", "&lt;Alt&gt;1"),
                ("Library", "&lt;Alt&gt;2"),
                ("Schedules", "&lt;Alt&gt;3"),
                ("Discover", "&lt;Alt&gt;4"),
            ]
        ),
        group(
            "General",
            &[
                ("Add images", "&lt;Control&gt;o"),
                ("Add a folder", "&lt;Control&gt;&lt;Shift&gt;o"),
                ("Show this list", "&lt;Control&gt;question"),
                ("Quit", "&lt;Control&gt;q"),
            ]
        ),
    );

    let builder = gtk::Builder::from_string(&xml);
    if let Some(window) = builder.object::<gtk::ShortcutsWindow>("window") {
        window.set_transient_for(parent);
        window.present();
    }
}
