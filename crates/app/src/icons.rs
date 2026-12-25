//! Icons that the icon theme does not have.

use gtk::prelude::*;
use ropewalk_core::layout::Axis;

/// A window with a line where it will be divided.
pub fn split(axis: Axis) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |area, cr, _, _| {
        use std::f64::consts::{FRAC_PI_2, PI};
        let color = area.color();
        cr.set_source_rgba(
            color.red().into(),
            color.green().into(),
            color.blue().into(),
            color.alpha().into(),
        );
        cr.set_line_width(1.0);
        let (left, top, right, bottom, radius) = (1.5, 2.5, 14.5, 13.5, 1.5);
        cr.new_sub_path();
        cr.arc(right - radius, top + radius, radius, -FRAC_PI_2, 0.0);
        cr.arc(right - radius, bottom - radius, radius, 0.0, FRAC_PI_2);
        cr.arc(left + radius, bottom - radius, radius, FRAC_PI_2, PI);
        cr.arc(left + radius, top + radius, radius, PI, PI + FRAC_PI_2);
        cr.close_path();
        match axis {
            Axis::Row => {
                cr.move_to(8.0, top);
                cr.line_to(8.0, bottom);
            }
            Axis::Column => {
                cr.move_to(left, 8.0);
                cr.line_to(right, 8.0);
            }
        }
        // Drawing can only fail if the surface is gone.
        let _ = cr.stroke();
    });
    area
}
