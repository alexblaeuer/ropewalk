//! The main window.

use adw::prelude::*;
use gtk::glib;

use crate::args::Start;
use crate::pane::Pane;

pub fn open(app: &adw::Application, runtime: &tokio::runtime::Handle, start: Start) {
    let header = adw::HeaderBar::builder().show_title(false).build();
    header.pack_start(&logo());
    header.pack_start(
        &gtk::Label::builder()
            .label("Ropewalk")
            .css_classes(["app-name"])
            .build(),
    );
    header.pack_end(&theme_button());

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&header);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Ropewalk")
        .default_width(1000)
        .default_height(660)
        .content(&content)
        .build();

    match start.target {
        Some(target) => {
            window.set_title(Some(&format!("{target} – Ropewalk")));
            let pane = Pane::new(runtime, target, start.key_file);
            content.append(&pane.root);
            pane.focus();
            // The window keeps the pane alive until it is closed.
            window.connect_close_request(move |_| {
                pane.close();
                glib::Propagation::Proceed
            });
        }
        None => content.append(
            &adw::StatusPage::builder()
                .title("No session")
                .description("Start Ropewalk with an address, for example: ropewalk user@host")
                .vexpand(true)
                .build(),
        ),
    }
    window.present();
}

/// Two crossing strands, one teal and one yellow.
fn logo() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(20)
        .content_height(20)
        .valign(gtk::Align::Center)
        .margin_start(6)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(|_, cr, width, height| {
        let (w, h) = (f64::from(width), f64::from(height));
        cr.set_line_width(w * 0.13);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        let teal = if adw::StyleManager::default().is_dark() {
            "#74CBC3"
        } else {
            "#0D5F63"
        };
        for (color, from, to) in [(teal, 0.2, 0.8), ("#F0B429", 0.8, 0.2)] {
            let color = crate::style::color(color);
            cr.set_source_rgb(
                color.red().into(),
                color.green().into(),
                color.blue().into(),
            );
            cr.move_to(w * from, h * 0.08);
            cr.curve_to(w * from, h * 0.5, w * to, h * 0.5, w * to, h * 0.92);
            // Drawing can only fail if the surface is gone.
            let _ = cr.stroke();
        }
    });
    adw::StyleManager::default().connect_dark_notify(glib::clone!(
        #[weak]
        area,
        move |_| area.queue_draw()
    ));
    area
}

fn theme_button() -> gtk::Button {
    let button = gtk::Button::builder()
        .tooltip_text("Switch between light and dark")
        .focus_on_click(false)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(
        "Switch between light and dark",
    )]);
    let manager = adw::StyleManager::default();
    let show = |button: &gtk::Button, dark: bool| {
        button.set_icon_name(if dark {
            "weather-clear-symbolic"
        } else {
            "weather-clear-night-symbolic"
        });
    };
    show(&button, manager.is_dark());
    manager.connect_dark_notify(glib::clone!(
        #[weak]
        button,
        move |manager| show(&button, manager.is_dark())
    ));
    button.connect_clicked(move |_| {
        manager.set_color_scheme(if manager.is_dark() {
            adw::ColorScheme::ForceLight
        } else {
            adw::ColorScheme::ForceDark
        });
    });
    button
}
