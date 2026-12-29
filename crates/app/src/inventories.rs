//! The list of inventory servers, and reading them after a change.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{glib, pango};
use ropewalk_core::inventory::{Server, Source, is_unencrypted};
use ropewalk_core::tree::Id;
use ropewalk_core::vault::{Status, VaultError};

use crate::dialogs::{self, CANCEL, CONTINUE, Form};
use crate::edit_dialog::note;
use crate::library::{self, Library};
use crate::safe::Safe;
use crate::server_dialog::{Draft, ServerDialog};
use crate::words;

pub const UNUSABLE: &str = "The inventory servers cannot be used";
const NOT_SAVED: &str = "The server was not saved";
/// How often to look whether it is time for a sync.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// The vault is needed for the tokens. Says so if there is a problem with the
/// file, which may have been repaired in the meantime.
async fn is_usable(safe: &Rc<Safe>) -> bool {
    if safe.library.server_problem().is_some() {
        safe.library.load_servers().await;
    }
    if let Some(problem) = safe.library.server_problem() {
        safe.ask(dialogs::problem(UNUSABLE, &problem), false).await;
        return false;
    }
    safe.open(false).await
}

pub fn add(safe: &Rc<Safe>, source: &Arc<dyn Source>) {
    let (safe, source) = (safe.clone(), source.clone());
    glib::spawn_future_local(async move {
        if is_usable(&safe).await {
            edit(&safe, source, None, false).await;
        }
    });
}

pub fn show(safe: &Rc<Safe>) {
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        if is_usable(&safe).await {
            manage(&safe).await;
        }
    });
}

/// Edits a server, or a new one, saves it and starts reading it. Returns its
/// ID. `over` is for use from inside another dialog.
async fn edit(
    safe: &Rc<Safe>,
    source: Arc<dyn Source>,
    server: Option<Server>,
    over: bool,
) -> Option<Id> {
    let is_new = server.is_none();
    let mut draft = Draft {
        server: server.unwrap_or_else(|| source.new_server()),
        token: None,
        allowed: None,
    };
    loop {
        let editor = ServerDialog::new(safe, source.clone(), is_new, draft);
        let answer = safe.ask_while_open(editor.window.clone(), over).await;
        editor.stop();
        if answer != CONTINUE {
            return None;
        }
        draft = editor.draft();
        let address = &draft.server.address;
        if !editor.is_same_address(address) && !editor.allow(address).await {
            draft = editor.draft();
            continue;
        }
        draft = editor.draft();
        let id = draft.server.id;
        let needs_sync = needs_sync(&safe.library, &draft.server, draft.token.is_some());
        match save(safe, &draft, is_new).await {
            Ok(()) => {
                if needs_sync {
                    sync(safe, id, true);
                }
                return Some(draft.server.id);
            }
            Err(problem) => {
                safe.ask(dialogs::problem(NOT_SAVED, &problem), over).await;
                // Also if the vault was locked meanwhile.
                if !safe.open(over).await || safe.library.server_problem().is_some() {
                    return None;
                }
            }
        }
    }
}

/// The token first: a server without one would be of no use.
async fn save(safe: &Rc<Safe>, draft: &Draft, is_new: bool) -> Result<(), String> {
    let id = draft.server.id;
    if let Some(token) = &draft.token {
        let saved = safe.vault.save_token(id, token.clone()).await;
        safe.changed();
        saved.map_err(|error| error.to_string())?;
    }
    let mut server = draft.server.clone();
    let change = |all: &mut Vec<Server>| match all.iter_mut().find(|other| other.id == id) {
        Some(old) => {
            // The dialog does not show these, and a sync may have changed them.
            server.groups.clone_from(&old.groups);
            server.devices.clone_from(&old.devices);
            *old = server;
        }
        None => all.push(server),
    };
    let saved = safe.library.change_servers(change).await;
    if saved.is_err() && is_new {
        // Nothing would ever use it.
        if let Err(error) = safe.vault.remove_token(id).await {
            safe.say(&error.to_string());
        }
    }
    saved.map_err(|error| error.to_string())
}

/// Edits one server, for example from the tree.
pub fn edit_server(safe: &Rc<Safe>, id: Id) {
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        if !is_usable(&safe).await {
            return;
        }
        let Some(server) = safe.library.server(id) else {
            return;
        };
        match safe.library.sources.get(&server.source) {
            Ok(source) => {
                edit(&safe, source, Some(server), false).await;
            }
            Err(error) => {
                safe.ask(dialogs::problem(UNUSABLE, &error.to_string()), false)
                    .await;
            }
        }
    });
}

// Sync

