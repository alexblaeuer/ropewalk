//! Questions to the user. Closing a dialog in any other way means "cancel".

use std::cell::RefCell;

use adw::prelude::*;
use gtk::pango;
use ropewalk_core::session::{HostKeyChoice, HostKeyProblem, HostKeyPrompt, Prompt, SecretKind};
use secrecy::SecretString;

const CANCEL: &str = "cancel";
const CONTINUE: &str = "continue";

/// Builds the dialog for a prompt. It answers by itself when closed.
pub fn for_prompt(prompt: Prompt) -> adw::AlertDialog {
    match prompt {
        Prompt::HostKey(details, reply) => {
            let dialog = host_key(&details);
            answer(&dialog, move |response| match response {
                "save" => reply.send(HostKeyChoice::AcceptAndSave),
                "once" => reply.send(HostKeyChoice::AcceptOnce),
                _ => reply.send(HostKeyChoice::Cancel),
            });
            dialog
        }
        Prompt::Secret { kind, note, reply } => {
            let (heading, body, label, button) = match kind {
                SecretKind::Password { target } => (
                    "Password",
                    format!("Log in as {target}"),
                    "Password",
                    "Log in",
                ),
                SecretKind::Passphrase { key_file } => (
                    "Key passphrase",
                    format!("The key {} is protected.", key_file.display()),
                    "Passphrase",
                    "Unlock",
                ),
            };
            let form = Form::new(heading, &body, note.as_deref(), button);
            let entry = form.add(label, false);
            answer(&form.dialog, move |response| {
                let secret = take_text(&entry);
                if response == CONTINUE {
                    reply.send(secret);
                }
            });
            form.dialog
        }
        Prompt::Questions {
            target,
            title,
            instructions,
            questions,
            note,
            reply,
        } => {
            let mut body = format!("{target} asks:");
            for text in [&title, &instructions] {
                if !text.trim().is_empty() {
                    body.push('\n');
                    body.push_str(text.trim());
                }
            }
            let form = Form::new("Login", &body, note.as_deref(), "Continue");
            let entries: Vec<_> = questions
                .iter()
                .map(|q| form.add(q.text.trim(), q.visible))
                .collect();
            answer(&form.dialog, move |response| {
                let answers = entries.iter().map(take_text).collect();
                if response == CONTINUE {
                    reply.send(answers);
                }
            });
            form.dialog
        }
    }
}

/// Asks before several lines are pasted, and shows them.
pub fn paste(text: &str, confirmed: impl FnOnce() + 'static) -> adw::AlertDialog {
    let lines = text.trim_end_matches(['\n', '\r']).lines().count();
    let heading = if lines == 1 {
        "Paste text with a line break?".to_owned()
    } else {
        format!("Paste {lines} lines?")
    };
    let dialog = adw::AlertDialog::new(
        Some(&heading),
        Some("The server may run each line at once."),
    );
    let view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .build();
    view.buffer().set_text(text);
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&view)
        .min_content_height(120)
        .max_content_height(320)
        .propagate_natural_height(true)
        .width_request(480)
        .has_frame(true)
        .build();
    dialog.set_extra_child(Some(&scrolled));
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Paste")]);
    dialog.set_default_response(Some(CONTINUE));
    dialog.set_close_response(CANCEL);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    answer(&dialog, move |response| {
        if response == CONTINUE {
            confirmed();
        }
    });
    dialog
}

