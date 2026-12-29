//! The main window: title bar with menus, workspace and status bar.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use ropewalk_core::layout::Side;
use ropewalk_core::session::Sessions;
use ropewalk_core::settings::Login;
use ropewalk_core::storage::Theme;
use ropewalk_core::vault::{Status, Vault};

use crate::args::Start;
use crate::library::Library;
use crate::pane::Source;
use crate::safe::Safe;
use crate::side_split::SMALLEST_WINDOW;
use crate::tree_panel::TreePanel;
use crate::workspace::Workspace;
use crate::{
    about, dialogs, highlights, inventories, settings_dialog, shortcuts, templates, transfers,
};

/// How long closed connections may take to say goodbye.
const GOODBYE: Duration = Duration::from_secs(3);

type Run<T> = fn(&Rc<T>);

/// Actions that need a pane to act on.
const PANE_ACTIONS: [(&str, Run<Workspace>); 7] = [
    ("find", Workspace::find),
    ("close-pane", Workspace::close_active),
    // Not "close-tab", which is for the tab whose menu was opened.
    ("close-active-tab", |workspace| workspace.close_active_tab()),
    ("split-right", |workspace| {
        workspace.split_active(Side::Right);
    }),
    ("split-down", |workspace| {
        workspace.split_active(Side::Bottom);
    }),
    ("next-tab", |workspace| workspace.next_tab()),
    ("previous-tab", |workspace| workspace.previous_tab()),
];

/// Actions that need a session which is connected or disconnected.
const RECONNECT_ACTION: &str = "reconnect";
const RECONNECT_TAB_ACTION: &str = "reconnect-tab";

/// Actions that need a session which belongs to no connection yet.
const SAVE_ACTION: &str = "save-session";
const SAVE_TAB_ACTION: &str = "save-tab";

const TAB_ACTIONS: [(&str, Run<Workspace>); 3] = [
    ("rename-tab", Workspace::rename_tab),
    ("repeat-tab", Workspace::repeat_tab),
    ("close-tab", |workspace| workspace.close_tab()),
];

/// What can be done in the tree. The panel says which of these are possible.
const TREE_ACTIONS: [(&str, Run<TreePanel>); 17] = [
    ("new-connection", TreePanel::new_connection),
    ("new-folder", TreePanel::new_folder),
    ("open-selected", TreePanel::open_selected),
    ("open-in-split", TreePanel::open_in_split),
    ("edit-selected", TreePanel::edit_selected),
    ("settings-hierarchy", TreePanel::show_settings_hierarchy),
    ("duplicate", TreePanel::duplicate),
    ("save-as-template", TreePanel::save_as_template),
    ("delete", TreePanel::delete),
    ("undo", TreePanel::undo),
    ("redo", TreePanel::redo),
    ("expand-all", |panel| panel.open_all_folders(true)),
    ("collapse-all", |panel| panel.open_all_folders(false)),
    ("reload", TreePanel::reload),
    ("copy-to-local", TreePanel::copy_to_local),
    ("sync-now", TreePanel::sync_now),
    ("sync-server", TreePanel::sync_server),
];

const VAULT_ACTIONS: [(&str, Run<Safe>); 13] = [
    ("credentials", Safe::show_credentials),
    ("lock-vault", Safe::lock_now),
    ("unlock-vault", Safe::unlock),
    ("switch-vault", Safe::switch),
    ("manage-servers", inventories::show),
    ("import", transfers::import),
    ("export", transfers::export),
    ("undo-import", transfers::undo),
    ("highlight-sets", highlights::show),
    ("templates", templates::show),
    ("settings", settings_dialog::show),
    ("shortcuts", shortcuts::show),
    ("about", about::show),
];