/// Whether a server has to be read after it was changed like this.
pub fn needs_sync(library: &Library, server: &Server, has_new_token: bool) -> bool {
    let is_enough = library
        .server(server.id)
        .is_some_and(|old| old.is_enough_for(server));
    let is_known = library
        .remote(server.id)
        .is_some_and(|remote| remote.state.is_some());
    has_new_token || !is_enough || !is_known || library.sync_state(server.id).problem.is_some()
}

/// Reads a server in the background. Its last state stays until all of the new
/// one is there. With `again`, a sync that is running starts from the
/// beginning, because the server was changed.
fn sync(safe: &Rc<Safe>, id: Id, again: bool) {
    let library = &safe.library;
    if library.sync_state(id).is_reading && !again {
        return;
    }
    let running = library.syncs.borrow_mut().remove(&id);
    if let Some(running) = running {
        running.abort();
    }
    let Some(server) = library.server(id) else {
        return;
    };
    library.set_sync(id, |sync| {
        sync.is_reading = true;
        sync.last_try = Some(library::now());
    });
    let work = {
        let safe = safe.clone();
        async move {
            safe.say(&format!("Syncing “{}”…", server.name));
            let result = read(&safe, &server).await;
            safe.library.syncs.borrow_mut().remove(&id);
            // It may have been removed meanwhile.
            if safe.library.server(id).is_none() {
                return;
            }
            let (text, problem) = match result {
                Ok(text) => (text, None),
                Err(problem) => {
                    let text = format!("“{}” was not synced. {problem}", server.name);
                    (text, Some(problem))
                }
            };
            safe.library.set_sync(id, |sync| {
                sync.is_reading = false;
                sync.problem = problem;
            });
            safe.say(&text);
            safe.changed();
        }
    };
    // Starts later, so it cannot be done before it is in the list.
    let running = glib::spawn_future_local(work);
    library.syncs.borrow_mut().insert(id, running);
}

/// Returns what to tell the user.
async fn read(safe: &Rc<Safe>, server: &Server) -> Result<String, String> {
    let (library, id) = (&safe.library, server.id);
    let token = safe.vault.token(id).map_err(|error| error.to_string())?;
    let state = library.sources.sync(server.clone(), token).await;
    let state = Arc::new(state.map_err(|error| error.to_string())?);
    let (Some(now), Some(before)) = (library.server(id), library.remote(id)) else {
        return Ok(String::new());
    };
    let text = match &before.state {
        None => format!(
            "Read “{}”: {}.",
            now.name,
            words::summary(&state.view(&now).summary)
        ),
        Some(old) => match words::changes(state.changes_since(old)) {
            Some(changes) => format!("Synced “{}”: {changes}.", now.name),
            None => format!("Synced “{}”: nothing has changed.", now.name),
        },
    };
    library.set_state(id, state.clone());
    let follow = |servers: &mut Vec<Server>| {
        if let Some(server) = servers.iter_mut().find(|server| server.id == id) {
            let now = library::now();
            server.follow_groups(&state.groups, now);
            server.follow_devices(&state.devices, now);
        }
    };
    let followed = library.change_servers(follow).await;
    let saved = library.storage.save_inventory(id, state.clone()).await;
    // It is shown all the same, but may be gone after a restart.
    match followed.and(saved) {
        Ok(()) => Ok(text),
        Err(error) => Ok(format!("{text} {error}")),
    }
}

/// Asks for the token of a server that has none, for example after an import.
/// Returns whether it can be read.
async fn has_token(safe: &Rc<Safe>, server: &Server) -> bool {
    if !matches!(safe.vault.token(server.id), Err(VaultError::NoToken)) {
        return true;
    }
    let mut note: Option<String> = None;
    loop {
        let mut body = format!(
            "The vault has no API token for “{}”. It will be sent to {}.",
            server.name, server.address
        );
        if is_unencrypted(&server.address) {
            body += " This address is not encrypted, so others on the network can read the token.";
        }
        let form = Form::new(
            "Enter the API token",
            &body,
            note.as_deref(),
            "Save and sync",
        );
        let entry = form.add("API token", false);
        let answer = safe.ask_while_open(form.dialog, false).await;
        let token = dialogs::take_text(&entry);
        if answer != CONTINUE {
            return false;
        }
        match safe.vault.save_token(server.id, token).await {
            Ok(()) => {
                safe.changed();
                return true;
            }
            Err(error @ VaultError::Token(_)) => note = Some(error.to_string()),
            Err(error) => {
                safe.problem(&error.to_string());
                return false;
            }
        }
    }
}

