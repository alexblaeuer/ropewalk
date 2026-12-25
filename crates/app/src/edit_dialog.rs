//! The dialog for a new or existing folder or connection.

use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use ropewalk_core::settings::{Logging, Login, Settings};
use ropewalk_core::tree::{Id, Item, Kind, Tree, TreeError};
use ropewalk_core::{AddressError, address};

use crate::dialogs::{CANCEL, CONTINUE, answer};
use crate::words;

const LOGGING: [(Logging, &str); 3] = [
    (Logging::Off, "Off"),
    (Logging::Plain, "Plain text"),
    (Logging::Raw, "Raw"),
];

struct Fields {
    dialog: adw::AlertDialog,
    tree: Arc<Tree>,
    grid: gtk::Grid,
    name: gtk::Entry,
    /// Host, port and notes of a connection.
    connection: Option<(gtk::Entry, gtk::Entry, gtk::TextView)>,
    /// Folders to choose from, in the order of the list.
    folders: Vec<Option<Id>>,
    folder: gtk::DropDown,
    login: gtk::DropDown,
    user: gtk::Entry,
    logging: gtk::DropDown,
    no_logs: gtk::Label,
    error: gtk::Label,
}

/// `id` is the item to edit, or `None` for a new one. `done` gets the result.
pub fn new(
    tree: &Arc<Tree>,
    id: Option<Id>,
    item: Item,
    done: impl FnOnce(Item) + 'static,
) -> adw::AlertDialog {
    let heading = match (id, item.is_folder()) {
        (None, true) => "New folder",
        (None, false) => "New connection",
        (Some(_), true) => "Edit folder",
        (Some(_), false) => "Edit connection",
    };
    let dialog = adw::AlertDialog::new(Some(heading), None);
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Save")]);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some(CONTINUE));
    dialog.set_close_response(CANCEL);

    let (folders, names) = folders(tree, id);
    let fields = Rc::new(Fields {
        dialog: dialog.clone(),
        tree: tree.clone(),
        grid: gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(8)
            .width_request(420)
            .build(),
        name: entry(&item.name),
        connection: match &item.kind {
            Kind::Folder => None,
            Kind::Connection { host, port, notes } => {
                let view = gtk::TextView::builder()
                    .wrap_mode(gtk::WrapMode::WordChar)
                    .accepts_tab(false)
                    .top_margin(6)
                    .bottom_margin(6)
                    .left_margin(8)
                    .right_margin(8)
                    .build();
                view.buffer().set_text(notes);
                Some((entry(host), entry(&port.to_string()), view))
            }
        },
        folder: drop_down(&names.iter().map(String::as_str).collect::<Vec<_>>()),
        folders,
        login: drop_down(&["", "Ask at each connect"]),
        user: entry(""),
        logging: drop_down(&["", LOGGING[0].1, LOGGING[1].1, LOGGING[2].1]),
        no_logs: note(&format!(
            "{}. The setting is saved for later.",
            words::NO_LOGS_YET
        )),
        error: note(""),
    });
    fields.fill(&item);
    fields.arrange();
    fields.follow_changes();
    fields.refresh();
    dialog.set_extra_child(Some(&fields.grid));
    let first = match &fields.connection {
        Some((host, ..)) if id.is_none() => host,
        _ => &fields.name,
    };
    dialog.set_focus(Some(first));
    answer(&dialog, move |response| {
        if response == CONTINUE
            && let Ok(item) = fields.read()
        {
            done(item);
        }
    });
    dialog
}

/// All folders that an item can be in. A folder cannot be inside itself.
fn folders(tree: &Tree, id: Option<Id>) -> (Vec<Option<Id>>, Vec<String>) {
    let (mut ids, mut names) = (vec![None], vec!["Top level".to_owned()]);
    for (folder, _) in tree.walk(None) {
        let Some(item) = tree.get(folder).filter(|item| item.is_folder()) else {
            continue;
        };
        if id.is_some_and(|id| tree.is_within(folder, id)) {
            continue;
        }
        let mut path = tree.path(folder);
        path.push(&item.name);
        ids.push(Some(folder));
        names.push(path.join(" / "));
    }
    (ids, names)
}

fn entry(text: &str) -> gtk::Entry {
    gtk::Entry::builder()
        .text(text)
        .hexpand(true)
        .activates_default(true)
        .build()
}

fn note(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(40)
        .css_classes(["secondary"])
        .build()
}

fn drop_down(texts: &[&str]) -> gtk::DropDown {
    let list = gtk::DropDown::from_strings(texts);
    // Finds text anywhere in the name, for long lists of folders.
    list.set_expression(Some(gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        gtk::Expression::NONE,
        "string",
    )));
    list.set_search_match_mode(gtk::StringFilterMatchMode::Substring);
    list.set_enable_search(texts.len() > 8);
    list
}

impl Fields {
    fn fill(&self, item: &Item) {
        let folder = self.folders.iter().position(|id| *id == item.parent);
        self.folder.set_selected(folder.unwrap_or(0) as u32);
        match &item.settings.login {
            None => self.login.set_selected(0),
            Some(login) => {
                self.login.set_selected(1);
                self.user.set_text(login.user().unwrap_or_default());
            }
        }
        let logging = LOGGING
            .iter()
            .position(|(value, _)| Some(*value) == item.settings.logging);
        self.logging
            .set_selected(logging.map_or(0, |at| at as u32 + 1));
    }

