//! The dialogs for the credentials in the vault.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};
use ropewalk_core::tree::Id;
use ropewalk_core::vault::{Credential, Secret, Status, VaultError};
use secrecy::{ExposeSecret, SecretString};

use crate::dialogs::{self, CANCEL, CONTINUE, Form};
use crate::edit_dialog::{drop_down, entry, grid_row, note};
use crate::safe::Safe;
use crate::words;

/// Minutes to choose from. 0 means never.
const LOCK_AFTER: [u32; 5] = [5, 15, 30, 60, 0];

// List

struct Manager {
    safe: Rc<Safe>,
    list: gtk::ListBox,
    ids: RefCell<Vec<Id>>,
    empty: gtk::Label,
    edit: gtk::Button,
    delete: gtk::Button,
}

/// Shows all credentials. The vault must be open.
pub async fn manage(safe: &Rc<Safe>) {
    let dialog = adw::AlertDialog::new(
        Some("Credentials"),
        Some(
            "Folders and connections can use these to log in. A change applies at the next connect.",
        ),
    );
    dialog.add_responses(&[(CANCEL, "Close")]);
    dialog.set_close_response(CANCEL);
    let button = |label: &str| gtk::Button::builder().label(label).build();
    let new = button("New…");
    let password = button("Change master password…");
    let manager = Rc::new(Manager {
        safe: safe.clone(),
        list: gtk::ListBox::builder().css_classes(["credentials"]).build(),
        ids: RefCell::default(),
        empty: note("No credentials yet."),
        edit: button("Edit…"),
        delete: button("Delete…"),
    });
    manager
        .list
        .update_property(&[gtk::accessible::Property::Label("Credentials")]);
    manager.empty.set_margin_top(24);
    manager.empty.set_margin_bottom(24);
    manager.empty.set_xalign(0.5);
    manager.list.set_placeholder(Some(&manager.empty));
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&manager.list)
        .min_content_height(180)
        .max_content_height(180)
        .has_frame(true)
        .build();
    let buttons = gtk::Box::builder().spacing(6).build();
    for button in [&new, &manager.edit, &manager.delete] {
        buttons.append(button);
    }
    let after = lock_after_list(safe);
    let label = gtk::Label::builder()
        .label("Lock after")
        .mnemonic_widget(&after)
        .build();
    let lock = gtk::Box::builder().spacing(8).margin_top(8).build();
    lock.append(&label);
    lock.append(&after);
    password.set_halign(gtk::Align::End);
    password.set_hexpand(true);
    lock.append(&password);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .width_request(440)
        .build();
    content.append(&scrolled);
    content.append(&buttons);
    content.append(&lock);
    dialog.set_extra_child(Some(&content));

    manager.refresh();
    let weak = Rc::downgrade(&manager);
    safe.on_change(move || {
        let manager = weak.upgrade();
        if let Some(manager) = &manager {
            manager.refresh();
        }
        manager.is_some()
    });
    let weak = Rc::downgrade(&manager);
    manager.list.connect_row_selected(move |_, _| {
        if let Some(manager) = weak.upgrade() {
            manager.enable();
        }
    });
    manager.list.set_activate_on_single_click(false);
    let weak = Rc::downgrade(&manager);
    manager.list.connect_row_activated(move |_, _| {
        if let Some(manager) = weak.upgrade() {
            manager.edit_selected();
        }
    });
    let connect = |button: &gtk::Button, run: fn(&Rc<Manager>)| {
        let weak = Rc::downgrade(&manager);
        button.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                run(&manager);
            }
        });
    };
    connect(&new, |manager| manager.create());
    connect(&manager.edit, |manager| manager.edit_selected());
    connect(&manager.delete, |manager| manager.delete_selected());
    connect(&password, |manager| {
        let safe = manager.safe.clone();
        glib::spawn_future_local(async move { change_password(&safe).await });
    });
    let id = manager.ids.borrow().first().copied();
    manager.select(id);
    let row = manager.list.selected_row().and_upcast::<gtk::Widget>();
    let first = row.as_ref().unwrap_or(new.upcast_ref());
    dialog.set_focus(Some(first));
    // Keeps the manager until the dialog is closed.
    safe.ask_while_open(dialog, false).await;
}

