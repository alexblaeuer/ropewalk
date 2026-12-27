//! The terminal widget.
//!
//! A wrapper around `vte4::Terminal`, for two reasons: subclassing it crashes
//! in vte4 0.10.0, and it has no signal for a changed column or row count.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, pango};
use ropewalk_core::session::TerminalSize;
use ropewalk_core::settings::Scheme;
use ropewalk_core::storage::TerminalSettings;
use vte4::prelude::*;

use crate::style;

mod imp {
    use super::*;

    type SizeCallback = Box<dyn Fn(TerminalSize)>;

    // The parent class is gtk::Widget. Not adw::Bin: a layout manager would
    // bypass size_allocate.
    #[derive(Default)]
    pub struct TermView {
        last: Cell<(i64, i64)>,
        pub vte: vte4::Terminal,
        pub on_size: RefCell<Option<SizeCallback>>,
        pub settings: RefCell<Option<TerminalSettings>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TermView {
        const NAME: &'static str = "RopewalkTermView";
        type Type = super::TermView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for TermView {
        fn constructed(&self) {
            self.parent_constructed();
            self.vte.set_parent(&*self.obj());
        }

        fn dispose(&self) {
            self.vte.unparent();
        }
    }

    impl WidgetImpl for TermView {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let m = self.vte.measure(orientation, for_size);
            (m.0, m.1, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.vte.allocate(width, height, baseline, None);
            let now = (self.vte.column_count(), self.vte.row_count());
            if now != self.last.get() {
                self.last.set(now);
                if let Some(callback) = &*self.on_size.borrow() {
                    callback(super::size(now));
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct TermView(ObjectSubclass<imp::TermView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

fn size((columns, rows): (i64, i64)) -> TerminalSize {
    let limit = |n: i64| n.clamp(1, 10_000) as u32;
    TerminalSize {
        columns: limit(columns),
        rows: limit(rows),
    }
}

impl TermView {
    pub fn new() -> Self {
        let view: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        view.add_css_class("terminal");
        let vte = view.vte();
        vte.set_mouse_autohide(true);
        vte.set_audible_bell(false);
        // See style::set_audio_bell.
        if let Some(settings) = gtk::Settings::default() {
            settings
                .bind_property("gtk-error-bell", vte, "audible-bell")
                .sync_create()
                .build();
        }
        view
    }

    /// Font and scrollback. Fewer lines remove the oldest text at once.
    pub fn use_settings(&self, settings: TerminalSettings) {
        let old = self.imp().settings.borrow().clone();
        let vte = self.vte();
        let font = &settings.font;
        if old.as_ref().is_none_or(|old| old.font != *font) {
            let font = font.as_deref().map(pango::FontDescription::from_string);
            vte.set_font(font.as_ref());
        }
        let lines = settings.scrollback_lines;
        if old.is_none_or(|old| old.scrollback_lines != lines) {
            vte.set_scrollback_lines(lines.into());
        }
        self.imp().settings.replace(Some(settings));
    }

    /// Also changes the text that is there already.
    pub fn set_scheme(&self, scheme: Scheme) {
        let look = style::terminal(scheme);
        let palette = look.palette.map(style::color);
        let palette: Vec<&gdk::RGBA> = palette.iter().collect();
        self.vte().set_colors(
            Some(&style::color(look.text)),
            Some(&style::color(look.background)),
            &palette,
        );
    }

    pub fn vte(&self) -> &vte4::Terminal {
        &self.imp().vte
    }

    /// Called with the first size and after each change.
    pub fn on_size(&self, callback: impl Fn(TerminalSize) + 'static) {
        self.imp().on_size.replace(Some(Box::new(callback)));
    }

    /// Everything the terminal wants to send: typing, pasted text and replies
    /// to questions from the server.
    pub fn on_input(&self, callback: impl Fn(Vec<u8>) + 'static) {
        self.vte().connect_commit(move |_, text, size| {
            // The binding cuts the text at a zero byte. Only Ctrl+Space and
            // the like send one, always as the last byte.
            let mut bytes = text.as_bytes().to_vec();
            bytes.resize(size as usize, 0);
            callback(bytes);
        });
    }
}
