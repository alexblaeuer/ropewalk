//! All keyboard shortcuts, and the dialog that lists them.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::dialogs::CANCEL;
use crate::safe::Safe;

/// Action of the window, key, and what it does. The window takes its shortcuts
/// from here.
pub const OF_THE_WINDOW: [(&str, &str, &str); 10] = [
    ("quick-connect", "<Control><Shift>q", "Quick connect"),
    ("next-tab", "<Control>Tab", "Next tab"),
    ("previous-tab", "<Control><Shift>Tab", "Previous tab"),
    ("close-active-tab", "<Control><Shift>w", "Close tab"),
    ("close-pane", "<Control><Shift>k", "Close pane"),
    ("split-right", "<Control><Shift>o", "Split right"),
    ("split-down", "<Control><Shift>e", "Split down"),
    ("reconnect-tab", "<Control><Shift>r", "Reconnect all in tab"),
    ("find", "<Control><Shift>f", "Find in scrollback"),
    (
        "command-bar",
        "<Control><Shift>b",
        "Show or hide the command bar",
    ),
];

/// The same for keys that work only while the tree has the keyboard. In a
/// terminal they belong to the program inside. If an action has several keys,
/// they follow each other and the first one is shown in menus.
const OF_THE_TREE: [(&str, &str, &str); 10] = [
    (
        "open-selected",
        "<Control>Return",
        "Open all selected entries in new tabs",
    ),
    ("new-connection", "<Control>n", "New connection"),
    ("new-folder", "<Control><Shift>n", "New folder"),
    ("edit-selected", "F2", "Edit"),
    (
        "all-settings",
        "<Alt>Return",
        "Show all settings and where they come from",
    ),
    ("duplicate", "<Control>d", "Duplicate"),
    ("delete", "Delete", "Delete"),
    ("undo", "<Control>z", "Undo"),
    ("redo", "<Control><Shift>z", "Redo"),
    ("redo", "<Control>y", "Redo"),
];

type Group = (
    &'static str,
    &'static [(&'static [&'static str], &'static str)],
);

const TREE: &str = "In the tree";

// Keys of single widgets that are also named outside of the overview.
pub const SEND: &str = "<Control>Return";
pub const SEND_SPACE: &str = "<Control>space";
pub const OLDER_COMMAND: &str = "<Alt>Up";
pub const NEWER_COMMAND: &str = "<Alt>Down";
pub const OLDER_MATCH: &str = "Return";
pub const NEWER_MATCH: &str = "<Shift>Return";
pub const CLOSE_SEARCH: &str = "Escape";
pub const CLOSE_FOLDER: &str = "Left";
pub const OPEN_FOLDER: &str = "Right";

/// Keys that work only in one place. The widgets there handle them.
const ELSEWHERE: [Group; 6] = [
    (
        "Panes",
        &[(
            &["<Alt>Left", "<Alt>Right", "<Alt>Up", "<Alt>Down"],
            "Go to the pane on that side",
        )],
    ),
    (
        "In a terminal",
        &[
            (&["<Control><Shift>c"], "Copy"),
            (&["<Control><Shift>v"], "Paste"),
            (&["<Shift>Insert"], "Paste the text selected last"),
            (
                &["Return"],
                "Connect again, if the pane is still open after the session",
            ),
        ],
    ),
    (
        "While finding",
        &[
            (&[OLDER_MATCH], "Older match"),
            (&[NEWER_MATCH], "Newer match"),
            (&[CLOSE_SEARCH], "Close the search"),
        ],
    ),
    (
        TREE,
        &[
            (&["Return"], "Open in a new tab"),
            (&[CLOSE_FOLDER, OPEN_FOLDER], "Close or open a folder"),
            (
                &["<Control>space"],
                "Select the entry as well, or no longer",
            ),
            (&["<Shift>F10"], "Menu of the entry"),
        ],
    ),
    (
        "While the command bar is open",
        &[(
            &[SEND_SPACE],
            "Send a space to its targets, for example at --More--",
        )],
    ),
    (
        "In the command bar",
        &[
            (&[SEND], "Send, or only Enter if the box is empty"),
            (&[OLDER_COMMAND], "Previous command"),
            (&[NEWER_COMMAND], "Next command"),
            (&["Escape"], "Back to the terminal"),
        ],
    ),
];

/// For example "Shift+Ctrl+T", written as in the menus.
pub fn key_text(key: &str) -> String {
    match gtk::accelerator_parse(key) {
        Some((key, modifiers)) => {
            // As it is called everywhere else in the app.
            gtk::accelerator_get_label(key, modifiers).replace("Return", "Enter")
        }
        None => key.to_owned(),
    }
}

/// GTK writes the keys in menus itself, and calls Enter "Return".
pub fn name_keys_in_menu(menu: &impl IsA<gtk::Widget>) {
    let mut next = menu.first_child();
    while let Some(widget) = next {
        match widget.downcast_ref::<gtk::Label>() {
            Some(label) if label.text().ends_with("+Return") => {
                label.set_text(&label.text().replace("Return", "Enter"));
            }
            _ => name_keys_in_menu(&widget),
        }
        next = widget.next_sibling();
    }
}