fn lock_after_list(safe: &Rc<Safe>) -> gtk::DropDown {
    let now = safe.lock_after();
    let mut choices = LOCK_AFTER.to_vec();
    if !choices.contains(&now) {
        choices.insert(0, now);
    }
    let texts: Vec<_> = choices
        .iter()
        .map(|minutes| match minutes {
            0 => "never".to_owned(),
            minutes => words::count(*minutes as usize, "minute"),
        })
        .collect();
    let list = drop_down(&texts.iter().map(String::as_str).collect::<Vec<_>>());
    list.set_tooltip_text(Some("Time without activity in Ropewalk"));
    let at = choices.iter().position(|minutes| *minutes == now);
    list.set_selected(at.unwrap_or(0) as u32);
    let weak = Rc::downgrade(safe);
    list.connect_selected_notify(move |list| {
        let chosen = choices.get(list.selected() as usize);
        if let (Some(safe), Some(minutes)) = (weak.upgrade(), chosen) {
            safe.set_lock_after(*minutes);
        }
    });
    list
}

impl Manager {
    fn selected(&self) -> Option<Id> {
        let row = self.list.selected_row()?;
        self.ids.borrow().get(row.index() as usize).copied()
    }

    fn enable(&self) {
        let selected = self.list.selected_row().is_some();
        self.edit.set_sensitive(selected);
        self.delete.set_sensitive(selected);
    }

    fn refresh(&self) {
        let selected = self.selected();
        // The dialog is closed when the vault is locked.
        let list = self.safe.vault.list().unwrap_or_default();
        // Not `remove_all`, which also removes the text for an empty list.
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        self.ids.replace(list.iter().map(|(id, _)| *id).collect());
        for (_, credential) in &list {
            let kind = match &credential.secret {
                Secret::Password(_) => "password".to_owned(),
                Secret::KeyFile { path, .. } => format!("key file {path}"),
            };
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .build();
            for (text, class) in [
                (credential.name.clone(), "title"),
                (format!("{}, {kind}", credential.user), "secondary"),
            ] {
                let label = gtk::Label::builder()
                    .label(text)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::Middle)
                    .css_classes([class])
                    .build();
                row.append(&label);
            }
            self.list.append(&row);
        }
        self.select(selected);
    }

    fn select(&self, id: Option<Id>) {
        let at = self
            .ids
            .borrow()
            .iter()
            .position(|other| Some(*other) == id);
        let row = at.and_then(|at| self.list.row_at_index(at as i32));
        self.list.select_row(row.as_ref());
        self.enable();
    }

    fn create(self: &Rc<Self>) {
        let manager = self.clone();
        glib::spawn_future_local(async move {
            if let Some(id) = edit(&manager.safe, None).await {
                manager.select(Some(id));
            }
        });
    }

    fn edit_selected(self: &Rc<Self>) {
        let Some(id) = self.selected() else { return };
        let safe = self.safe.clone();
        glib::spawn_future_local(async move { edit(&safe, Some(id)).await });
    }

    fn delete_selected(self: &Rc<Self>) {
        let Some(id) = self.selected() else { return };
        let safe = self.safe.clone();
        glib::spawn_future_local(async move { delete(&safe, id).await });
    }
}

