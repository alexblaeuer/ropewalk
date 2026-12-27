//! All keyboard shortcuts, and the dialog that lists them.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::dialogs::CANCEL;
use crate::safe::Safe;

/// Action of the window, key, and what it does. The window takes its shortcuts
/// from here.
pub const OF_THE_WINDOW: [(&str, &str, &str); 7] = [
    (
        "open-selected",
        "<Control><Shift>t",
        "Open the selected entry in a new tab",
    ),
    ("quick-connect", "<Control><Shift>q", "Quick connect"),
    ("close-pane", "<Control><Shift>w", "Close pane"),
    ("split-right", "<Control><Shift>e", "Split right"),
    ("split-down", "<Control><Shift>o", "Split down"),
    ("find", "<Control><Shift>f", "Find in scrollback"),
    (
        "command-bar",
        "<Control><Shift>b",
        "Show or hide the command bar",
    ),
];

type Group = (
    &'static str,
    &'static [(&'static [&'static str], &'static str)],
);

/// Keys that work only in one place. The widgets there handle them.
const ELSEWHERE: [Group; 6] = [
    (
        "Tabs and panes",
        &[
            (&["<Control>Page_Down"], "Next tab"),
            (&["<Control>Page_Up"], "Previous tab"),
            (
                &["<Alt>Left", "<Alt>Right", "<Alt>Up", "<Alt>Down"],
                "Go to the pane on that side",
            ),
        ],
    ),
    (
        "In a terminal",
        &[
            (&["<Control><Shift>c"], "Copy"),
            (&["<Control><Shift>v"], "Paste"),
            (&["<Shift>Insert"], "Paste the text selected last"),
            (&["Return"], "Connect again after a disconnect"),
        ],
    ),
    (
        "While finding",
        &[
            (&["Return"], "Older match"),
            (&["<Shift>Return"], "Newer match"),
            (&["Escape"], "Close the search"),
        ],
    ),
    (
        "In the tree",
        &[
            (&["Return"], "Open in a new tab"),
            (&["<Control>n"], "New connection"),
            (&["<Control><Shift>n"], "New folder"),
            (&["F2"], "Edit"),
            (&["<Control>d"], "Duplicate"),
            (&["Delete"], "Delete"),
            (&["<Control>z"], "Undo"),
            (&["Left", "Right"], "Close or open a folder"),
            (&["<Shift>F10"], "Menu of the entry"),
        ],
    ),
    (
        "While the command bar is open",
        &[(
            &["<Control>space"],
            "Send a space to its targets, for example at --More--",
        )],
    ),
    (
        "In the command bar",
        &[
            (
                &["<Control>Return"],
                "Send, or only Enter if the box is empty",
            ),
            (&["<Alt>Up"], "Previous command"),
            (&["<Alt>Down"], "Next command"),
            (&["Escape"], "Back to the terminal"),
        ],
    ),
];

/// For example "Ctrl+Shift+T", in the words of the menus.
pub fn key_text(key: &str) -> String {
    match gtk::accelerator_parse(key) {
        Some((key, modifiers)) => {
            // As it is called everywhere else in the app.
            gtk::accelerator_get_label(key, modifiers).replace("Return", "Enter")
        }
        None => key.to_owned(),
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

/// A help text followed by the keys of an action of the window, if it has any.
pub fn with_keys(text: &str, action: &str) -> String {
    match OF_THE_WINDOW.iter().find(|(name, _, _)| *name == action) {
        Some((_, key, _)) => format!("{text} ({})", key_text(key)),
        None => text.to_owned(),
    }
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
}
