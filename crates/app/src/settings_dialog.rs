//! The settings page.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{glib, pango};
use ropewalk_core::log;
use ropewalk_core::settings::Scheme;
use ropewalk_core::storage::{self, AppSettings, MAX_SCROLLBACK, Theme};

use crate::dialogs::{self, CONTINUE};
use crate::edit_dialog::{
    drop_down, entry, error_label, grid, grid_row, note, save_dialog, with_footer,
};
use crate::library::local_time;
use crate::safe::Safe;
use crate::words;

/// Shown first in the font dialog if no font was chosen before.
const FIRST_FONT: &str = "Monospace 11";

pub fn show(safe: &Rc<Safe>) {
    let safe = safe.clone();
    glib::spawn_future_local(async move { edit(&safe).await });
}

async fn edit(safe: &Rc<Safe>) {
    // Read again, because the file may have been changed or repaired.
    let mut settings = match safe.library.load_settings().await {
        Ok(settings) => settings,
        Err(error) => {
            let dialog = dialogs::problem("The settings cannot be used", &error.to_string());
            safe.ask(dialog, false).await;
            return;
        }
    };
    #[cfg(feature = "update-check")]
    let mut look = crate::updates::choice(safe).await;
    loop {
        let page = Page::new(settings);
        #[cfg(feature = "update-check")]
        let look_box = page.add_updates(safe, look);
        if safe.ask(page.dialog.clone(), false).await != CONTINUE {
            return;
        }
        settings = page.read();
        #[cfg(feature = "update-check")]
        if look != Some(look_box.is_active()) {
            look = Some(look_box.is_active());
            if let Err(error) = crate::updates::save_choice(safe, look_box.is_active()).await {
                let dialog = dialogs::problem("The settings were not saved", &error);
                safe.ask(dialog, false).await;
                continue;
            }
        }
        let Err(error) = safe.library.save_settings(settings.clone()).await else {
            safe.say("The settings were saved.");
            return;
        };
        let dialog = dialogs::problem("The settings were not saved", &error.to_string());
        safe.ask(dialog, false).await;
        // Once more, so that the changes are not lost.
    }
}

struct Page {
    dialog: adw::AlertDialog,
    grid: gtk::Grid,
    rows: Cell<i32>,
    /// As they were when the dialog opened.
    start: AppSettings,
    theme: gtk::DropDown,
    audio_bell: gtk::CheckButton,
    scheme: gtk::DropDown,
    system_font: gtk::CheckButton,
    font: gtk::FontDialogButton,
    scrollback: gtk::SpinButton,
    confirm_paste: gtk::CheckButton,
    file_name: gtk::Entry,
    example: gtk::Label,
    timestamps: gtk::CheckButton,
    error: gtk::Label,
}

fn theme_text(theme: Theme) -> &'static str {
    match theme {
        Theme::System => "Like the system",
        Theme::Light => "Light",
        Theme::Dark => "Dark",
    }
}

/// Offers only fonts where all letters have the same width.
fn font_button(font: Option<&str>) -> gtk::FontDialogButton {
    let same_width = gtk::CustomFilter::new(|item| {
        if let Some(family) = item.downcast_ref::<pango::FontFamily>() {
            family.is_monospace()
        } else if let Some(face) = item.downcast_ref::<pango::FontFace>() {
            face.family().is_monospace()
        } else {
            true
        }
    });
    let dialog = gtk::FontDialog::builder()
        .title("Font of the terminal")
        .modal(true)
        .filter(&same_width)
        .build();
    let button = gtk::FontDialogButton::new(Some(dialog));
    let font = pango::FontDescription::from_string(font.unwrap_or(FIRST_FONT));
    button.set_font_desc(&font);
    button.update_property(&[gtk::accessible::Property::Label("Font of the terminal")]);
    button
}

impl Page {
    fn new(start: AppSettings) -> Rc<Self> {
        let check = |text: &str, active: bool| {
            gtk::CheckButton::builder()
                .label(text)
                .active(active)
                .build()
        };
        let terminal = &start.terminal;
        let theme = drop_down(&Theme::ALL.map(theme_text));
        let at = Theme::ALL.iter().position(|t| *t == start.appearance.theme);
        theme.set_selected(at.unwrap_or(0) as u32);
        let scheme = drop_down(&Scheme::ALL.map(words::scheme));
        let at = Scheme::ALL.iter().position(|s| *s == terminal.color_scheme);
        scheme.set_selected(at.unwrap_or(0) as u32);
        let scrollback = gtk::SpinButton::with_range(0.0, f64::from(MAX_SCROLLBACK), 1000.0);
        scrollback.set_value(terminal.scrollback_lines.into());
        scrollback.set_halign(gtk::Align::Start);
        let page = Rc::new(Self {
            dialog: save_dialog("Settings", None),
            grid: grid(),
            rows: Cell::default(),
            theme,
            audio_bell: check("Audio bell", start.appearance.audio_bell),
            scheme,
            system_font: check("Monospace font of the system", terminal.font.is_none()),
            font: font_button(terminal.font.as_deref()),
            scrollback,
            confirm_paste: check("Ask before pasting several lines", terminal.confirm_paste),
            file_name: entry(&start.log.file_name),
            example: note(""),
            timestamps: check(
                "Date and time before each line of plain logs",
                start.log.timestamps,
            ),
            error: error_label(),
            start,
        });
        page.arrange();
        page.system_font
            .bind_property("active", &page.font, "visible")
            .sync_create()
            .invert_boolean()
            .build();
        let weak: Weak<Self> = Rc::downgrade(&page);
        page.file_name.connect_changed(move |_| {
            if let Some(page) = weak.upgrade() {
                page.refresh();
            }
        });
        page.refresh();
        page.dialog.set_focus(Some(&page.theme));
        page
    }

