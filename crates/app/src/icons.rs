//! Icons that the icon theme does not have.

use gtk::prelude::*;
use gtk::{gdk, glib};
use ropewalk_core::layout::Axis;

/// Size and place shared by all icons drawn here.
pub fn prepare(area: &gtk::DrawingArea) {
    area.set_content_width(16);
    area.set_content_height(16);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
}

fn use_color(area: &gtk::DrawingArea, cr: &gtk::cairo::Context) {
    let color = area.color();
    cr.set_source_rgba(
        color.red().into(),
        color.green().into(),
        color.blue().into(),
        color.alpha().into(),
    );
    cr.set_line_width(1.0);
}

/// A connection: a screen on a foot, filled when a session is open.
pub fn draw_monitor(area: &gtk::DrawingArea, open: bool) {
    area.set_draw_func(move |area, cr, _, _| {
        use_color(area, cr);
        screen_outline(cr);
        if open {
            // Drawing can only fail if the surface is gone.
            let _ = cr.fill_preserve();
        }
        screen_foot(cr);
        let _ = cr.stroke();
    });
}

fn screen_outline(cr: &gtk::cairo::Context) {
    cr.rectangle(1.5, 2.5, 13.0, 8.0);
}

fn screen_foot(cr: &gtk::cairo::Context) {
    cr.move_to(8.0, 11.0);
    cr.line_to(8.0, 13.5);
    cr.move_to(4.5, 13.5);
    cr.line_to(11.5, 13.5);
}

fn folder_outline(cr: &gtk::cairo::Context) {
    cr.move_to(1.5, 12.5);
    cr.line_to(1.5, 3.5);
    cr.line_to(6.0, 3.5);
    cr.line_to(7.5, 5.5);
    cr.line_to(14.5, 5.5);
    cr.line_to(14.5, 12.5);
    cr.close_path();
}

pub fn draw_folder(area: &gtk::DrawingArea) {
    area.set_draw_func(|area, cr, _, _| {
        use_color(area, cr);
        folder_outline(cr);
        let _ = cr.stroke();
    });
}

/// Two sliders: an entry with settings of its own.
pub fn draw_sliders(area: &gtk::DrawingArea) {
    area.set_draw_func(|area, cr, _, _| {
        use std::f64::consts::TAU;
        use_color(area, cr);
        for (y, knob) in [(5.5, 10.0), (10.5, 6.0)] {
            cr.move_to(2.0, y);
            cr.line_to(knob - 2.0, y);
            cr.move_to(knob + 2.0, y);
            cr.line_to(14.0, y);
            cr.new_sub_path();
            cr.arc(knob, y, 2.0, 0.0, TAU);
        }
        let _ = cr.stroke();
    });
}

/// An inventory server: two boxes on top of each other.
pub fn draw_server(area: &gtk::DrawingArea) {
    area.set_draw_func(|area, cr, _, _| {
        use_color(area, cr);
        for y in [3.5, 8.5] {
            cr.rectangle(2.5, y, 11.0, 4.0);
            cr.move_to(4.5, y + 2.0);
            cr.line_to(6.5, y + 2.0);
        }
        let _ = cr.stroke();
    });
}

/// A closed padlock.
pub fn draw_lock(area: &gtk::DrawingArea) {
    area.set_draw_func(|area, cr, _, _| {
        use std::f64::consts::PI;
        use_color(area, cr);
        cr.rectangle(3.5, 7.5, 9.0, 6.0);
        cr.move_to(5.5, 7.5);
        cr.line_to(5.5, 5.5);
        cr.arc(8.0, 5.5, 2.5, PI, 0.0);
        cr.line_to(10.5, 7.5);
        // Drawing can only fail if the surface is gone.
        let _ = cr.stroke();
    });
}