pub fn open(
    app: &adw::Application,
    sessions: &Sessions,
    library: &Rc<Library>,
    vault: &Vault,
    start: Start,
) {
    let header = adw::HeaderBar::builder().show_title(false).build();
    header.pack_start(&logo(20));
    header.pack_start(
        &gtk::Label::builder()
            .label("Ropewalk")
            .css_classes(["app-name"])
            .build(),
    );
    header.pack_start(&menu_bar(library));
    header.pack_end(&theme_button());
    // Right of the command bar button, whose label and width change.
    header.pack_end(
        &gtk::Button::builder()
            .label("Quick connect")
            .tooltip_text(shortcuts::with_keys(
                "Connect to an address without saving it",
                "quick-connect",
            ))
            .action_name("win.quick-connect")
            .focus_on_click(false)
            .css_classes(["suggested-action"])
            .build(),
    );
    let bar_button = gtk::Button::builder()
        .action_name("win.command-bar")
        .focus_on_click(false)
        .build();
    show_bar_button(&bar_button, false);
    header.pack_end(&bar_button);

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Ropewalk")
        .default_width(1200)
        .default_height(760)
        .width_request(SMALLEST_WINDOW)
        .height_request(400)
        .build();
    let actions = window.downgrade();
    let tree: Rc<RefCell<Weak<TreePanel>>> = Rc::default();
    let shown = tree.clone();
    let workspace = Workspace::new(&window, sessions, library, vault, move |workspace| {
        if let Some(window) = actions.upgrade() {
            enable(&window, &PANE_ACTIONS.map(|a| a.0), workspace.has_pane());
            enable(&window, &[RECONNECT_ACTION], workspace.can_reconnect());
            enable(
                &window,
                &[RECONNECT_TAB_ACTION],
                workspace.can_reconnect_tab(),
            );
            enable(&window, &[SAVE_ACTION], workspace.can_save());
            enable(&window, &[SAVE_TAB_ACTION], workspace.can_save_tab());
        }
        let panel = shown.borrow().upgrade();
        if let Some(panel) = panel {
            panel.refresh();
        }
    });
    let actions = window.downgrade();
    let panel = TreePanel::new(&workspace, library, move |possible| {
        if let Some(window) = actions.upgrade() {
            for (name, _) in TREE_ACTIONS {
                enable(&window, &[name], possible.contains(&name));
            }
        }
    });
    tree.replace(Rc::downgrade(&panel));
    workspace
        .command_bar
        .root
        .connect_visible_notify(move |bar| {
            show_bar_button(&bar_button, bar.is_visible());
        });
    add_actions(app, &window, &workspace, &panel);
    let safe = workspace.safe.clone();
    show_vault_state(&window, &workspace, &panel);
    safe.watch(&window);
    inventories::sync_by_itself(&safe);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&header);
    content.append(&panel.split);
    content.append(&workspace.status.root);
    window.set_content(Some(&content));
    close_with_care(app, &window, &workspace, &panel, sessions);
    for target in start.targets {
        let key_file = start.key_file.clone();
        workspace.open(Source::Address {
            login: Login::Ask {
                user: target.user.clone(),
            },
            target,
            key_file,
        });
    }
    // Shown once the tree is there, so that it does not jump.
    glib::spawn_future_local(async move {
        safe.load().await;
        panel.load().await;
        workspace.load().await;
        panel.restore_window(&window);
        window.present();
        if !workspace.has_pane() {
            panel.focus();
        }
        #[cfg(feature = "update-check")]
        crate::updates::start(&safe);
    });
}

fn menu_bar(library: &Library) -> gtk::PopoverMenuBar {
    let bar = gio::Menu::new();
    for (name, entries) in [
        (
            "File",
            &[
                ("New connection…", "win.new-connection"),
                ("New folder…", "win.new-folder"),
                ("Quick connect…", "win.quick-connect"),
                ("Open selected", "win.open-selected"),
                ("Close pane", "win.close-pane"),
                ("Import…", "win.import"),
                ("Export…", "win.export"),
                ("Undo import…", "win.undo-import"),
            ][..],
        ),
        (
            "Edit",
            &[
                ("Undo", "win.undo"),
                ("Redo", "win.redo"),
                ("Edit selected…", "win.edit-selected"),
                ("Templates…", "win.templates"),
                ("Highlight sets…", "win.highlight-sets"),
                ("Settings…", "win.settings"),
            ],
        ),
        (
            "View",
            &[
                ("Light or dark theme", "win.switch-theme"),
                ("Show or hide command bar", "win.command-bar"),
                ("Expand all folders", "win.expand-all"),
                ("Collapse all folders", "win.collapse-all"),
            ],
        ),
        (
            "Session",
            &[
                ("Split right", "win.split-right"),
                ("Split down", "win.split-down"),
                ("Reconnect", "win.reconnect"),
                ("Reconnect all in tab", "win.reconnect-tab"),
                ("Find in scrollback", "win.find"),
                ("Save as connection…", "win.save-session"),
            ],
        ),
    ] {
        bar.append_submenu(Some(name), &menu(entries));
    }
    let inventory = gio::Menu::new();
    for source in library.sources.all() {
        let label = format!("Add {} server…", source.name());
        inventory.append(Some(&label), Some(&format!("win.add-{}", source.key())));
    }
    inventory.append(Some("Sync now"), Some("win.sync-now"));
    inventory.append(Some("Manage servers…"), Some("win.manage-servers"));
    bar.append_submenu(Some("Inventory"), &inventory);
    let vault = menu(&[("Credentials…", "win.credentials")]);
    // Only the one that is possible is shown.
    for (label, action) in [
        ("Lock now", "win.lock-vault"),
        ("Unlock…", "win.unlock-vault"),
    ] {
        let item = gio::MenuItem::new(Some(label), Some(action));
        item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
        vault.append_item(&item);
    }
    bar.append_submenu(Some("Vault"), &vault);
    let help = menu(&[
        ("Keyboard shortcuts", "win.shortcuts"),
        #[cfg(feature = "update-check")]
        ("Check for updates…", "win.check-for-updates"),
        ("About Ropewalk", "win.about"),
    ]);
    bar.append_submenu(Some("Help"), &help);
    let bar = gtk::PopoverMenuBar::from_model(Some(&bar));
    // GTK builds the entries again later, so this waits until a menu opens.
    let mut item = bar.first_child();
    while let Some(widget) = item {
        if let Some(menu) = widget.last_child().and_downcast::<gtk::PopoverMenu>() {
            menu.connect_map(shortcuts::name_keys_in_menu);
        }
        item = widget.next_sibling();
    }
    bar
}