/// Syncs these servers, or all of them. The vault is needed for the tokens.
pub fn sync_now(safe: &Rc<Safe>, only: Option<Id>) {
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        if !is_usable(&safe).await {
            return;
        }
        let servers = safe.library.servers();
        if servers.is_empty() {
            safe.say("There are no inventory servers yet.");
        }
        for server in servers {
            if only.is_none_or(|only| only == server.id) && has_token(&safe, &server).await {
                sync(&safe, server.id, false);
            }
        }
    });
}

/// Once after the start and then as often as it is set. Only while the vault is
/// open: nobody is asked for the master password just for this.
pub fn sync_by_itself(safe: &Rc<Safe>) {
    let sync_due = {
        let safe = Rc::downgrade(safe);
        move || {
            let Some(safe) = safe.upgrade() else {
                return false;
            };
            if safe.vault.status() == Status::Open {
                for server in safe.library.servers() {
                    let last_try = safe.library.sync_state(server.id).last_try;
                    let is_known = safe.library.sources.get(&server.source).is_ok();
                    if is_known && server.is_due(last_try, library::now()) {
                        sync(&safe, server.id, false);
                    }
                }
            }
            true
        }
    };
    safe.on_change(sync_due.clone());
    glib::timeout_add_local(LOOK_EVERY, move || match sync_due() {
        true => glib::ControlFlow::Continue,
        false => glib::ControlFlow::Break,
    });
}

// List

struct Manager {
    safe: Rc<Safe>,
    list: gtk::ListBox,
    ids: RefCell<Vec<Id>>,
    /// One for each source.
    add: Vec<gtk::Button>,
    edit: gtk::Button,
    remove: gtk::Button,
}

