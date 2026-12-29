//! The settings of the whole app.

use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{glib, pango};
use ropewalk_core::log;
use ropewalk_core::settings::Scheme;
use ropewalk_core::storage::{self, AppSettings, MAX_SCROLLBACK, Theme};

use crate::config_window::{ConfigWindow, Problem, combo_row, group, switch_row};
use crate::dialogs::{self, CONTINUE};
use crate::edit_dialog::note;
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
        if safe.ask(page.window.clone(), false).await != CONTINUE {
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

/// The place of the category with the only value that can be wrong.
const LOGS: usize = 2;

struct Page {
    window: Rc<ConfigWindow>,
    /// As they were when the window opened.
    start: AppSettings,
    theme: adw::ComboRow,
    audio_bell: adw::SwitchRow,
    scheme: adw::ComboRow,
    system_font: adw::SwitchRow,
    font: gtk::FontDialogButton,
    scrollback: adw::SpinRow,
    confirm_paste: adw::SwitchRow,
    file_name: adw::EntryRow,
    example: gtk::Label,
    timestamps: adw::SwitchRow,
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
        let terminal = &start.terminal;
        let theme = Theme::ALL.iter().position(|t| *t == start.appearance.theme);
        let scheme = Scheme::ALL.iter().position(|s| *s == terminal.color_scheme);
        let scrollback = adw::SpinRow::with_range(0.0, f64::from(MAX_SCROLLBACK), 1000.0);
        scrollback.set_title("Scrollback lines");
        scrollback.set_subtitle("Fewer lines remove older text from open sessions.");
        scrollback.set_value(terminal.scrollback_lines.into());
        let page = Rc::new(Self {
            window: ConfigWindow::new("Settings"),
            theme: combo_row(
                "Colors",
                "Terminals have their own color scheme.",
                &Theme::ALL.map(theme_text),
                theme.unwrap_or(0),
            ),
            audio_bell: switch_row(
                "Audio bell",
                "Beeps when a server asks for it, and when a key can do nothing in a text field.",
                start.appearance.audio_bell,
            ),
            scheme: combo_row(
                "Color scheme",
                "For sessions where neither the connection nor a folder sets one.",
                &Scheme::ALL.map(words::scheme),
                scheme.unwrap_or(0),
            ),
            system_font: switch_row("Monospace font of the system", "", terminal.font.is_none()),
            font: font_button(terminal.font.as_deref()),
            scrollback,
            confirm_paste: switch_row(
                "Ask before pasting several lines",
                "Shows the text first, so that it can be checked and changed.",
                terminal.confirm_paste,
            ),
            file_name: adw::EntryRow::builder()
                .title("File name")
                .text(&start.log.file_name)
                .activates_default(true)
                .build(),
            example: note(""),
            timestamps: switch_row(
                "Date and time before each line",
                "Only in plain logs, not in raw ones.",
                start.log.timestamps,
            ),
            start,
        });
        page.arrange();
        let weak: Weak<Self> = Rc::downgrade(&page);
        page.file_name.connect_changed(move |_| {
            if let Some(page) = weak.upgrade() {
                page.refresh();
            }
        });
        page.refresh();
        page.window.set_focus(&page.theme);
        page
    }

    fn arrange(&self) {
        self.window.add(
            "Appearance and sound",
            "preferences-desktop-appearance-symbolic",
            &[
                group("Window", &[self.theme.upcast_ref()]),
                group("Sound", &[self.audio_bell.upcast_ref()]),
            ],
        );

        self.font.set_valign(gtk::Align::Center);
        let font = adw::ActionRow::builder()
            .title("Font")
            .activatable_widget(&self.font)
            .build();
        font.add_suffix(&self.font);
        self.system_font
            .bind_property("active", &font, "visible")
            .sync_create()
            .invert_boolean()
            .build();
        self.window.add(
            "Terminal",
            "utilities-terminal-symbolic",
            &[
                group(
                    "Text",
                    &[
                        self.system_font.upcast_ref(),
                        font.upcast_ref(),
                        self.scheme.upcast_ref(),
                    ],
                ),
                group(
                    "Behavior",
                    &[
                        self.scrollback.upcast_ref(),
                        self.confirm_paste.upcast_ref(),
                    ],
                ),
            ],
        );

        let privacy = note(
            "Logs are not encrypted and can contain sensitive data, for example text that a \
             server repeats. Logging is switched on in the settings of a folder or connection. \
             Changes here apply at the next connect.",
        );
        let logs = storage::data_folder().map(|folder| folder.join("logs"));
        let logs = logs.map_or_else(String::new, |folder| {
            format!("Logs are saved in {}.", folder.display())
        });
        let logs = note(&logs);
        logs.set_selectable(true);
        logs.set_can_focus(false);
        for text in [&self.example, &logs] {
            text.set_wrap_mode(pango::WrapMode::WordChar);
        }
        self.window.add(
            "Session logs",
            "text-x-generic-symbolic",
            &[
                group(
                    "Files",
                    &[self.file_name.upcast_ref(), self.timestamps.upcast_ref()],
                ),
                self.example.clone().upcast(),
                privacy.upcast(),
                logs.upcast(),
            ],
        );
    }

    /// Returns the switch for the daily check.
    #[cfg(feature = "update-check")]
    fn add_updates(&self, safe: &Rc<Safe>, look: Option<bool>) -> adw::SwitchRow {
        let look = switch_row(
            "Look for new versions once a day",
            "Asks GitHub, which sees your IP address but not your version. Nothing is installed.",
            look == Some(true),
        );
        let now = crate::updates::check_now(safe);
        self.window.add(
            "Updates",
            "software-update-available-symbolic",
            &[group(
                "New versions",
                &[look.upcast_ref(), now.upcast_ref()],
            )],
        );
        look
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
            // The other fields only offer values that are fine.
            self.read().problem()
        };
        if problem.is_some() {
            self.file_name.add_css_class("error");
        } else {
            self.file_name.remove_css_class("error");
        }
        self.window.set_problem(problem.map(|problem| Problem {
            text: format!("This cannot be saved: {problem}."),
            category: LOGS,
            widget: self.file_name.clone().upcast(),
        }));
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
        new.terminal.scrollback_lines = self.scrollback.value().max(0.0) as u32;
        new.terminal.confirm_paste = self.confirm_paste.is_active();
        new.log.file_name = self.file_name.text().trim().to_owned();
        new.log.timestamps = self.timestamps.is_active();
        new
    }
}