/// Shows where a credential is used, and asks before deleting it.
async fn delete(safe: &Rc<Safe>, id: Id) {
    let Ok(credential) = safe.vault.get(id) else {
        return;
    };
    let library = &safe.library;
    if let Some(problem) = library.uses_problem() {
        safe.problem(&format!(
            "{problem}\n\nWithout this file, it is not known where this credential is used, \
             so it cannot be deleted now."
        ));
        return;
    }
    let tree = library.tree();
    let uses = tree.uses_of_credential(id);
    let templates = library.templates_where(|template| template.uses_credential(id));
    let servers = library.servers_where(|settings| settings.uses_credential(id));
    let mut body = String::new();
    if !uses.is_empty() || !templates.is_empty() || !servers.is_empty() {
        body += "It is used by:\n";
        body += &words::uses(&tree, &uses, &templates, &servers);
        body += "\nThese will ask for the login at each connect, and so will everything that \
                 inherits from them.\n";
    }
    body += "You cannot undo this.";
    let heading = format!("Delete the credential “{}”?", credential.name);
    let dialog = dialogs::delete(&heading, &body, || {});
    dialog.set_default_response(Some(CANCEL));
    if safe.ask_while_open(dialog, true).await != CONTINUE {
        return;
    }
    // The connections first: if they cannot be saved, nothing is lost.
    if !library.forget_credential(id).await {
        return;
    }
    match safe.vault.remove(id).await {
        Ok(()) => safe.say("Deleted the credential."),
        Err(error) => safe.problem(&error.to_string()),
    }
    safe.changed();
}

async fn change_password(safe: &Rc<Safe>) {
    let mut note: Option<String> = None;
    loop {
        let form = Form::new(
            "Change the master password",
            "It cannot be recovered: if you forget it, the saved credentials are lost.",
            note.as_deref(),
            "Change",
        );
        let current = form.add("Current master password", false);
        let new = form.add("New master password", false);
        let repeated = form.add("Repeat the new master password", false);
        let answer = safe.ask_while_open(form.dialog, true).await;
        let [current, new, repeated] =
            [current, new, repeated].map(|entry| dialogs::take_text(&entry));
        if answer != CONTINUE {
            return;
        }
        if new.expose_secret() != repeated.expose_secret() {
            note = Some("The two entries for the new password are not the same.".into());
            continue;
        }
        let changed = safe.vault.change_password(current, new).await;
        // The copy from before the last import may be gone now.
        safe.library.look_for_import().await;
        note = match changed {
            Ok(()) => {
                safe.changed();
                safe.say("The master password was changed.");
                return;
            }
            Err(error @ (VaultError::WrongPassword | VaultError::ShortPassword)) => {
                Some(error.to_string())
            }
            Err(error) => {
                safe.problem(&error.to_string());
                safe.changed();
                return;
            }
        };
    }
}

// One credential

struct Fields {
    dialog: adw::AlertDialog,
    old: Option<Arc<Credential>>,
    /// It belongs to one entry and has no name.
    is_own: bool,
    name: gtk::Entry,
    user: gtk::Entry,
    kind: gtk::DropDown,
    password: gtk::PasswordEntry,
    path: gtk::Entry,
    passphrase: gtk::PasswordEntry,
    error: gtk::Label,
    /// Something was typed, so that mistakes may be pointed out.
    touched: Cell<bool>,
}

/// Creates or edits a credential, on top of the dialog that needs it. Returns
/// its ID after saving.
pub async fn edit(safe: &Rc<Safe>, id: Option<Id>) -> Option<Id> {
    if !safe.open(true).await {
        return None;
    }
    let old = match id {
        Some(id) => Some(safe.vault.get(id).ok()?),
        None => None,
    };
    edit_with(safe, id, Fields::new(old, false)).await
}

/// The same for a login that belongs to one entry. The ID is a new one if
/// something was changed. One that is not in the vault is entered again.
pub async fn edit_own(safe: &Rc<Safe>, id: Option<Id>) -> Option<Id> {
    if !safe.open(true).await {
        return None;
    }
    let old = id.and_then(|id| safe.vault.get(id).ok());
    let id = edit_with(safe, id, Fields::new(old, true)).await?;
    safe.keep_login(id);
    Some(id)
}