/// Upright bars side by side, one for each color. For places that take only
/// an icon and no widget.
pub fn bars(colors: &[gdk::RGBA]) -> gdk::MemoryTexture {
    // Twice the size it is shown in, for sharp screens.
    const SIZE: usize = 32;
    const WIDTH: usize = 6;
    const STEP: usize = 10;
    const MARGIN: usize = 4;
    let shown = colors.len().min(3);
    let start = (SIZE - (shown * STEP).saturating_sub(STEP - WIDTH)) / 2;
    let mut pixels = vec![0; SIZE * SIZE * 4];
    for (number, color) in colors.iter().take(shown).enumerate() {
        let left = start + number * STEP;
        let byte = |part: f32| (part * 255.0).round() as u8;
        let pixel = [
            byte(color.red()),
            byte(color.green()),
            byte(color.blue()),
            255,
        ];
        for y in MARGIN..SIZE - MARGIN {
            for x in left..left + WIDTH {
                let at = (y * SIZE + x) * 4;
                pixels[at..at + 4].copy_from_slice(&pixel);
            }
        }
    }
    gdk::MemoryTexture::new(
        SIZE as i32,
        SIZE as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(pixels),
        SIZE * 4,
    )
}

/// Small filled circles side by side, at most two. For places that take only an
/// icon and no widget.
pub fn dots(colors: &[gdk::RGBA]) -> gdk::MemoryTexture {
    // Twice the size it is shown in, for sharp screens.
    const SIZE: usize = 32;
    const RADIUS: f32 = 7.5;
    /// Between the middles of two dots.
    const STEP: f32 = 17.0;
    let shown = &colors[..colors.len().min(2)];
    let first = (SIZE as f32 - STEP * shown.len().saturating_sub(1) as f32) / 2.0;
    let byte = |part: f32| (part * 255.0).round() as u8;
    let mut pixels = vec![0; SIZE * SIZE * 4];
    for (at, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((at % SIZE) as f32 + 0.5, (at / SIZE) as f32 + 0.5);
        for (number, color) in shown.iter().enumerate() {
            let middle = first + number as f32 * STEP;
            let distance = (x - middle).hypot(y - SIZE as f32 / 2.0);
            // Fades out over one pixel, for a smooth edge.
            let alpha = (RADIUS + 0.5 - distance).clamp(0.0, 1.0);
            if alpha > 0.0 {
                pixel.copy_from_slice(&[
                    byte(color.red()),
                    byte(color.green()),
                    byte(color.blue()),
                    byte(alpha),
                ]);
            }
        }
    }
    gdk::MemoryTexture::new(
        SIZE as i32,
        SIZE as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(pixels),
        SIZE * 4,
    )
}

/// A screen with a plus sign.
pub fn new_connection() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    prepare(&area);
    area.set_draw_func(|area, cr, _, _| {
        use_color(area, cr);
        screen_outline(cr);
        cr.move_to(8.0, 4.5);
        cr.line_to(8.0, 8.5);
        cr.move_to(6.0, 6.5);
        cr.line_to(10.0, 6.5);
        screen_foot(cr);
        // Drawing can only fail if the surface is gone.
        let _ = cr.stroke();
    });
    area
}

/// A folder with a plus sign.
pub fn new_folder() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    prepare(&area);
    area.set_draw_func(|area, cr, _, _| {
        use_color(area, cr);
        folder_outline(cr);
        cr.move_to(8.0, 7.0);
        cr.line_to(8.0, 11.0);
        cr.move_to(6.0, 9.0);
        cr.line_to(10.0, 9.0);
        let _ = cr.stroke();
    });
    area
}

/// A circle that ends in an arrow.
pub fn reconnect() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    prepare(&area);
    area.set_draw_func(|area, cr, _, _| {
        use std::f64::consts::PI;
        use_color(area, cr);
        // Open at the top right, where the arrow is.
        cr.arc(8.0, 8.0, 5.5, 0.0, 1.75 * PI);
        cr.move_to(12.5, 1.0);
        cr.line_to(12.5, 4.5);
        cr.line_to(9.0, 4.5);
        // Drawing can only fail if the surface is gone.
        let _ = cr.stroke();
    });
    area
}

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
        use_color(area, cr);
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
