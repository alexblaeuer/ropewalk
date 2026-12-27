//! Help texts that appear only in certain places or cases.

use gtk::prelude::*;

/// Shows the whole text of a label, but only while it is cut off.
pub fn show_if_cut(label: &gtk::Label) {
    label.set_has_tooltip(true);
    label.connect_query_tooltip(|label, _, _, _, tooltip| {
        tooltip.set_text(Some(&label.label()));
        label.layout().is_ellipsized()
    });
}

/// Shows a help text on the divider only, not on what is beside it.
pub fn explain_divider(paned: &gtk::Paned, thickness: i32, reach: f64, help: &'static str) {
    paned.set_has_tooltip(true);
    paned.connect_query_tooltip(move |paned, x, y, by_keyboard, tooltip| {
        let is_row = paned.orientation() == gtk::Orientation::Horizontal;
        let along = f64::from(if is_row { x } else { y });
        let start = f64::from(paned.position());
        let end = start + f64::from(thickness);
        tooltip.set_text(Some(help));
        if by_keyboard {
            paned.is_focus()
        } else {
            (start - reach..=end + reach).contains(&along)
        }
    });
}
