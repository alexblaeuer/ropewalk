//! Questions to the user. Closing a dialog in any other way means "cancel".

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{glib, pango};
use ropewalk_core::broadcast::{Lines, Message, button_text, paste_question};
use ropewalk_core::session::{HostKeyChoice, HostKeyProblem, HostKeyPrompt, Prompt, SecretKind};
use secrecy::SecretString;

pub const CANCEL: &str = "cancel";
pub const CONTINUE: &str = "continue";

/// Something that is shown to the user and closes with an answer.
pub trait Ask {
    fn dialog(&self) -> adw::Dialog;
    /// Called once. Closing in any other way means `CANCEL`.
    fn on_answer(&self, callback: impl FnOnce(&str) + 'static);
}

impl Ask for adw::AlertDialog {
    fn dialog(&self) -> adw::Dialog {
        self.clone().upcast()
    }

    fn on_answer(&self, callback: impl FnOnce(&str) + 'static) {
        answer(self, callback);
    }
}

/// Shows one dialog after the other. Otherwise the question of one session
/// could appear while a password for another one is being typed.
pub struct Queue {
    window: glib::WeakRef<adw::ApplicationWindow>,
    showing: RefCell<Option<adw::Dialog>>,
    waiting: RefCell<VecDeque<adw::Dialog>>,
    /// What had the keyboard before.
    focus: RefCell<Option<gtk::Widget>>,
    /// What had the keyboard last, apart from dialogs and the menu bar. A
    /// dialog that is opened from a menu gives it back to this.
    before_menu: glib::WeakRef<gtk::Widget>,
    /// Called when no dialog is left, with what had the keyboard before.
    empty: Box<dyn Fn(Option<gtk::Widget>)>,
}

/// Also true for the menus that hang from it.
fn is_in_menu_bar(widget: &gtk::Widget) -> bool {
    let bar = gtk::PopoverMenuBar::static_type();
    widget.is::<gtk::PopoverMenuBar>() || widget.ancestor(bar).is_some()
}

impl Queue {
    pub fn new(
        window: &adw::ApplicationWindow,
        empty: impl Fn(Option<gtk::Widget>) + 'static,
    ) -> Rc<Self> {
        let queue = Rc::new(Self {
            window: window.downgrade(),
            showing: RefCell::default(),
            waiting: RefCell::default(),
            focus: RefCell::default(),
            before_menu: glib::WeakRef::new(),
            empty: Box::new(empty),
        });
        let weak = Rc::downgrade(&queue);
        window.connect_focus_widget_notify(move |window| {
            if let (Some(queue), Some(focus)) =
                (weak.upgrade(), gtk::prelude::GtkWindowExt::focus(window))
                && !queue.is_busy()
                && !is_in_menu_bar(&focus)
            {
                queue.before_menu.set(Some(&focus));
            }
        });
        queue
    }

    /// For dialogs of the system.
    pub fn window(&self) -> Option<adw::ApplicationWindow> {
        self.window.upgrade()
    }

    pub fn is_busy(&self) -> bool {
        self.showing.borrow().is_some()
    }

    pub fn show(self: &Rc<Self>, dialog: impl IsA<adw::Dialog>) {
        let dialog = dialog.upcast();
        if self.is_busy() {
            self.waiting.borrow_mut().push_back(dialog);
            return;
        }
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.showing.replace(Some(dialog.clone()));
        if self.focus.borrow().is_none() {
            let mut focus = gtk::prelude::GtkWindowExt::focus(&window);
            if focus.as_ref().is_some_and(is_in_menu_bar) {
                focus = self.before_menu.upgrade().or(focus);
            }
            self.focus.replace(focus);
        }
        let queue = Rc::downgrade(self);
        dialog.connect_closed(move |_| {
            let Some(queue) = queue.upgrade() else { return };
            queue.showing.take();
            let next = queue.waiting.borrow_mut().pop_front();
            match next {
                Some(next) => queue.show(next),
                None => (queue.empty)(queue.focus.take()),
            }
        });
        dialog.present(Some(&window));
    }

    /// Shows a dialog on top of the current one, which needs its answer.
    pub fn show_over(self: &Rc<Self>, dialog: impl IsA<adw::Dialog>) {
        if !self.is_busy() {
            self.show(dialog);
        } else if let Some(window) = self.window.upgrade() {
            dialog.present(Some(&window));
        }
    }

    /// Shows a waiting dialog now, on top of the current one.
    pub fn raise(self: &Rc<Self>, dialog: &impl IsA<adw::Dialog>) {
        let dialog = dialog.upcast_ref();
        let mut waiting = self.waiting.borrow_mut();
        let before = waiting.len();
        waiting.retain(|other| other != dialog);
        let was_waiting = waiting.len() < before;
        drop(waiting);
        if was_waiting {
            self.show_over(dialog.clone());
        }
    }

