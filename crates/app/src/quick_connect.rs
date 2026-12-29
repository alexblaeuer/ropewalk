//! The dialog to connect to an address without saving anything.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use ropewalk_core::settings::Login;
use ropewalk_core::{AddressError, Target};

use crate::dialogs::{CANCEL, CONTINUE, answer, explain_button};
use crate::edit_dialog::{drop_down, entry, grid_row, note};
use crate::pane::Source;
use crate::pickers::CredentialPicker;
use crate::safe::Safe;

/// Places in the list of logins.
const AGENT: u32 = 1;
const CREDENTIAL: u32 = 2;

struct Fields {
    dialog: adw::AlertDialog,
    address: gtk::Entry,
    login: gtk::DropDown,
    credential: Rc<CredentialPicker>,
    /// Says which user name is used if it is not the one in the address.
    user_note: gtk::Label,
    error: gtk::Label,
}

/// `done` gets what to open.
pub fn new(safe: &Rc<Safe>, done: impl FnOnce(Source) + 'static) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(
        Some("Quick connect"),
        Some("Opens a session in a new tab. Nothing is saved."),
    );
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Connect")]);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some(CONTINUE));
    dialog.set_close_response(CANCEL);

    let fields = Rc::new_cyclic(|weak: &std::rc::Weak<Fields>| {
        let weak = weak.clone();
        Fields {
            dialog: dialog.clone(),
            address: entry(""),
            login: drop_down(&["Ask for the login", "SSH agent", "Saved credential"]),
            credential: CredentialPicker::new(safe, None, move || {
                if let Some(fields) = weak.upgrade() {
                    fields.refresh();
                }
            }),
            user_note: note(""),
            error: note(""),
        }
    });
    fields
        .address
        .set_placeholder_text(Some("user@host or user@host:port"));
    fields.error.set_css_classes(&["error"]);
    let grid = gtk::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .width_request(400)
        .build();
    let rows: [(&str, gtk::Widget); 5] = [
        ("Address", fields.address.clone().upcast()),
        ("Login", fields.login.clone().upcast()),
        ("Credential", fields.credential.root.clone().upcast()),
        ("", fields.user_note.clone().upcast()),
        ("", fields.error.clone().upcast()),
    ];
    for (row, (text, widget)) in (0..).zip(rows) {
        grid_row(&grid, row, text, &widget);
    }
    dialog.set_extra_child(Some(&grid));
    dialog.set_focus(Some(&fields.address));

    let weak = Rc::downgrade(&fields);
    fields.address.connect_changed(move |_| {
        if let Some(fields) = weak.upgrade() {
            fields.refresh();
        }
    });
    let weak = Rc::downgrade(&fields);
    fields.login.connect_selected_notify(move |_| {
        let weak = weak.clone();
        glib::idle_add_local_once(move || {
            if let Some(fields) = weak.upgrade() {
                fields.refresh();
            }
        });
    });
    fields.refresh();
    answer(&dialog, move |response| {
        if response == CONTINUE
            && let Ok(Some(source)) = fields.read()
        {
            done(source);
        }
    });
    dialog
}

impl Fields {
    /// `None` if something is not filled in yet.
    fn read(&self) -> Result<Option<Source>, AddressError> {
        let text = self.address.text();
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let mut target = Target::with_optional_user(text)?;
        let login = match self.login.selected() {
            AGENT => Login::Agent {
                user: target.user.clone().ok_or(AddressError::MissingUser)?,
                key: None,
            },
            CREDENTIAL => {
                // It can only be chosen while the vault is open.
                let Some((id, credential)) =
                    self.credential.chosen().zip(self.credential.credential())
                else {
                    return Ok(None);
                };
                target.user = Some(credential.user.clone());
                Login::Credential { id }
            }
            _ => Login::Ask {
                user: target.user.clone(),
            },
        };
        Ok(Some(Source::Address {
            target,
            login,
            key_file: None,
        }))
    }

    fn refresh(&self) {
        let with_credential = self.login.selected() == CREDENTIAL;
        self.credential.root.set_visible(with_credential);
        let credential = self.credential.credential().filter(|_| with_credential);
        self.user_note.set_visible(credential.is_some());
        if let Some(credential) = credential {
            self.user_note.set_label(&format!(
                "Logs in as {}, the user name of the credential.",
                credential.user
            ));
        }
        let result = self.read();
        self.dialog
            .set_response_enabled(CONTINUE, matches!(result, Ok(Some(_))));
        let missing = match &result {
            Ok(None) if !self.address.text().trim().is_empty() => Some("Choose a credential first"),
            Ok(None) | Err(AddressError::MissingHost) => Some("Enter an address first"),
            _ => None,
        };
        explain_button(&self.dialog, missing);
        let text = match result {
            // Not a mistake, only not filled in yet.
            Ok(_) | Err(AddressError::MissingHost) => String::new(),
            Err(error) => error.to_string(),
        };
        self.error.set_visible(!text.is_empty());
        self.error.set_label(&text);
    }
}