async fn manage(safe: &Rc<Safe>) {
    let dialog = adw::AlertDialog::new(
        Some("Inventory servers"),
        Some("Ropewalk reads devices from these servers and never changes anything there."),
    );
    dialog.add_responses(&[(CANCEL, "Close")]);
    dialog.set_close_response(CANCEL);
    let manager = Rc::new(Manager {
        safe: safe.clone(),
        list: gtk::ListBox::builder().css_classes(["credentials"]).build(),
        ids: RefCell::default(),
        add: match safe.library.sources.all() {
            [_] => vec![gtk::Button::with_label("Add…")],
            all => {
                let names = all.iter().map(|source| source.name());
                let button = |name| gtk::Button::with_label(&format!("Add {name}…"));
                names.map(button).collect()
            }
        },
        edit: gtk::Button::with_label("Edit…"),
        remove: gtk::Button::with_label("Remove…"),
    });
    manager
        .list
        .update_property(&[gtk::accessible::Property::Label("Inventory servers")]);
    let empty = note("No servers yet.");
    empty.set_margin_top(24);
    empty.set_margin_bottom(24);
    empty.set_xalign(0.5);
    manager.list.set_placeholder(Some(&empty));
    let list = gtk::ScrolledWindow::builder()
        .child(&manager.list)
        .min_content_height(180)
        .max_content_height(180)
        .has_frame(true)
        .build();
    let buttons = gtk::Box::builder().spacing(6).build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .width_request(440)
        .build();
    content.append(&list);
    content.append(&buttons);
    dialog.set_extra_child(Some(&content));

    let connect = |button: &gtk::Button, run: fn(&Rc<Manager>)| {
        buttons.append(button);
        let weak = Rc::downgrade(&manager);
        button.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                run(&manager);
            }
        });
    };
    for (button, source) in manager.add.iter().zip(safe.library.sources.all()) {
        buttons.append(button);
        let (weak, source) = (Rc::downgrade(&manager), source.clone());
        button.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.open(source.clone(), None);
            }
        });
    }
    connect(&manager.edit, Manager::edit_selected);
    connect(&manager.remove, |manager| {
        let manager = manager.clone();
        glib::spawn_future_local(async move { manager.remove_selected().await });
    });
    manager.refresh(None);
    // A server that was just read.
    let weak = Rc::downgrade(&manager);
    safe.on_change(move || {
        let manager = weak.upgrade();
        if let Some(manager) = manager.clone() {
            let selected = manager.selected().map(|server| server.id);
            manager.refresh(selected);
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
    let row = manager.list.selected_row().and_upcast::<gtk::Widget>();
    let add = manager.add.first().cloned().and_upcast::<gtk::Widget>();
    dialog.set_focus(row.or(add).as_ref());
    // Keeps the manager until the dialog is closed.
    safe.ask_while_open(dialog, false).await;
}

impl Manager {
    fn selected(&self) -> Option<Server> {
        let row = self.list.selected_row()?;
        let id = self.ids.borrow().get(row.index() as usize).copied()?;
        let mut servers = self.safe.library.servers().into_iter();
        servers.find(|server| server.id == id)
    }

    fn enable(&self) {
        let selected = self.list.selected_row().is_some();
        for button in [&self.edit, &self.remove] {
            button.set_sensitive(selected);
        }
    }

    fn place(&self, server: &Server) -> String {
        match self.safe.library.sources.get(&server.source) {
            Ok(source) => format!("{} · {}", source.name(), server.address),
            Err(_) => server.address.clone(),
        }
    }

    /// What is known of a server.
    fn state(&self, server: &Server) -> String {
        let library = &self.safe.library;
        let sync = library.sync_state(server.id);
        let remote = library.remote(server.id);
        let state = remote.and_then(|remote| {
            let read_at = remote.state.as_ref()?.read_at;
            let text = words::summary(&remote.summary);
            Some(format!("{text}, synced {}", words::time(read_at)))
        });
        match (sync.is_reading, sync.problem) {
            (true, _) => "Syncing…".into(),
            (false, Some(problem)) => problem,
            (false, None) => state.unwrap_or("Not synced yet".into()),
        }
    }

    /// Shows the servers and selects this one, or the first one.
    fn refresh(&self, select: Option<Id>) {
        let servers = self.safe.library.servers();
        let mut texts = Vec::new();
        for server in &servers {
            texts.push([
                (server.name.clone(), "title"),
                (self.place(server), "secondary"),
                (self.state(server), "secondary"),
            ]);
        }
        // Not `remove_all`, which also removes the text for an empty list.
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        self.ids.replace(servers.iter().map(|s| s.id).collect());
        for lines in texts {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .build();
            for (text, class) in lines {
                let label = gtk::Label::builder()
                    .label(&text)
                    .tooltip_text(&text)
                    .xalign(0.0)
                    .ellipsize(pango::EllipsizeMode::End)
                    .css_classes([class])
                    .build();
                row.append(&label);
            }
            self.list.append(&row);
        }
        let at = servers.iter().position(|s| Some(s.id) == select);
        let row = self.list.row_at_index(at.unwrap_or(0) as i32);
        self.list.select_row(row.as_ref());
        self.enable();
    }

    /// The row and the button that had the keyboard may be gone. Without a
    /// focus, Escape would not close the dialog.
    fn refresh_and_focus(&self, select: Option<Id>) {
        self.refresh(select);
        match self.list.selected_row() {
            Some(row) => row.grab_focus(),
            None => self.add.first().is_some_and(|add| add.grab_focus()),
        };
    }

    fn edit_selected(self: &Rc<Self>) {
        let Some(server) = self.selected() else {
            return;
        };
        match self.safe.library.sources.get(&server.source) {
            Ok(source) => self.open(source, Some(server)),
            Err(error) => {
                let dialog = dialogs::problem(UNUSABLE, &error.to_string());
                let safe = self.safe.clone();
                glib::spawn_future_local(async move { safe.ask(dialog, true).await });
            }
        }
    }

    fn open(self: &Rc<Self>, source: Arc<dyn Source>, server: Option<Server>) {
        let manager = self.clone();
        glib::spawn_future_local(async move {
            let before = manager.selected().map(|server| server.id);
            let saved = edit(&manager.safe, source, server, true).await;
            manager.refresh_and_focus(saved.or(before));
        });
    }

    async fn remove_selected(&self) {
        let Some(server) = self.selected() else {
            return;
        };
        let heading = format!("Remove “{}”?", server.name);
        let body = "Its settings in Ropewalk, its API token and what was read from it are \
                    deleted. Copies in the local inventory and open sessions stay. Nothing \
                    changes on the server. You cannot undo this.";
        let dialog = dialogs::delete(&heading, body, || {});
        dialog.set_response_label(CONTINUE, "Remove");
        dialog.set_default_response(Some(CANCEL));
        if self.safe.ask_while_open(dialog, true).await != CONTINUE {
            return;
        }
        let library = &self.safe.library;
        let running = library.syncs.borrow_mut().remove(&server.id);
        if let Some(running) = running {
            running.abort();
        }
        let id = server.id;
        let removed = library.change_servers(|all| all.retain(|other| other.id != id));
        if let Err(error) = removed.await {
            let dialog = dialogs::problem(NOT_SAVED, &error.to_string());
            self.safe.ask(dialog, true).await;
        } else {
            let mut said = format!("Removed “{}”.", server.name);
            if let Err(error) = self.safe.vault.remove_token(server.id).await {
                said = format!("{said} Its token is still in the vault. {error}");
            }
            if let Err(error) = library.storage.remove_inventory(server.id).await {
                said = format!("{said} {error}");
            }
            self.safe.say(&said);
        }
        self.refresh_and_focus(None);
    }
}
