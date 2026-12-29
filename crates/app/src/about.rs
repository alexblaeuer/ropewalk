//! What Ropewalk is, its version, license and website.

use std::rc::Rc;

use gtk::gdk;

use crate::APP_ID;
use crate::safe::Safe;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const WEBSITE: &str = env!("CARGO_PKG_REPOSITORY");

pub fn show(safe: &Rc<Safe>) {
    let dialog = adw::AboutDialog::builder()
        .application_name("Ropewalk")
        .version(VERSION)
        .comments("SSH sessions in tabs and split panes.")
        .website(WEBSITE)
        .copyright("Copyright © 2026 Alex Bläuer")
        // Shows a link to the license, and that there is no warranty.
        .license_type(gtk::License::Gpl30)
        .build();
    // It is missing when Ropewalk runs without being installed.
    let icons = gdk::Display::default().map(|display| gtk::IconTheme::for_display(&display));
    if icons.is_some_and(|icons| icons.has_icon(APP_ID)) {
        dialog.set_application_icon(APP_ID);
    }
    safe.dialogs.show(dialog);
}