    /// Closes a dialog, or forgets it if its turn has not come.
    pub fn dismiss(&self, dialog: &impl IsA<adw::Dialog>) {
        let dialog = dialog.upcast_ref();
        self.waiting.borrow_mut().retain(|other| other != dialog);
        // Not only the current one: there may be others on top of it.
        if dialog.is_mapped() {
            dialog.force_close();
        }
    }
}

/// The sessions that would end, and what that means.
fn what_ends(names: &[String]) -> String {
    const SHOWN: usize = 8;
    let mut text = names
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if names.len() > SHOWN {
        text += &format!("\nand {} more", names.len() - SHOWN);
    }
    text + "\n\nPrograms that are running there may be stopped."
}

/// Asks before connected sessions are closed and opened again.
pub fn reconnect_sessions(
    names: &[String],
    confirmed: impl FnOnce() + 'static,
) -> adw::AlertDialog {
    let heading = match names.len() {
        1 => "Reconnect this session?".to_owned(),
        count => format!("Reconnect {count} connected sessions?"),
    };
    let dialog = confirm(&heading, &what_ends(names), "Reconnect", confirmed);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Destructive);
    dialog
}

/// Asks before connected sessions are closed. `answered` always gets called.
pub fn close_sessions(names: &[String], answered: impl FnOnce(bool) + 'static) -> adw::AlertDialog {
    let heading = match names.len() {
        1 => "Close this session?".to_owned(),
        count => format!("Close {count} sessions?"),
    };
    let dialog = adw::AlertDialog::new(Some(&heading), Some(&what_ends(names)));
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Close")]);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some(CONTINUE));
    dialog.set_close_response(CANCEL);
    answer(&dialog, move |response| answered(response == CONTINUE));
    dialog
}

/// Asks before folders are deleted that are not empty.
pub fn delete(heading: &str, body: &str, confirmed: impl FnOnce() + 'static) -> adw::AlertDialog {
    let dialog = confirm(heading, body, "Delete", confirmed);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Destructive);
    dialog
}

/// Asks before many sessions are opened.
pub fn open_many(count: usize, confirmed: impl FnOnce() + 'static) -> adw::AlertDialog {
    let heading = format!("Open {count} sessions?");
    let body = "Each one opens in its own tab and connects when you first look at it.";
    confirm(&heading, body, "Open", confirmed)
}

/// Says that a change was taken back. `reload` reads the file again.
pub fn not_saved(error: &str, reload: impl FnOnce() + 'static) -> adw::AlertDialog {
    let body = format!(
        "{error}\n\nYour last change was taken back. You can load the file again to continue with \
         what it contains now."
    );
    confirm("The change was not saved", &body, "Load again", reload)
}

/// Says what went wrong.
pub fn problem(heading: &str, body: &str) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[(CANCEL, "Close")]);
    dialog.set_close_response(CANCEL);
    dialog
}

pub fn confirm(
    heading: &str,
    body: &str,
    button: &str,
    confirmed: impl FnOnce() + 'static,
) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, button)]);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some(CONTINUE));
    dialog.set_close_response(CANCEL);
    answer(&dialog, move |response| {
        if response == CONTINUE {
            confirmed();
        }
    });
    dialog
}

/// Asks for the name of a tab. An empty one brings the automatic name back.
pub fn rename_tab(current: &str, renamed: impl FnOnce(&str) + 'static) -> adw::AlertDialog {
    let form = Form::new(
        "Rename tab",
        "Leave the field empty to show the name of the session.",
        None,
        "Rename",
    );
    let entry = form.add("Name", true);
    entry.set_text(current);
    entry.select_region(0, -1);
    answer(&form.dialog, move |response| {
        if response == CONTINUE {
            renamed(entry.text().trim());
        }
    });
    form.dialog
}

/// Builds the dialog for a prompt. It answers by itself when closed.
pub fn for_prompt(prompt: Prompt) -> adw::AlertDialog {
    let hop = match &prompt {
        Prompt::HostKey(details, _) => details.hop.clone(),
        Prompt::Secret { hop, .. } | Prompt::Login { hop, .. } | Prompt::Questions { hop, .. } => {
            hop.clone()
        }
        Prompt::Credential { .. } => None,
    };
    let dialog = question(prompt);
    // First of all, who is asking.
    if let Some(hop) = hop {
        dialog.set_body(&format!("{hop}\n\n{}", dialog.body()));
    }
    dialog
}