fn host_key(prompt: &HostKeyPrompt) -> adw::AlertDialog {
    let (heading, body, changed) = match &prompt.problem {
        HostKeyProblem::Unknown => (
            "Unknown host",
            "This server is not in your list of known hosts. Compare the fingerprint with one from \
             a source you trust."
                .to_owned(),
            false,
        ),
        HostKeyProblem::OtherTypeOnly { known_types } => (
            "New key type for a known host",
            format!(
                "You know this server with a key of type {}, but it now presents a key of another \
                 type. The server may have been set up differently, or someone else is answering. \
                 Compare the fingerprint first.",
                known_types.join(", ")
            ),
            true,
        ),
        HostKeyProblem::Changed { file, lines } => {
            let lines: Vec<_> = lines.iter().map(ToString::to_string).collect();
            let word = if lines.len() == 1 { "line" } else { "lines" };
            (
                "The host key has changed",
                format!(
                    "This is not the key saved in {}, {word} {}. That is normal after a server was \
                     reinstalled. It also happens when someone intercepts the connection and wants \
                     your password. Compare the fingerprint before you trust the new key.",
                    file.display(),
                    lines.join(", ")
                ),
                true,
            )
        }
    };
    let dialog = adw::AlertDialog::new(Some(heading), Some(&body));

    let grid = gtk::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .build();
    let rows = [
        ("Host", &prompt.address),
        ("Key type", &prompt.key_type),
        ("Fingerprint", &prompt.fingerprint),
    ];
    for (row, (name, value)) in (0..).zip(rows) {
        let name = gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .yalign(0.0)
            .css_classes(["secondary"])
            .build();
        let value = gtk::Label::builder()
            .label(value)
            .xalign(0.0)
            .selectable(true)
            .can_focus(false)
            .wrap(true)
            .wrap_mode(pango::WrapMode::Char)
            .css_classes(["monospace"])
            .build();
        grid.attach(&name, 0, row, 1, 1);
        grid.attach(&value, 1, row, 1, 1);
    }
    dialog.set_extra_child(Some(&grid));

    let is_replacement = matches!(prompt.problem, HostKeyProblem::Changed { .. });
    dialog.add_responses(&[
        (CANCEL, "Cancel"),
        ("once", "Accept once"),
        (
            "save",
            if is_replacement {
                "Trust new key"
            } else {
                "Accept and save"
            },
        ),
    ]);
    if changed {
        dialog.set_response_appearance("save", adw::ResponseAppearance::Destructive);
    }
    dialog.set_default_response(Some(CANCEL));
    dialog.set_close_response(CANCEL);
    dialog
}

/// A dialog with labelled text fields.
struct Form {
    dialog: adw::AlertDialog,
    fields: gtk::Box,
}

impl Form {
    fn new(heading: &str, body: &str, note: Option<&str>, button: &str) -> Self {
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        let fields = gtk::Box::new(gtk::Orientation::Vertical, 6);
        if let Some(note) = note {
            let note = gtk::Label::builder()
                .label(note)
                .wrap(true)
                .css_classes(["error"])
                .build();
            fields.append(&note);
        }
        dialog.set_extra_child(Some(&fields));
        dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, button)]);
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(CONTINUE));
        dialog.set_close_response(CANCEL);
        Self { dialog, fields }
    }

    fn add(&self, label: &str, visible: bool) -> gtk::Editable {
        let entry: gtk::Editable = if visible {
            gtk::Entry::builder()
                .activates_default(true)
                .build()
                .upcast()
        } else {
            gtk::PasswordEntry::builder()
                .activates_default(true)
                .show_peek_icon(true)
                .build()
                .upcast()
        };
        let text = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .wrap(true)
            .mnemonic_widget(&entry)
            .build();
        self.fields.append(&text);
        self.fields.append(&entry);
        if self.dialog.focus().is_none() {
            self.dialog.set_focus(Some(&entry));
        }
        entry
    }
}

fn take_text(entry: &gtk::Editable) -> SecretString {
    let secret = SecretString::from(entry.text().as_str());
    entry.set_text("");
    secret
}

fn answer(dialog: &adw::AlertDialog, callback: impl FnOnce(&str) + 'static) {
    let callback = RefCell::new(Some(callback));
    dialog.connect_response(None, move |_, response| {
        if let Some(callback) = callback.take() {
            callback(response);
        }
    });
}
