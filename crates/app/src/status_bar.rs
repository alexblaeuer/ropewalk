//! One line at the bottom: the last message and the number of connections.

use gtk::prelude::*;

pub struct StatusBar {
    pub root: gtk::Box,
    message: gtk::Label,
    connected: gtk::Label,
}

impl StatusBar {
    pub fn new() -> Self {
        let message = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let connected = gtk::Label::new(None);
        let root = gtk::Box::builder()
            .spacing(16)
            .css_classes(["status-bar", "secondary"])
            .build();
        root.append(&message);
        root.append(&connected);
        let bar = Self {
            root,
            message,
            connected,
        };
        bar.set_connected(0, 0);
        bar
    }

    pub fn show(&self, text: &str) {
        self.message.set_label(&text.replace('\n', " "));
        self.message.set_tooltip_text(Some(text));
    }

    pub fn set_connected(&self, connected: usize, all: usize) {
        self.connected.set_label(&if all == 0 {
            "No sessions".to_owned()
        } else {
            format!("{connected} of {all} connected")
        });
    }
}
