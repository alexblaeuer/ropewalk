//! The dialogs for the credentials in the vault.

use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};
use ropewalk_core::tree::Id;
use ropewalk_core::vault::{Credential, Secret, Status, VaultError};
use secrecy::{ExposeSecret, SecretString};

use crate::config_window::{
    ConfigWindow, Problem, Saving, choice_row, control_row, entry_row, group,
};
use crate::dialogs::{self, Ask, CANCEL, CONTINUE, Form};
use crate::edit_dialog::{drop_down, note, show_error};
use crate::manager_window::{Item, ManagerWindow};
use crate::safe::Safe;
use crate::words;

/// Minutes to choose from. 0 means never.
const LOCK_AFTER: [u32; 5] = [5, 15, 30, 60, 0];

// List

struct Manager {
    safe: Rc<Safe>,
    window: Rc<ManagerWindow>,
}

/// Shows all credentials. The vault must be open.
pub async fn manage(safe: &Rc<Safe>) {
    let window = ManagerWindow::new(
        "Credentials",
        "Folders and connections can use these to log in. A change applies at the next connect.",
        "No credentials yet.",
    );
    let manager = Rc::new(Manager {
        safe: safe.clone(),
        window: window.clone(),
    });
    let run = |what: fn(&Rc<Manager>)| {
        let weak = Rc::downgrade(&manager);
        move || {
            if let Some(manager) = weak.upgrade() {
                what(&manager);
            }
        }
    };
    window.add_button("New…", run(Manager::create));
    window.add_button_for_selected("Edit…", run(Manager::edit_selected));
    window.add_button_for_selected("Delete…", run(Manager::delete_selected));
    window.on_open(run(Manager::edit_selected));

    let change = gtk::Button::builder()
        .label("Change…")
        .valign(gtk::Align::Center)
        .build();
    let change_password = run(|manager| {
        let safe = manager.safe.clone();
        glib::spawn_future_local(async move { change_password(&safe).await });
    });
    change.connect_clicked(move |_| change_password());
    let lock_after = choice_row(
        "Lock after",
        "Time without activity in Ropewalk.",
        &lock_after_list(safe),
    );
    let password = control_row("Master password", "", &change);
    window.append(&group(
        "Vault",
        &[lock_after.upcast_ref(), password.upcast_ref()],
    ));

    manager.refresh();
    let weak = Rc::downgrade(&manager);
    safe.on_change(move || {
        let manager = weak.upgrade();
        if let Some(manager) = &manager {
            manager.refresh();
        }
        manager.is_some()
    });
    // Keeps the manager until the window is closed.
    safe.ask_while_open(window, false).await;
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
    fn refresh(&self) {
        self.show(self.window.selected());
    }

    /// Selects this one, or the first one.
    fn show(&self, select: Option<Id>) {
        // The window is closed when the vault is locked.
        let list = self.safe.vault.list().unwrap_or_default();
        let items = list.iter().map(|(id, credential)| {
            let kind = match &credential.secret {
                Secret::Password(_) => "password".to_owned(),
                Secret::KeyFile { path, .. } => format!("key file {path}"),
            };
            Item {
                id: *id,
                title: credential.name.clone(),
                lines: vec![format!("{}, {kind}", credential.user)],
            }
        });
        self.window.show(items.collect(), select);
    }

    fn create(self: &Rc<Self>) {
        let manager = self.clone();
        glib::spawn_future_local(async move {
            if let Some(id) = edit(&manager.safe, None).await {
                manager.show(Some(id));
                manager.window.grab_focus();
            }
        });
    }

    fn edit_selected(self: &Rc<Self>) {
        let Some(id) = self.window.selected() else {
            return;
        };
        let manager = self.clone();
        glib::spawn_future_local(async move {
            edit(&manager.safe, Some(id)).await;
            manager.window.grab_focus();
        });
    }

    fn delete_selected(self: &Rc<Self>) {
        let Some(id) = self.window.selected() else {
            return;
        };
        let manager = self.clone();
        glib::spawn_future_local(async move {
            delete(&manager.safe, id).await;
            manager.window.grab_focus();
        });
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

const WIDTH: i32 = 520;
const HEIGHT: i32 = 380;

struct Fields {
    window: Rc<ConfigWindow>,
    old: Option<Arc<Credential>>,
    /// It belongs to one entry and has no name.
    is_own: bool,
    name: adw::EntryRow,
    user: adw::EntryRow,
    kind: gtk::DropDown,
    password: adw::PasswordEntryRow,
    path: adw::EntryRow,
    passphrase: adw::PasswordEntryRow,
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
    let answer = safe.ask_while_open(fields.window.clone(), true).await;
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
        let window = ConfigWindow::new(heading);
        window.set_size(WIDTH, HEIGHT);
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
        let secret_row = |title: &str| {
            adw::PasswordEntryRow::builder()
                .title(title)
                .activates_default(true)
                .build()
        };
        let fields = Rc::new(Self {
            window,
            name: entry_row("Name", name),
            user: entry_row("User name", user),
            kind: drop_down(&["Password", "Key file"]),
            password: secret_row(if has_password {
                "Password (leave empty to keep the saved one)"
            } else {
                "Password"
            }),
            path: entry_row("Key file (full path)", path),
            passphrase: secret_row(if has_passphrase {
                "Passphrase (leave empty to keep the saved one)"
            } else {
                "Passphrase (leave empty if the key has none)"
            }),
            is_own,
            old,
        });
        fields.kind.set_selected(kind);
        fields.arrange(body);
        fields.follow_changes();
        fields.refresh();
        fields
    }

    fn arrange(self: &Rc<Self>, body: Option<&str>) {
        let choose = gtk::Button::builder()
            .label("Choose…")
            .valign(gtk::Align::Center)
            .build();
        let weak = Rc::downgrade(self);
        choose.connect_clicked(move |_| {
            if let Some(fields) = weak.upgrade() {
                fields.choose_file();
            }
        });
        self.path.add_suffix(&choose);
        // Which rows are visible follows the kind.
        for (widget, kind) in [
            (self.password.upcast_ref::<gtk::Widget>(), 0),
            (self.path.upcast_ref(), 1),
            (self.passphrase.upcast_ref(), 1),
        ] {
            self.kind
                .bind_property("selected", widget, "visible")
                .transform_to(move |_, selected: u32| Some(selected == kind))
                .sync_create()
                .build();
        }
        self.name.set_visible(!self.is_own);
        let kind = choice_row("Log in with", "", &self.kind);
        let mut page: Vec<gtk::Widget> = Vec::new();
        page.extend(body.map(|body| note(body).upcast()));
        page.push(group(
            "",
            &[
                self.name.upcast_ref(),
                self.user.upcast_ref(),
                kind.upcast_ref(),
                self.password.upcast_ref(),
                self.path.upcast_ref(),
                self.passphrase.upcast_ref(),
            ],
        ));
        self.window
            .add("General", "dialog-password-symbolic", &page);
        let first = if self.is_own { &self.user } else { &self.name };
        self.window.set_focus(first);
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
        let window = self.window.dialog().root().and_downcast::<gtk::Window>();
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
        let stand_in = |entry: &adw::PasswordEntryRow| {
            let text = entry.delegate().and_downcast::<gtk::Text>();
            let filled = text.is_some_and(|text| text.text_length() > 0);
            SecretString::from(if filled { "x" } else { "" })
        };
        self.read_with(stand_in).map(|_| ())
    }

    fn read_with(
        &self,
        text_of: impl Fn(&adw::PasswordEntryRow) -> SecretString,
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
        let wrong: Option<&gtk::Widget> = match &result {
            Err(VaultError::BadName) => Some(self.name.upcast_ref()),
            Err(VaultError::User(_)) => Some(self.user.upcast_ref()),
            Err(VaultError::BadKeyFile) if !self.path.text().is_empty() => {
                Some(self.path.upcast_ref())
            }
            Err(VaultError::LongSecret) if self.kind.selected() == 0 => {
                Some(self.password.upcast_ref())
            }
            Err(VaultError::LongSecret) => Some(self.passphrase.upcast_ref()),
            _ => None,
        };
        for row in [
            self.name.upcast_ref::<gtk::Widget>(),
            self.user.upcast_ref(),
            self.path.upcast_ref(),
            self.password.upcast_ref(),
            self.passphrase.upcast_ref(),
        ] {
            show_error(row, wrong == Some(row));
        }
        self.window.set_saving(match (result, wrong) {
            (Ok(()), _) => Saving::Ready,
            // Not a mistake, only not filled in yet.
            (Err(VaultError::NoName), _) => Saving::Later("Enter a name first"),
            (Err(VaultError::NoUser), _) => Saving::Later("Enter a user name first"),
            (Err(VaultError::NoPassword), _) => Saving::Later("Enter a password first"),
            (Err(VaultError::BadKeyFile), None) => Saving::Later("Choose a key file first"),
            (Err(error), wrong) => Saving::Wrong(Problem {
                text: error.to_string(),
                category: 0,
                widget: wrong.unwrap_or(self.user.upcast_ref()).clone(),
            }),
        });
    }
}