    fn arrange(&self) {
        let logs = storage::data_folder().map(|folder| folder.join("logs"));
        let logs = logs.map_or_else(String::new, |folder| {
            format!("They are in {}.", folder.display())
        });
        let logs = note(&logs);
        logs.set_wrap_mode(pango::WrapMode::WordChar);
        logs.set_selectable(true);
        logs.set_can_focus(false);
        self.example.set_wrap_mode(pango::WrapMode::WordChar);
        let sections: [(&str, Vec<(&str, gtk::Widget)>); 3] = [
            (
                "Appearance and sound",
                vec![
                    ("Colours", self.theme.clone().upcast()),
                    ("", self.audio_bell.clone().upcast()),
                    (
                        "",
                        note(
                            "Beeps when a server asks for it, and when a key can do nothing in \
                             a text field.",
                        )
                        .upcast(),
                    ),
                ],
            ),
            (
                "Terminal",
                vec![
                    ("Font", self.system_font.clone().upcast()),
                    ("", self.font.clone().upcast()),
                    ("Colour scheme", self.scheme.clone().upcast()),
                    (
                        "",
                        note("For sessions where neither the connection nor a folder sets one.")
                            .upcast(),
                    ),
                    ("Scrollback lines", self.scrollback.clone().upcast()),
                    (
                        "",
                        note("Fewer lines remove older text from open sessions.").upcast(),
                    ),
                    ("", self.confirm_paste.clone().upcast()),
                ],
            ),
            (
                "Session logs",
                vec![
                    ("File name", self.file_name.clone().upcast()),
                    ("", self.example.clone().upcast()),
                    ("", self.timestamps.clone().upcast()),
                    (
                        "",
                        note(
                            "Logs are not encrypted and can contain sensitive data, for example \
                             text that a server repeats. Logging is switched on in the settings \
                             of a folder or connection. Changes here apply at the next connect.",
                        )
                        .upcast(),
                    ),
                    ("", logs.upcast()),
                ],
            ),
        ];
        for (title, rows) in sections {
            self.add_section(title, rows);
        }
        let content = with_footer(&self.grid, &[&self.error]);
        self.dialog.set_extra_child(Some(&content));
    }

    /// Returns the box that switches the daily check on.
    #[cfg(feature = "update-check")]
    fn add_updates(&self, safe: &Rc<Safe>, look: Option<bool>) -> gtk::CheckButton {
        let look = gtk::CheckButton::builder()
            .label("Look for new versions once a day")
            .active(look == Some(true))
            .build();
        self.add_section(
            "Updates",
            vec![
                ("", look.clone().upcast()),
                (
                    "",
                    note(
                        "Asks GitHub, which sees your IP address but not your version. Nothing \
                         is installed.",
                    )
                    .upcast(),
                ),
                ("", crate::updates::check_now(safe).upcast()),
            ],
        );
        look
    }

    fn add_section(&self, title: &str, rows: Vec<(&str, gtk::Widget)>) {
        let mut row = self.rows.get();
        let title = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .margin_top(if row == 0 { 0 } else { 10 })
            .css_classes(["heading"])
            .accessible_role(gtk::AccessibleRole::Heading)
            .build();
        self.grid.attach(&title, 0, row, 2, 1);
        row += 1;
        for (label, widget) in rows {
            grid_row(&self.grid, row, label, &widget);
            row += 1;
        }
        self.rows.set(row);
    }

    fn refresh(&self) {
        let file_name = self.file_name.text();
        let example = log::example(&file_name, local_time);
        self.example.set_label(&format!(
            "{{folder}}, {{name}}, {{date}} and {{time}} are filled in. Example: {example}"
        ));
        let problem = if file_name.trim().is_empty() {
            Some("a file name for logs is needed")
        } else {
            self.read().problem()
        };
        let text = problem.map(|problem| format!("This cannot be saved: {problem}."));
        self.error.set_label(text.as_deref().unwrap_or_default());
        self.error.set_visible(problem.is_some());
        self.dialog
            .set_response_enabled(CONTINUE, problem.is_none());
    }

    fn read(&self) -> AppSettings {
        // Takes over a number that was typed just now.
        self.scrollback.update();
        let mut new = self.start.clone();
        let theme = Theme::ALL.get(self.theme.selected() as usize);
        new.appearance.theme = theme.copied().unwrap_or_default();
        new.appearance.audio_bell = self.audio_bell.is_active();
        let scheme = Scheme::ALL.get(self.scheme.selected() as usize);
        new.terminal.color_scheme = scheme.copied().unwrap_or_default();
        let font = self.font.font_desc().map(|font| font.to_str().to_string());
        new.terminal.font = font.filter(|_| !self.system_font.is_active());
        // The range of the field has no negative numbers.
        new.terminal.scrollback_lines = self.scrollback.value_as_int().max(0) as u32;
        new.terminal.confirm_paste = self.confirm_paste.is_active();
        new.log.file_name = self.file_name.text().trim().to_owned();
        new.log.timestamps = self.timestamps.is_active();
        new
    }
}