/// Entries with their action. GTK adds the shortcuts of the window. Keys that
/// only work in the tree are shown as well, but are no shortcuts of the window:
/// Ctrl+Z in a terminal belongs to the program inside.
pub fn menu(entries: &[(&str, &str)]) -> gio::Menu {
    let menu = gio::Menu::new();
    for (label, action) in entries {
        let item = gio::MenuItem::new(Some(label), Some(action));
        if let Some(key) = shortcuts::tree_key(action.trim_start_matches("win.")) {
            item.set_attribute_value("accel", Some(&key.to_variant()));
        }
        menu.append_item(&item);
    }
    menu
}

/// Adds an action that acts on the workspace or the tree.
fn add_action<T: 'static>(
    window: &adw::ApplicationWindow,
    dialogs: &Rc<dialogs::Queue>,
    on: &Rc<T>,
    name: &str,
    run: impl Fn(&Rc<T>) + 'static,
) {
    let action = gio::SimpleAction::new(name, None);
    // The window owns both through its close handler.
    let (weak, dialogs) = (Rc::downgrade(on), Rc::downgrade(dialogs));
    action.connect_activate(move |_, _| {
        // Shortcuts still arrive while a dialog is open.
        if let (Some(on), Some(dialogs)) = (weak.upgrade(), dialogs.upgrade())
            && !dialogs.is_busy()
        {
            run(&on);
        }
    });
    window.add_action(&action);
}