pub fn show(safe: &Rc<Safe>) {
    let grid = gtk::Grid::builder()
        .column_spacing(24)
        .row_spacing(6)
        .margin_end(12)
        .build();
    let mut row = 0;
    let heading = |text: &str, row: &mut i32| {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .margin_top(if *row == 0 { 0 } else { 10 })
            .css_classes(["heading"])
            .accessible_role(gtk::AccessibleRole::Heading)
            .build();
        grid.attach(&label, 0, *row, 2, 1);
        *row += 1;
    };
    let add = |keys: &[&str], what: &str, row: &mut i32| {
        let texts: Vec<_> = keys.iter().map(|key| key_text(key)).collect();
        let keys = gtk::Label::builder()
            .label(texts.join("  "))
            .xalign(0.0)
            .build();
        let what = gtk::Label::builder()
            .label(what)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .build();
        grid.attach(&what, 0, *row, 1, 1);
        grid.attach(&keys, 1, *row, 1, 1);
        *row += 1;
    };
    heading("Everywhere", &mut row);
    for (_, key, what) in OF_THE_WINDOW {
        add(&[key], what, &mut row);
    }
    for (place, keys) in ELSEWHERE {
        heading(place, &mut row);
        if place == TREE {
            for same in OF_THE_TREE.chunk_by(|a, b| a.0 == b.0) {
                let keys: Vec<_> = same.iter().map(|(_, key, _)| *key).collect();
                add(&keys, same[0].2, &mut row);
            }
        }
        for (keys, what) in keys {
            add(keys, what, &mut row);
        }
    }
    // Takes the keyboard, so that the arrow keys scroll.
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&grid)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .min_content_height(200)
        .max_content_height(480)
        .width_request(460)
        .focusable(true)
        .build();
    let dialog = adw::AlertDialog::new(Some("Keyboard shortcuts"), None);
    dialog.add_responses(&[(CANCEL, "Close")]);
    dialog.set_close_response(CANCEL);
    dialog.set_extra_child(Some(&scrolled));
    dialog.set_focus(Some(&scrolled));
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        safe.ask(dialog, false).await;
    });
}

fn find(list: &[(&str, &'static str, &str)], action: &str) -> Option<&'static str> {
    let found = list.iter().find(|(name, _, _)| *name == action);
    found.map(|(_, key, _)| *key)
}

/// The key that an action has in the tree.
pub fn tree_key(action: &str) -> Option<&'static str> {
    find(&OF_THE_TREE, action)
}

/// "Ctrl+Z in the tree", for messages about a change that can be undone.
pub fn undo_in_tree() -> String {
    let key = tree_key("undo").map(key_text);
    format!("{} in the tree", key.as_deref().unwrap_or("Undo"))
}

/// The action that a key pressed in the tree stands for.
pub fn tree_action(key: gdk::Key, modifiers: gdk::ModifierType) -> Option<&'static str> {
    let key = match key {
        gdk::Key::KP_Delete => gdk::Key::Delete,
        gdk::Key::KP_Enter | gdk::Key::ISO_Enter => gdk::Key::Return,
        // As with Shift or Caps Lock.
        key => key.to_lower(),
    };
    let pressed = Some((key, modifiers));
    let mut all = OF_THE_TREE.iter();
    all.find(|(_, key, _)| gtk::accelerator_parse(*key) == pressed)
        .map(|(action, _, _)| *action)
}

/// Whether a pressed key is one of the window, compared as GTK does it.
pub fn is_of_the_window(event: &gdk::KeyEvent) -> bool {
    OF_THE_WINDOW.iter().any(|(_, key, _)| {
        gtk::accelerator_parse(*key)
            .is_some_and(|(key, modifiers)| event.matches(key, modifiers) != gdk::KeyMatch::None)
    })
}

/// A help text followed by the keys of an action, if it has any.
pub fn with_keys(text: &str, action: &str) -> String {
    match find(&OF_THE_WINDOW, action).or_else(|| tree_key(action)) {
        Some(key) => with_key(text, key),
        None => text.to_owned(),
    }
}

/// The same for a key that belongs to no action.
pub fn with_key(text: &str, key: &str) -> String {
    format!("{text} ({})", key_text(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_keys_are_valid_and_used_once_in_each_place() {
        let window: Vec<_> = OF_THE_WINDOW.iter().map(|(_, key, _)| *key).collect();
        for (place, keys) in ELSEWHERE {
            let here = keys.iter().flat_map(|(keys, _)| keys.iter().copied());
            let mut all: Vec<_> = window.iter().copied().chain(here).collect();
            if place == TREE {
                all.extend(OF_THE_TREE.map(|(_, key, _)| key));
            }
            for key in &all {
                // `accelerator_parse` would need a display.
                let name = key.rsplit('>').next().unwrap();
                assert!(gtk::gdk::Key::from_name(name).is_some(), "{key}");
                for modifier in key.split('<').skip(1).filter_map(|m| m.split_once('>')) {
                    assert!(["Control", "Shift", "Alt"].contains(&modifier.0), "{key}");
                }
            }
            let count = all.len();
            all.sort_unstable();
            all.dedup();
            assert_eq!(all.len(), count, "{place}");
        }
    }

    #[test]
    fn finds_the_key_of_an_action() {
        assert_eq!(tree_key("new-folder"), Some("<Control><Shift>n"));
        assert_eq!(tree_key("redo"), Some("<Control><Shift>z"));
        assert_eq!(tree_key("open-selected"), Some("<Control>Return"));
        assert_eq!(tree_key("quick-connect"), None);
        assert_eq!(
            find(&OF_THE_WINDOW, "quick-connect"),
            Some("<Control><Shift>q")
        );
        let window = OF_THE_WINDOW.map(|(action, _, _)| action);
        assert!(window.iter().all(|action| tree_key(action).is_none()));
    }
}
