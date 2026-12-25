//! The main window: title bar with menus, workspace and status bar.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use ropewalk_core::layout::Side;
use ropewalk_core::session::Sessions;

use crate::args::Start;
use crate::dialogs;
use crate::workspace::Workspace;

/// How long closed connections may take to say goodbye.
const GOODBYE: Duration = Duration::from_secs(3);

type Run = fn(&Rc<Workspace>);

/// Actions that need a pane to act on, with their shortcuts.
const PANE_ACTIONS: [(&str, &str, Run); 4] = [
    ("new-tab", "<Control><Shift>t", Workspace::repeat_active),
    ("close-pane", "<Control><Shift>w", Workspace::close_active),
    ("split-right", "<Control><Shift>e", |workspace| {
        workspace.split_active(Side::Right);
    }),
    ("split-down", "<Control><Shift>o", |workspace| {
        workspace.split_active(Side::Bottom);
    }),
];

const TAB_ACTIONS: [(&str, Run); 3] = [
    ("rename-tab", Workspace::rename_tab),
    ("repeat-tab", Workspace::repeat_tab),
    ("close-tab", |workspace| workspace.close_tab()),
];

pub fn open(app: &adw::Application, sessions: &Sessions, start: Start) {
    let header = adw::HeaderBar::builder().show_title(false).build();
    header.pack_start(&logo());
    header.pack_start(
        &gtk::Label::builder()
            .label("Ropewalk")
            .css_classes(["app-name"])
            .build(),
    );
    header.pack_start(&menu_bar());
    header.pack_end(&theme_button());

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Ropewalk")
        .default_width(1000)
        .default_height(660)
        .width_request(480)
        .height_request(320)
        .build();
    let actions = window.downgrade();
    let workspace = Workspace::new(&window, sessions, move |workspace| {
        if let Some(window) = actions.upgrade() {
            enable_pane_actions(&window, workspace.has_pane());
        }
    });
    add_actions(app, &window, &workspace);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&header);
    content.append(&workspace.root);
    window.set_content(Some(&content));
    close_with_care(app, &window, &workspace, sessions);
    for target in start.targets {
        workspace.open(target, start.key_file.clone());
    }
    window.present();
}

/// Only what works so far. Each milestone adds its entries.
fn menu_bar() -> gtk::PopoverMenuBar {
    let bar = gio::Menu::new();
    for (name, entries) in [
        ("File", &[("Close pane", "win.close-pane")][..]),
        ("View", &[("Light or dark theme", "win.switch-theme")]),
        (
            "Session",
            &[
                ("Split right", "win.split-right"),
                ("Split down", "win.split-down"),
            ],
        ),
    ] {
        let menu = gio::Menu::new();
        for (label, action) in entries {
            menu.append(Some(label), Some(action));
        }
        bar.append_submenu(Some(name), &menu);
    }
    gtk::PopoverMenuBar::from_model(Some(&bar))
}

fn add_actions(app: &adw::Application, window: &adw::ApplicationWindow, workspace: &Rc<Workspace>) {
    let add = |name: &str, run: Run| {
        let action = gio::SimpleAction::new(name, None);
        // The window owns the workspace through its close handler.
        let weak = Rc::downgrade(workspace);
        action.connect_activate(move |_, _| {
            // Shortcuts still arrive while a dialog is open.
            if let Some(workspace) = weak.upgrade()
                && !workspace.dialogs.is_busy()
            {
                run(&workspace);
            }
        });
        window.add_action(&action);
    };
    for (name, keys, run) in PANE_ACTIONS {
        add(name, run);
        app.set_accels_for_action(&format!("win.{name}"), &[keys]);
    }
    for (name, run) in TAB_ACTIONS {
        add(name, run);
    }
    let theme = gio::SimpleAction::new("switch-theme", None);
    theme.connect_activate(|_, _| switch_theme());
    window.add_action(&theme);
    enable_pane_actions(window, false);
}

fn enable_pane_actions(window: &adw::ApplicationWindow, enabled: bool) {
    for (name, _, _) in PANE_ACTIONS {
        if let Some(action) = window
            .lookup_action(name)
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(enabled);
        }
    }
}

/// Asks before connected sessions are closed, and lets all connections end
/// properly before the program does.
fn close_with_care(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    workspace: &Rc<Workspace>,
    sessions: &Sessions,
) {
    let (app, workspace, sessions) = (app.clone(), workspace.clone(), sessions.clone());
    let confirmed = Rc::new(Cell::new(false));
    window.connect_close_request(move |window| {
        let names = workspace.connected();
        if !names.is_empty() && !confirmed.get() {
            if !workspace.dialogs.is_busy() {
                let (window, confirmed) = (window.downgrade(), confirmed.clone());
                workspace
                    .dialogs
                    .show(dialogs::close_sessions(&names, move |close| {
                        if let (true, Some(window)) = (close, window.upgrade()) {
                            confirmed.set(true);
                            window.close();
                        }
                    }));
            }
            return glib::Propagation::Stop;
        }
        workspace.close_all();
        let (hold, sessions) = (app.hold(), sessions.clone());
        glib::spawn_future_local(async move {
            let ended = glib::future_with_timeout(GOODBYE, sessions.all_ended()).await;
            if ended.is_err() {
                tracing::warn!("some connections did not end in time");
            }
            drop(hold);
        });
        glib::Propagation::Proceed
    });
}

/// Two crossing strands, one teal and one yellow.
fn logo() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(20)
        .content_height(20)
        .valign(gtk::Align::Center)
        .margin_start(6)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(|_, cr, width, height| {
        let (w, h) = (f64::from(width), f64::from(height));
        cr.set_line_width(w * 0.13);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        let teal = if adw::StyleManager::default().is_dark() {
            "#74CBC3"
        } else {
            "#0D5F63"
        };
        for (color, from, to) in [(teal, 0.2, 0.8), ("#F0B429", 0.8, 0.2)] {
            let color = crate::style::color(color);
            cr.set_source_rgb(
                color.red().into(),
                color.green().into(),
                color.blue().into(),
            );
            cr.move_to(w * from, h * 0.08);
            cr.curve_to(w * from, h * 0.5, w * to, h * 0.5, w * to, h * 0.92);
            // Drawing can only fail if the surface is gone.
            let _ = cr.stroke();
        }
    });
    adw::StyleManager::default().connect_dark_notify(glib::clone!(
        #[weak]
        area,
        move |_| area.queue_draw()
    ));
    area
}

fn theme_button() -> gtk::Button {
    let button = gtk::Button::builder()
        .tooltip_text("Switch between light and dark")
        .focus_on_click(false)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(
        "Switch between light and dark",
    )]);
    let manager = adw::StyleManager::default();
    let show = |button: &gtk::Button, dark: bool| {
        button.set_icon_name(if dark {
            "weather-clear-symbolic"
        } else {
            "weather-clear-night-symbolic"
        });
    };
    show(&button, manager.is_dark());
    manager.connect_dark_notify(glib::clone!(
        #[weak]
        button,
        move |manager| show(&button, manager.is_dark())
    ));
    button.connect_clicked(|_| switch_theme());
    button
}

fn switch_theme() {
    let manager = adw::StyleManager::default();
    manager.set_color_scheme(if manager.is_dark() {
        adw::ColorScheme::ForceLight
    } else {
        adw::ColorScheme::ForceDark
    });
}