    fn arrange(&self) {
        self.user
            .set_placeholder_text(Some("Leave empty to be asked for it"));
        self.error.set_css_classes(&["error"]);
        let mut rows: Vec<(&str, gtk::Widget)> = Vec::new();
        if let Some((host, port, _)) = &self.connection {
            self.name.set_placeholder_text(Some("Same as host"));
            host.set_placeholder_text(Some("Name or IP address"));
            rows.push(("Host", host.clone().upcast()));
            rows.push(("Port", port.clone().upcast()));
        }
        rows.insert(0, ("Name", self.name.clone().upcast()));
        rows.push(("Folder", self.folder.clone().upcast()));
        rows.push(("Login", self.login.clone().upcast()));
        rows.push(("User name", self.user.clone().upcast()));
        rows.push(("Logging", self.logging.clone().upcast()));
        rows.push(("", self.no_logs.clone().upcast()));
        if let Some((_, _, notes)) = &self.connection {
            let scrolled = gtk::ScrolledWindow::builder()
                .child(notes)
                .min_content_height(64)
                .max_content_height(64)
                .has_frame(true)
                .build();
            rows.push(("Notes", scrolled.upcast()));
            notes.update_property(&[gtk::accessible::Property::Label("Notes")]);
        }
        let hint = note("Changes apply the next time a session connects.");
        rows.push(("", hint.upcast()));
        rows.push(("", self.error.clone().upcast()));
        for (row, (text, widget)) in (0..).zip(rows) {
            if !text.is_empty() {
                let label = gtk::Label::builder()
                    .label(text)
                    .xalign(1.0)
                    .css_classes(["secondary"])
                    .mnemonic_widget(&widget)
                    .build();
                if widget == self.user {
                    self.user
                        .bind_property("visible", &label, "visible")
                        .sync_create()
                        .build();
                }
                self.grid.attach(&label, 0, row, 1, 1);
            }
            self.grid.attach(&widget, 1, row, 1, 1);
        }
    }

    fn follow_changes(self: &Rc<Self>) {
        let mut entries = vec![&self.name, &self.user];
        if let Some((host, port, _)) = &self.connection {
            entries.extend([host, port]);
        }
        for entry in entries {
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(fields) = weak.upgrade() {
                    fields.refresh();
                }
            });
        }
        for list in [&self.folder, &self.login, &self.logging] {
            let weak = Rc::downgrade(self);
            list.connect_selected_notify(move |_| {
                // Later, because this may change the list that is reporting.
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(fields) = weak.upgrade() {
                        fields.refresh();
                    }
                });
            });
        }
    }

    fn parent(&self) -> Option<Id> {
        let at = self.folder.selected() as usize;
        self.folders.get(at).copied().flatten()
    }

    fn settings(&self) -> Settings {
        let user = self.user.text().trim().to_owned();
        let logging = (self.logging.selected() as usize).checked_sub(1);
        Settings {
            login: (self.login.selected() == 1).then(|| Login::Ask {
                user: (!user.is_empty()).then_some(user),
            }),
            logging: logging
                .and_then(|at| LOGGING.get(at))
                .map(|(value, _)| *value),
        }
    }

    fn read(&self) -> Result<Item, TreeError> {
        let mut name = self.name.text().trim().to_owned();
        let kind = match &self.connection {
            None => Kind::Folder,
            Some((host, port, notes)) => {
                let host = host.text();
                // Also in the form that is needed in other places.
                let host = host.trim().trim_start_matches('[').trim_end_matches(']');
                address::check_host(host)?;
                if name.is_empty() {
                    host.clone_into(&mut name);
                }
                let port = port.text().trim().parse().ok().filter(|port| *port != 0);
                let buffer = notes.buffer();
                let (start, end) = buffer.bounds();
                Kind::Connection {
                    host: host.to_owned(),
                    port: port.ok_or(AddressError::BadPort)?,
                    notes: buffer.text(&start, &end, false).into(),
                }
            }
        };
        let item = Item {
            name,
            parent: self.parent(),
            settings: self.settings(),
            kind,
        };
        item.check()?;
        Ok(item)
    }

    /// Shows what is inherited from the chosen folder, and what is wrong.
    fn refresh(&self) {
        let parent = self.parent();
        let from = if parent.is_some() {
            "From folder"
        } else {
            "Not set"
        };
        let login = self.tree.inherited(parent, |s| &s.login).value;
        rename_first(&self.login, &format!("{from} ({})", words::login(&login)));
        let logging = self.tree.inherited(parent, |s| &s.logging).value;
        rename_first(
            &self.logging,
            &format!("{from} ({})", words::logging(logging)),
        );
        self.user.set_visible(self.login.selected() == 1);
        let applies = self.settings().logging.unwrap_or(logging);
        self.no_logs.set_visible(applies != Logging::Off);

        let result = self.read();
        self.dialog.set_response_enabled(CONTINUE, result.is_ok());
        let text = match result {
            // Not a mistake, only not filled in yet.
            Ok(_) | Err(TreeError::NoName | TreeError::Address(AddressError::MissingHost)) => {
                String::new()
            }
            Err(TreeError::Address(AddressError::BadHost)) => {
                "Enter a host name or an IP address, without user name and port.".into()
            }
            Err(error) => error.to_string(),
        };
        self.error.set_visible(!text.is_empty());
        self.error.set_label(&text);
    }
}

/// Changes the text of the first choice and keeps what is selected.
fn rename_first(list: &gtk::DropDown, text: &str) {
    let Some(texts) = list.model().and_downcast::<gtk::StringList>() else {
        return;
    };
    if texts.string(0).as_deref() == Some(text) {
        return;
    }
    let selected = list.selected();
    texts.splice(0, 1, &[text]);
    list.set_selected(selected);
}
