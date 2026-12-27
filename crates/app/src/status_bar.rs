//! One line at the bottom: the last message, the number of sessions that are
//! logging or connected, and the vault.

use gtk::prelude::*;
use ropewalk_core::vault::Status;

pub struct StatusBar {
    pub root: gtk::Box,
    message: gtk::Label,
    logging: gtk::Label,
    connected: gtk::Label,
    vault: gtk::Button,
}

impl StatusBar {
    pub fn new() -> Self {
        let message = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let logging = gtk::Label::builder()
            .visible(false)
            .tooltip_text("Sessions that are writing a log file")
            .build();
        let connected = gtk::Label::builder()
            .tooltip_text("How many of the open sessions are connected")
            .build();
        let root = gtk::Box::builder()
            .spacing(16)
            .css_classes(["status-bar", "secondary"])
            .build();
        root.append(&message);
        root.append(&logging);
        root.append(&connected);
        let vault = gtk::Button::builder()
            .action_name("win.switch-vault")
            .focus_on_click(false)
            .css_classes(["flat"])
            .build();
        root.append(&vault);
        let bar = Self {
            root,
            message,
            logging,
            connected,
            vault,
        };
        bar.set_vault(Status::Missing);
        bar.set_connected(0, 0);
        bar
    }

    pub fn show(&self, text: &str) {
        self.message.set_label(&text.replace('\n', " "));
        self.message.set_tooltip_text(Some(text));
    }

    pub fn set_vault(&self, status: Status) {
        let (text, tooltip) = match status {
            Status::Missing => ("No vault", "Create the vault"),
            Status::Locked => ("Vault locked", "Unlock the vault"),
            Status::Open => ("Vault open", "Lock the vault"),
        };
        self.vault.set_label(text);
        self.vault.set_tooltip_text(Some(tooltip));
    }

    /// Hidden if there is none.
    pub fn set_logging(&self, logging: usize) {
        self.logging.set_label(&format!("{logging} logging"));
        self.logging.set_visible(logging > 0);
    }

    pub fn set_connected(&self, connected: usize, all: usize) {
        self.connected.set_label(&if all == 0 {
            "No sessions".to_owned()
        } else {
            format!("{connected} of {all} connected")
        });
    }
}
