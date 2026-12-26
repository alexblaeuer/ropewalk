//! What Ropewalk is, its version, licence and website.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::dialogs::CANCEL;
use crate::safe::Safe;
use crate::window::logo;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const WEBSITE: &str = env!("CARGO_PKG_REPOSITORY");
const LICENSE: &str = "https://www.gnu.org/licenses/gpl-3.0.html";

pub fn show(safe: &Rc<Safe>) {
    let picture = logo(72);
    picture.set_margin_start(0);
    picture.set_halign(gtk::Align::Center);
    let link = |address: &str, text: &str| {
        gtk::LinkButton::builder()
            .uri(address)
            .label(text)
            .halign(gtk::Align::Center)
            .build()
    };
    let text = |text: &str| {
        gtk::Label::builder()
            .label(text)
            .wrap(true)
            .max_width_chars(44)
            .justify(gtk::Justification::Center)
            .build()
    };
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(&picture);
    content.append(&text(&format!("Version {VERSION}")));
    content.append(&text("SSH sessions in tabs and split panes."));
    let website = link(WEBSITE, "Website");
    content.append(&website);
    let terms = text(
        "Copyright © 2026 Alex Bläuer. Free software under the GNU General Public License, \
         version 3 or later. It comes with no warranty.",
    );
    terms.add_css_class("secondary");
    content.append(&terms);
    content.append(&link(LICENSE, "Read the licence"));

    let dialog = adw::AlertDialog::new(Some("Ropewalk"), None);
    dialog.add_responses(&[(CANCEL, "Close")]);
    dialog.set_close_response(CANCEL);
    dialog.set_extra_child(Some(&content));
    dialog.set_focus(Some(&website));
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        safe.ask(dialog, false).await;
    });
}
