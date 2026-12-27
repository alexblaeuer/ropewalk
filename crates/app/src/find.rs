//! A row to find text in the scrollback of a terminal.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use vte4::prelude::*;

use crate::shortcuts::with_key;

/// From PCRE2, which VTE uses. It wants the second one for every search.
const CASELESS: u32 = 0x0000_0008;
const MULTILINE: u32 = 0x0000_0400;

#[derive(Clone, Copy)]
enum Direction {
    Older,
    Newer,
}

pub struct Find {
    /// Hidden at first.
    pub root: gtk::Box,
    entry: gtk::Entry,
    result: gtk::Label,
    vte: vte4::Terminal,
}

impl Find {
    pub fn new(vte: &vte4::Terminal) -> Rc<Self> {
        let entry = gtk::Entry::builder()
            .placeholder_text("Find in scrollback")
            .tooltip_text("Find text on the screen and in what has scrolled away")
            .hexpand(true)
            .max_width_chars(40)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label("Find in scrollback")]);
        let result = gtk::Label::new(None);
        let root = gtk::Box::builder()
            .spacing(6)
            .visible(false)
            .css_classes(["find"])
            .build();
        root.append(&entry);
        root.append(&result);
        vte.search_set_wrap_around(true);
        let find = Rc::new(Self {
            root,
            entry,
            result,
            vte: vte.clone(),
        });
        type Run = fn(&Find);
        let buttons: [(&str, &str, &str, Run); 3] = [
            ("go-up-symbolic", "Older match", "Return", |find| {
                find.go(Direction::Older);
            }),
            ("go-down-symbolic", "Newer match", "<Shift>Return", |find| {
                find.go(Direction::Newer);
            }),
            (
                "window-close-symbolic",
                "Close search",
                "Escape",
                Find::close,
            ),
        ];
        for (icon, name, key, run) in buttons {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(with_key(name, key))
                .focus_on_click(false)
                .css_classes(["flat"])
                .build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            let weak = Rc::downgrade(&find);
            button.connect_clicked(move |_| {
                if let Some(find) = weak.upgrade() {
                    run(&find);
                }
            });
            find.root.append(&button);
        }
        let weak = Rc::downgrade(&find);
        find.entry.connect_changed(move |_| {
            if let Some(find) = weak.upgrade() {
                find.start();
            }
        });
        find.connect_keys();
        find
    }

    pub fn open(&self) {
        self.root.set_visible(true);
        // Selects the text from last time.
        self.entry.grab_focus();
        self.start();
    }

    fn close(&self) {
        self.vte.search_set_regex(None, 0);
        self.root.set_visible(false);
        self.vte.grab_focus();
    }

    /// Looks for a new text, from what is on the screen upwards.
    fn start(&self) {
        let text = self.entry.text();
        let regex = (!text.is_empty())
            .then(|| vte4::Regex::for_search(&escape(&text), CASELESS | MULTILINE).ok())
            .flatten();
        self.vte.unselect_all();
        self.vte.search_set_regex(regex.as_ref(), 0);
        self.go(Direction::Older);
    }

    fn go(&self, direction: Direction) {
        let empty = self.entry.text().is_empty();
        let found = !empty
            && match direction {
                Direction::Older => self.vte.search_find_previous(),
                Direction::Newer => self.vte.search_find_next(),
            };
        let missing = !empty && !found;
        self.result
            .set_label(if missing { "Not found" } else { "" });
    }

    fn connect_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(find) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    find.go(if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
                        Direction::Newer
                    } else {
                        Direction::Older
                    });
                }
                gdk::Key::Escape => find.close(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.entry.add_controller(keys);
    }
}

/// The text itself, not a pattern.
fn escape(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_punctuation() || c == ' ' {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_is_no_pattern() {
        assert_eq!(super::escape("a.b* c\\1é"), "a\\.b\\*\\ c\\\\1é");
    }
}
