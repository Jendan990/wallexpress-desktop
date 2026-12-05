//! "Schedules": time-of-day rules that change how fast (or whether) the wallpaper shuffles.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use wallexpress_core::config::{format_duration, parse_days, parse_duration, parse_hhmm};

use crate::daemon::RuleRow;
use crate::util::Ctx;

pub fn build(ctx: Rc<Ctx>) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder()
        .title("Schedules")
        .description(
            "Rules are checked top to bottom and the first one that matches the time of day \
             is used. When none matches, the normal interval applies.",
        )
        .build();
    let add = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("list-add-symbolic")
                .label("Add schedule")
                .build(),
        )
        .css_classes(["suggested-action"])
        .valign(gtk::Align::Center)
        .build();
    group.set_header_suffix(Some(&add));

    let empty = adw::StatusPage::builder()
        .icon_name("document-open-recent-symbolic")
        .title("No schedules")
        .description(
            "The wallpaper shuffles at the normal interval all day. Add a rule to shuffle \
             faster in the evening, or pause during work hours.",
        )
        .build();
    empty.add_css_class("compact");

    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    column.append(&group);
    column.append(&empty);
    let clamp = adw::Clamp::builder()
        .maximum_size(760)
        .child(&column)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build();

    // The rows currently shown, so they can be replaced when the list changes.
    let rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
    let refresh = {
        let ctx = Rc::clone(&ctx);
        let page = scroller.clone();
        move || {
            page.set_sensitive(ctx.daemon.running());
            for row in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            let rules = ctx.daemon.schedules();
            let active = ctx.daemon.active_rule();
            empty.set_visible(rules.is_empty());

            for rule in &rules {
                let row = rule_row(&ctx, rule, rule.0 == active);
                group.add(&row);
                rows.borrow_mut().push(row);
            }
        }
    };
    refresh();
    ctx.daemon.connect_changed(move |_| refresh());

    add.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| add_dialog(&ctx)
    ));

    scroller.upcast()
}

fn rule_row(ctx: &Rc<Ctx>, rule: &RuleRow, active: bool) -> adw::ActionRow {
    let (name, from, to, days, every, pause) = rule;
    let what = if *pause {
        "paused".to_string()
    } else {
        format!("shuffle every {}", format_duration(*every))
    };
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(name))
        .subtitle(format!("{from}–{to} · {days} · {what}"))
        .build();

    if active {
        let badge = gtk::Label::builder()
            .label("active now")
            .valign(gtk::Align::Center)
            .css_classes(["success", "caption-heading"])
            .build();
        row.add_suffix(&badge);
    }

    let delete = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Remove this schedule")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let (ctx, name) = (Rc::clone(ctx), name.clone());
    delete.connect_clicked(move |_| ctx.call("RemoveSchedule", Some((name.clone(),).to_variant())));
    row.add_suffix(&delete);
    row
}

fn add_dialog(ctx: &Rc<Ctx>) {
    let name = adw::EntryRow::builder().title("Name").build();
    let from = adw::EntryRow::builder()
        .title("From (24-hour)")
        .text("09:00")
        .build();
    let to = adw::EntryRow::builder()
        .title("Until (24-hour)")
        .text("17:00")
        .build();
    let days = adw::EntryRow::builder()
        .title("Days")
        .text("every day")
        .build();
    let action = adw::ComboRow::builder()
        .title("During this time")
        .model(&gtk::StringList::new(&[
            "Shuffle every…",
            "Pause the wallpaper",
        ]))
        .build();
    let every = adw::EntryRow::builder()
        .title("Shuffle every")
        .text("10m")
        .build();

    action.connect_selected_notify(glib::clone!(
        #[weak]
        every,
        move |row| every.set_visible(row.selected() == 0)
    ));

    let group = adw::PreferencesGroup::new();
    for row in [
        name.upcast_ref::<gtk::Widget>(),
        from.upcast_ref(),
        to.upcast_ref(),
        days.upcast_ref(),
        action.upcast_ref(),
        every.upcast_ref(),
    ] {
        group.add(row);
    }
    let help = gtk::Label::builder()
        .label("Days: every day, weekdays, weekends, mon-fri or sat,sun. Intervals: 90s, 30m, 1h.")
        .wrap(true)
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build();
    let error = gtk::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .css_classes(["error"])
        .visible(false)
        .build();

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    content.append(&group);
    content.append(&help);
    content.append(&error);

    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::builder()
        .label("Add")
        .css_classes(["suggested-action"])
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&save);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    // Scrolls when the window is short, so every field stays reachable.
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&content)
        .build();
    view.set_content(Some(&scroll));
    let dialog = adw::Dialog::builder()
        .title("Add schedule")
        .content_width(440)
        .child(&view)
        .build();

    let focus_target = name.clone();
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    save.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        #[weak]
        dialog,
        move |_| {
            // Check everything here first, for clear messages next to the form. The daemon
            // checks again (and refuses duplicate names, overlapping nonsense, ...).
            let shuffle = action.selected() == 0;
            let checked = (|| -> Result<glib::Variant, String> {
                let name = name.text().trim().to_string();
                if name.is_empty() {
                    return Err("Give the schedule a name.".into());
                }
                parse_hhmm(&from.text())?;
                parse_hhmm(&to.text())?;
                parse_days(&days.text())?;
                let seconds = if shuffle {
                    parse_duration(&every.text())?
                } else {
                    0
                };
                Ok((
                    name,
                    from.text().trim().to_string(),
                    to.text().trim().to_string(),
                    days.text().trim().to_string(),
                    seconds,
                    !shuffle,
                )
                    .to_variant())
            })();

            let args = match checked {
                Ok(args) => args,
                Err(message) => {
                    error.set_label(&message);
                    error.set_visible(true);
                    return;
                }
            };

            let (ctx, dialog, error) = (Rc::clone(&ctx), dialog.clone(), error.clone());
            glib::spawn_future_local(async move {
                match ctx.daemon.call("AddSchedule", Some(args)).await {
                    Ok(_) => {
                        dialog.close();
                    }
                    Err(message) => {
                        error.set_label(&message);
                        error.set_visible(true);
                    }
                }
            });
        }
    ));

    dialog.present(Some(&ctx.window));
    focus_target.grab_focus();
}