fn question(prompt: Prompt) -> adw::AlertDialog {
    match prompt {
        // Answered by the vault, which has its own dialog. Not answering ends
        // the session.
        Prompt::Credential { .. } => problem("Login", "The saved login cannot be used."),
        Prompt::HostKey(details, reply) => {
            let dialog = host_key(&details);
            answer(&dialog, move |response| match response {
                "save" => reply.send(HostKeyChoice::AcceptAndSave),
                "once" => reply.send(HostKeyChoice::AcceptOnce),
                _ => reply.send(HostKeyChoice::Cancel),
            });
            dialog
        }
        Prompt::Secret {
            kind, note, reply, ..
        } => {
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
        Prompt::Login {
            address,
            note,
            reply,
            ..
        } => {
            let body = format!("Log in to {address}");
            let form = Form::new("Login", &body, note.as_deref(), "Log in");
            let user = form.add("User name", true);
            let password = form.add("Password", false);
            answer(&form.dialog, move |response| {
                let secret = take_text(&password);
                if response == CONTINUE {
                    reply.send((user.text().trim().to_owned(), secret));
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
            ..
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

/// Asks before several lines are pasted. `confirmed` gets the text as it was
/// shown last.
pub fn paste(text: &str, confirmed: impl FnOnce(&str) + 'static) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(None, Some("The server may run each line at once."));
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Paste")]);
    dialog.set_default_response(Some(CONTINUE));
    dialog.set_close_response(CANCEL);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    let buffer = edit_text(&dialog, "Text to paste", text, |dialog, text| {
        dialog.set_heading(Some(&paste_question(text)));
        dialog.set_response_enabled(CONTINUE, !text.is_empty());
    });
    answer(&dialog, move |response| {
        if response == CONTINUE {
            confirmed(&all_text(&buffer));
        }
    });
    dialog
}

/// Asks before something is sent to many sessions, and shows both. `confirmed`
/// gets what was shown last.
pub fn send(
    names: &[&str],
    message: Message,
    confirmed: impl FnOnce(Message) + 'static,
) -> adw::AlertDialog {
    let count = names.len();
    let what = match message {
        Message::Lines(_) => "These sessions run each line at once",
        Message::Space => "These sessions get a space without Enter",
    };
    let dialog = adw::AlertDialog::new(None, Some(&format!("{what}:\n{}", names.join(", "))));
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Send")]);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    // Holding Ctrl+Enter a little too long must not send.
    dialog.set_default_response(Some(CANCEL));
    dialog.set_close_response(CANCEL);
    let heading = move |lines: &Lines| format!("{}?", button_text(lines, count));
    let buffer = match &message {
        Message::Lines(lines) if !lines.text().is_empty() => Some(edit_text(
            &dialog,
            "Lines to send",
            lines.text(),
            move |dialog, text| dialog.set_heading(Some(&heading(&Lines::new(text)))),
        )),
        Message::Lines(lines) => {
            dialog.set_heading(Some(&heading(lines)));
            None
        }
        Message::Space => {
            dialog.set_heading(Some(&format!("Send a space to {count} sessions?")));
            None
        }
    };
    answer(&dialog, move |response| {
        if response == CONTINUE {
            confirmed(match buffer {
                Some(buffer) => Message::Lines(Lines::new(&all_text(&buffer))),
                None => message,
            });
        }
    });
    dialog
}

fn all_text(buffer: &gtk::TextBuffer) -> glib::GString {
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, false)
}

/// Adds a box with text that can be changed. `changed` is called at once and
/// after each change. The text can contain secrets.
fn edit_text(
    dialog: &adw::AlertDialog,
    label: &str,
    text: &str,
    changed: impl Fn(&adw::AlertDialog, &str) + 'static,
) -> gtk::TextBuffer {
    let view = gtk::TextView::builder()
        .monospace(true)
        .accepts_tab(false)
        .input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::PRIVATE)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .build();
    view.update_property(&[gtk::accessible::Property::Label(label)]);
    let buffer = view.buffer();
    buffer.set_enable_undo(false);
    buffer.set_text(text);
    buffer.place_cursor(&buffer.start_iter());
    changed(dialog, text);
    let weak = dialog.downgrade();
    buffer.connect_changed(move |buffer| {
        if let Some(dialog) = weak.upgrade() {
            changed(&dialog, &all_text(buffer));
        }
    });
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&view)
        .min_content_height(120)
        .max_content_height(320)
        .propagate_natural_height(true)
        .width_request(480)
        .has_frame(true)
        .build();
    dialog.set_extra_child(Some(&scrolled));
    // Enter answers the question, unless the user goes to the text.
    dialog.set_focus(dialog.default_widget().as_ref());
    buffer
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

/// A dialog with labeled text fields.
pub struct Form {
    pub dialog: adw::AlertDialog,
    fields: gtk::Box,
}

impl Form {
    pub fn new(heading: &str, body: &str, note: Option<&str>, button: &str) -> Self {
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

    pub fn add(&self, label: &str, visible: bool) -> gtk::Editable {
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

pub fn secret_text(entry: &gtk::Editable) -> SecretString {
    SecretString::from(entry.text().as_str())
}

pub fn take_text(entry: &gtk::Editable) -> SecretString {
    let secret = secret_text(entry);
    entry.set_text("");
    secret
}

/// Says why the main button is grayed out.
pub fn explain_button(dialog: &adw::AlertDialog, reason: Option<&str>) {
    if let Some(button) = dialog.default_widget() {
        button.set_tooltip_text(reason);
    }
}

pub fn answer(dialog: &adw::AlertDialog, callback: impl FnOnce(&str) + 'static) {
    let callback = RefCell::new(Some(callback));
    dialog.connect_response(None, move |_, response| {
        if let Some(callback) = callback.take() {
            callback(response);
        }
    });
}