async fn edit_with(safe: &Rc<Safe>, id: Option<Id>, fields: Rc<Fields>) -> Option<Id> {
    let answer = safe.ask_while_open(fields.dialog.clone(), true).await;
    let credential = fields.read();
    fields.password.set_text("");
    fields.passphrase.set_text("");
    if answer != CONTINUE || safe.vault.status() != Status::Open {
        return None;
    }
    let saved = match credential {
        Ok(credential) => safe.vault.save(id, credential).await,
        Err(error) => Err(error),
    };
    if let Err(error) = &saved {
        safe.problem(&error.to_string());
    }
    safe.changed();
    saved.ok()
}

impl Fields {
    fn new(old: Option<Arc<Credential>>, is_own: bool) -> Rc<Self> {
        let (heading, body) = match (is_own, &old) {
            (true, _) => ("Own login", Some(words::OWN_LOGIN)),
            (false, Some(_)) => ("Edit credential", None),
            (false, None) => ("New credential", None),
        };
        let dialog = adw::AlertDialog::new(Some(heading), body);
        dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Save")]);
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(CONTINUE));
        dialog.set_close_response(CANCEL);
        let secret_entry = |saved: bool| {
            let entry = gtk::PasswordEntry::builder()
                .activates_default(true)
                .show_peek_icon(true)
                .hexpand(true)
                .build();
            if saved {
                entry.set_placeholder_text(Some("Leave empty to keep the saved one"));
            }
            entry
        };
        let (mut name, mut user, mut path) = ("", "", "");
        let (mut has_password, mut has_passphrase, mut kind) = (false, false, 0);
        if let Some(old) = &old {
            (name, user) = (&old.name, &old.user);
            match &old.secret {
                Secret::Password(_) => has_password = true,
                Secret::KeyFile {
                    path: file,
                    passphrase,
                } => {
                    path = file;
                    has_passphrase = passphrase.is_some();
                    kind = 1;
                }
            }
        }
        let fields = Rc::new(Self {
            dialog,
            name: entry(name),
            user: entry(user),
            kind: drop_down(&["Password", "Key file"]),
            password: secret_entry(has_password),
            path: entry(path),
            passphrase: secret_entry(has_passphrase),
            error: note(""),
            touched: Cell::default(),
            is_own,
            old,
        });
        fields.kind.set_selected(kind);
        fields.arrange(has_passphrase);
        fields.follow_changes();
        fields.refresh();
        fields
    }

    fn arrange(self: &Rc<Self>, has_passphrase: bool) {
        self.path.set_placeholder_text(Some("Full path"));
        if !has_passphrase {
            self.passphrase
                .set_placeholder_text(Some("Leave empty if the key has none"));
        }
        self.error.set_css_classes(&["error"]);
        let choose = gtk::Button::with_label("Choose…");
        let weak = Rc::downgrade(self);
        choose.connect_clicked(move |_| {
            if let Some(fields) = weak.upgrade() {
                fields.choose_file();
            }
        });
        let file = gtk::Box::builder().spacing(6).build();
        file.append(&self.path);
        file.append(&choose);
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(8)
            .width_request(420)
            .build();
        let rows: [(&str, &gtk::Widget); 6] = [
            ("Name", self.name.upcast_ref()),
            ("User name", self.user.upcast_ref()),
            ("Log in with", self.kind.upcast_ref()),
            ("Password", self.password.upcast_ref()),
            ("Key file", file.upcast_ref()),
            ("Passphrase", self.passphrase.upcast_ref()),
        ];
        for (row, (text, widget)) in (0..).zip(rows) {
            grid_row(&grid, row, text, widget);
        }
        grid.attach(&self.error, 1, 6, 1, 1);
        // Which rows are visible follows the kind.
        for (widget, kind) in [
            (self.password.upcast_ref::<gtk::Widget>(), 0),
            (file.upcast_ref(), 1),
            (self.passphrase.upcast_ref(), 1),
        ] {
            self.kind
                .bind_property("selected", widget, "visible")
                .transform_to(move |_, selected: u32| Some(selected == kind))
                .sync_create()
                .build();
        }
        self.dialog.set_extra_child(Some(&grid));
        self.name.set_visible(!self.is_own);
        let first = if self.is_own { &self.user } else { &self.name };
        self.dialog.set_focus(Some(first));
    }

    fn follow_changes(self: &Rc<Self>) {
        let entries: [&gtk::Editable; 5] = [
            self.name.upcast_ref(),
            self.user.upcast_ref(),
            self.password.upcast_ref(),
            self.path.upcast_ref(),
            self.passphrase.upcast_ref(),
        ];
        for entry in entries {
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(fields) = weak.upgrade() {
                    fields.touched.set(true);
                    fields.refresh();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.kind.connect_selected_notify(move |_| {
            if let Some(fields) = weak.upgrade() {
                fields.refresh();
            }
        });
    }

    fn choose_file(self: &Rc<Self>) {
        let chooser = gtk::FileDialog::builder()
            .title("Choose a key file")
            .build();
        if let Some(folder) = std::env::home_dir().map(|home| home.join(".ssh"))
            && folder.is_dir()
        {
            chooser.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        let window = self.dialog.root().and_downcast::<gtk::Window>();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // An error means that nothing was chosen.
            let Ok(file) = chooser.open_future(window.as_ref()).await else {
                return;
            };
            if let (Some(fields), Some(path)) = (weak.upgrade(), file.path()) {
                fields.path.set_text(&path.to_string_lossy());
            }
        });
    }

    /// What was typed, together with saved secrets that were left as they are.
    fn read(&self) -> Result<Credential, VaultError> {
        self.read_with(|entry| dialogs::secret_text(entry.upcast_ref()))
    }

    /// The same without copying the secrets, for a check after each key.
    fn check(&self) -> Result<(), VaultError> {
        let stand_in = |entry: &gtk::PasswordEntry| {
            let text = entry.delegate().and_downcast::<gtk::Text>();
            let filled = text.is_some_and(|text| text.text_length() > 0);
            SecretString::from(if filled { "x" } else { "" })
        };
        self.read_with(stand_in).map(|_| ())
    }

    fn read_with(
        &self,
        text_of: impl Fn(&gtk::PasswordEntry) -> SecretString,
    ) -> Result<Credential, VaultError> {
        let old = self.old.as_ref().map(|old| &old.secret);
        let secret = if self.kind.selected() == 0 {
            let typed = text_of(&self.password);
            match old {
                Some(Secret::Password(saved)) if typed.expose_secret().is_empty() => {
                    Secret::Password(saved.clone())
                }
                _ => Secret::Password(typed),
            }
        } else {
            let mut path = self.path.text().trim().to_owned();
            if let (Some(rest), Some(home)) = (path.strip_prefix("~/"), std::env::home_dir()) {
                path = home.join(rest).to_string_lossy().into_owned();
            }
            let typed = text_of(&self.passphrase);
            let passphrase = match old {
                _ if !typed.expose_secret().is_empty() => Some(typed),
                // For another key, the old passphrase would be wrong.
                Some(Secret::KeyFile {
                    path: old,
                    passphrase,
                }) if *old == path => passphrase.clone(),
                _ => None,
            };
            Secret::KeyFile { path, passphrase }
        };
        let credential = Credential {
            name: self.name.text().trim().to_owned(),
            user: self.user.text().trim().to_owned(),
            secret,
            is_own: self.is_own,
        };
        credential.check()?;
        Ok(credential)
    }

    fn refresh(&self) {
        let result = self.check();
        self.dialog.set_response_enabled(CONTINUE, result.is_ok());
        let text = match result {
            Err(error) if self.touched.get() => error.to_string(),
            _ => String::new(),
        };
        self.error.set_visible(!text.is_empty());
        self.error.set_label(&text);
    }
}