fn add_actions(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    workspace: &Rc<Workspace>,
    panel: &Rc<TreePanel>,
) {
    let dialogs = &workspace.dialogs;
    for (name, run) in PANE_ACTIONS {
        add_action(window, dialogs, workspace, name, run);
    }
    add_action(
        window,
        dialogs,
        workspace,
        RECONNECT_ACTION,
        Workspace::reconnect_active,
    );
    add_action(
        window,
        dialogs,
        workspace,
        RECONNECT_TAB_ACTION,
        Workspace::reconnect_tab,
    );
    enable(window, &[RECONNECT_ACTION, RECONNECT_TAB_ACTION], false);
    add_action(window, dialogs, workspace, SAVE_ACTION, Workspace::save);
    add_action(
        window,
        dialogs,
        workspace,
        SAVE_TAB_ACTION,
        Workspace::save_tab,
    );
    enable(window, &[SAVE_ACTION, SAVE_TAB_ACTION], false);
    for (name, run) in TAB_ACTIONS {
        add_action(window, dialogs, workspace, name, run);
    }
    for source in workspace.safe.library.sources.all() {
        let (name, source) = (format!("add-{}", source.key()), source.clone());
        let add = move |safe: &Rc<Safe>| inventories::add(safe, &source);
        add_action(window, dialogs, &workspace.safe, &name, add);
    }
    for (name, run) in TREE_ACTIONS {
        add_action(window, dialogs, panel, name, run);
        enable(window, &[name], false);
    }
    for (name, run) in VAULT_ACTIONS {
        add_action(window, dialogs, &workspace.safe, name, run);
    }
    #[cfg(feature = "update-check")]
    add_action(
        window,
        dialogs,
        &workspace.safe,
        "check-for-updates",
        crate::updates::show,
    );
    add_action(
        window,
        dialogs,
        workspace,
        "command-bar",
        Workspace::toggle_command_bar,
    );
    add_action(
        window,
        dialogs,
        workspace,
        "quick-connect",
        Workspace::quick_connect,
    );
    let theme = gio::SimpleAction::new("switch-theme", None);
    let weak = Rc::downgrade(workspace);
    theme.connect_activate(move |_, _| {
        if let Some(workspace) = weak.upgrade() {
            switch_theme(&workspace);
        }
    });
    window.add_action(&theme);
    for (action, key, _) in shortcuts::OF_THE_WINDOW {
        app.set_accels_for_action(&format!("win.{action}"), &[key]);
    }
    enable(window, &PANE_ACTIONS.map(|a| a.0), false);
    // Not an action, because with the bar closed the key belongs to the
    // program in the terminal. The tree selects with it.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (weak, tree) = (Rc::downgrade(workspace), Rc::downgrade(panel));
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        use gdk::ModifierType as M;
        let held = modifiers & (M::SHIFT_MASK | M::CONTROL_MASK | M::ALT_MASK);
        let space = matches!(key, gdk::Key::space | gdk::Key::KP_Space);
        if space
            && held == M::CONTROL_MASK
            && !tree.upgrade().is_some_and(|tree| tree.has_focus())
            && weak.upgrade().is_some_and(|w| w.send_space())
        {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(keys);
}

/// Menu, status bar and tree follow the state of the vault.
fn show_vault_state(
    window: &adw::ApplicationWindow,
    workspace: &Rc<Workspace>,
    panel: &Rc<TreePanel>,
) {
    let window = window.downgrade();
    let safe = workspace.safe.clone();
    let (workspace, panel) = (Rc::downgrade(workspace), Rc::downgrade(panel));
    let show = move || {
        let (Some(window), Some(workspace), Some(panel)) =
            (window.upgrade(), workspace.upgrade(), panel.upgrade())
        else {
            return false;
        };
        let status = workspace.safe.vault.status();
        enable(&window, &["lock-vault"], status == Status::Open);
        enable(&window, &["unlock-vault"], status != Status::Open);
        let has_import = workspace.safe.library.last_import().is_some();
        enable(&window, &["undo-import"], has_import);
        workspace.status.set_vault(status);
        panel.refresh();
        true
    };
    show();
    safe.on_change(show);
}

fn enable(window: &adw::ApplicationWindow, names: &[&str], enabled: bool) {
    for name in names {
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
    panel: &Rc<TreePanel>,
    sessions: &Sessions,
) {
    let (app, workspace, sessions) = (app.clone(), workspace.clone(), sessions.clone());
    let panel = panel.clone();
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
        let safe = workspace.safe.clone();
        let looks = workspace.clone();
        let (hold, sessions, panel) = (app.hold(), sessions.clone(), panel.clone());
        glib::spawn_future_local(async move {
            if glib::future_with_timeout(GOODBYE, panel.save_all())
                .await
                .is_err()
            {
                tracing::warn!("the connections could not be saved in time");
            }
            if glib::future_with_timeout(GOODBYE, looks.save_all())
                .await
                .is_err()
            {
                tracing::warn!("the settings could not be saved in time");
            }
            let vault = &safe.vault;
            if glib::future_with_timeout(GOODBYE, vault.finished())
                .await
                .is_err()
            {
                tracing::warn!("the vault could not be saved in time");
            }
            vault.lock();
            // Nobody needs the jump hosts any more.
            sessions.quit();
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
/// The app icon in `packaging/icons` has the same shape.
pub fn logo(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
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

fn show_bar_button(button: &gtk::Button, is_open: bool) {
    let (label, help) = if is_open {
        ("Hide command bar", "Hide the command bar")
    } else {
        ("Command bar", "Send commands to several sessions")
    };
    button.set_label(label);
    button.set_tooltip_text(Some(&shortcuts::with_keys(help, "command-bar")));
}

fn theme_button() -> gtk::Button {
    let button = gtk::Button::builder()
        .action_name("win.switch-theme")
        .focus_on_click(false)
        .build();
    let manager = adw::StyleManager::default();
    let show = |button: &gtk::Button, dark: bool| {
        let (icon, help) = if dark {
            ("weather-clear-symbolic", "Switch to the light theme")
        } else {
            ("weather-clear-night-symbolic", "Switch to the dark theme")
        };
        button.set_icon_name(icon);
        button.set_tooltip_text(Some(help));
        button.update_property(&[gtk::accessible::Property::Label(help)]);
    };
    show(&button, manager.is_dark());
    manager.connect_dark_notify(glib::clone!(
        #[weak]
        button,
        move |manager| show(&button, manager.is_dark())
    ));
    button
}

fn switch_theme(workspace: &Rc<Workspace>) {
    let theme = if adw::StyleManager::default().is_dark() {
        Theme::Light
    } else {
        Theme::Dark
    };
    let safe = workspace.safe.clone();
    glib::spawn_future_local(async move {
        if let Err(error) = safe.library.set_theme(theme).await {
            safe.say(&error.to_string());
        }
    });
}
