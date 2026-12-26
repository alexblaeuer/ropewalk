//! The dialog for a new or existing folder or connection.

use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use ropewalk_core::settings::{
    Highlight, Jump, Label, LabelColor, Logging, Login, MAX_LABEL_CHARS, Origin, Scheme, Settings,
};
use ropewalk_core::tree::{Id, Item, Kind, Tree, TreeError};
use ropewalk_core::{AddressError, address};

use crate::dialogs::{CANCEL, CONTINUE, answer};
use crate::pickers::{AgentPicker, CredentialPicker};
use crate::safe::Safe;
use crate::words;

/// Places in the list of logins.
const ASK: u32 = 1;
const AGENT: u32 = 2;
const CREDENTIAL: u32 = 3;

/// Places in the list for the commands.
const NO_COMMANDS: u32 = 1;
const COMMANDS: u32 = 2;

/// Places in the list for the label.
const NO_LABEL: u32 = 1;
const OWN_LABEL: u32 = 2;

const LOGGING: [(Logging, &str); 3] = [
    (Logging::Off, "Off"),
    (Logging::Plain, "Plain text"),
    (Logging::Raw, "Raw"),
];

struct Fields {
    dialog: adw::AlertDialog,
    /// The item to edit, or `None` for a new one.
    id: Option<Id>,
    tree: Arc<Tree>,
    safe: Rc<Safe>,
    grid: gtk::Grid,
    name: gtk::Entry,
    /// Host, port and notes of a connection.
    connection: Option<(gtk::Entry, gtk::Entry, gtk::TextView)>,
    /// Folders to choose from, in the order of the list.
    folders: Vec<Option<Id>>,
    folder: gtk::DropDown,
    login: gtk::DropDown,
    user: gtk::Entry,
    credential: Rc<CredentialPicker>,
    agent_key: Rc<AgentPicker>,
    /// What the list of jump hosts contains, without its first entry.
    jumps: Vec<Jump>,
    jump: gtk::DropDown,
    commands: gtk::DropDown,
    lines: gtk::TextView,
    lines_box: gtk::ScrolledWindow,
    lines_note: gtk::Label,
    logging: gtk::DropDown,
    log_note: gtk::Label,
    label: gtk::DropDown,
    label_text: gtk::Entry,
    label_color: gtk::DropDown,
    /// Text and colour.
    own_label: gtk::Box,
    colors: gtk::DropDown,
    /// What the list of highlight sets contains, without its first entry.
    highlights: Vec<Highlight>,
    highlight: gtk::DropDown,
    error: gtk::Label,
}

/// `id` is the item to edit, or `None` for a new one. `remark` is shown at the
/// top. `done` gets the result.
pub fn new(
    tree: &Arc<Tree>,
    safe: &Rc<Safe>,
    id: Option<Id>,
    item: Item,
    remark: Option<&str>,
    done: impl FnOnce(Item) + 'static,
) -> adw::AlertDialog {
    let heading = match (id, item.is_folder()) {
        (None, true) => "New folder",
        (None, false) => "New connection",
        (Some(_), true) => "Edit folder",
        (Some(_), false) => "Edit connection",
    };
    let dialog = adw::AlertDialog::new(Some(heading), remark);
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Save")]);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some(CONTINUE));
    dialog.set_close_response(CANCEL);

    let (folders, names) = folders(tree, id);
    let (jumps, jump_names) = jumps(tree, id, item.settings.jump);
    let mut jump_texts = vec![""];
    jump_texts.extend(jump_names.iter().map(String::as_str));
    let (credential, agent_key) = match &item.settings.login {
        Some(Login::Credential { id }) => (Some(*id), None),
        Some(Login::Agent { key, .. }) => (None, key.clone()),
        _ => (None, None),
    };
    let lines = text_view(
        &item
            .settings
            .commands
            .clone()
            .unwrap_or_default()
            .join("\n"),
    );
    lines.set_monospace(true);
    let (highlights, highlight_names) = highlights(safe, item.settings.highlight);
    let mut highlight_texts = vec![""];
    highlight_texts.extend(highlight_names.iter().map(String::as_str));
    let fields = Rc::new_cyclic(|weak: &Weak<Fields>| Fields {
        dialog: dialog.clone(),
        id,
        tree: tree.clone(),
        safe: safe.clone(),
        grid: gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(8)
            .width_request(420)
            .build(),
        name: entry(&item.name),
        connection: match &item.kind {
            Kind::Folder => None,
            Kind::Connection { host, port, notes } => {
                Some((entry(host), entry(&port.to_string()), text_view(notes)))
            }
        },
        folder: drop_down(&names.iter().map(String::as_str).collect::<Vec<_>>()),
        folders,
        login: drop_down(&["", "Ask at each connect", "SSH agent", "Saved credential"]),
        user: entry(""),
        credential: CredentialPicker::new(safe, credential, {
            let weak = weak.clone();
            move || {
                if let Some(fields) = weak.upgrade() {
                    fields.refresh();
                }
            }
        }),
        agent_key: AgentPicker::new(agent_key),
        jumps,
        jump: drop_down(&jump_texts),
        commands: drop_down(&["", "None", "These lines"]),
        lines_box: scrolled(&lines),
        lines,
        lines_note: note(words::COMMANDS_ARE_READABLE),
        logging: drop_down(&["", LOGGING[0].1, LOGGING[1].1, LOGGING[2].1]),
        log_note: note(words::LOGS_ARE_PRIVATE),
        label: drop_down(&["", "None", "Own label"]),
        label_text: gtk::Entry::builder()
            .hexpand(true)
            .activates_default(true)
            .max_length(MAX_LABEL_CHARS as i32)
            .placeholder_text("For example PRODUCTION")
            .build(),
        label_color: drop_down(&LabelColor::ALL.map(words::label_color)),
        own_label: gtk::Box::builder().spacing(6).build(),
        colors: drop_down(&[
            "",
            words::scheme(Scheme::ALL[0]),
            words::scheme(Scheme::ALL[1]),
            words::scheme(Scheme::ALL[2]),
        ]),
        highlights,
        highlight: drop_down(&highlight_texts),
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

/// All connections that can be a jump host, with "none" as the first one.
fn jumps(tree: &Tree, id: Option<Id>, current: Option<Jump>) -> (Vec<Jump>, Vec<String>) {
    let (mut jumps, mut names) = (vec![Jump::None], vec!["None".to_owned()]);
    for (other, _) in tree.walk(None) {
        let Some(item) = tree.get(other).filter(|item| !item.is_folder()) else {
            continue;
        };
        if Some(other) == id {
            continue;
        }
        let mut path = tree.path(other);
        path.push(&item.name);
        jumps.push(Jump::Via(other));
        names.push(path.join(" / "));
    }
    // One that is gone stays visible until another one is chosen.
    if let Some(current) = current
        && !jumps.contains(&current)
    {
        jumps.push(current);
        names.push(words::jump(tree, current));
    }
    (jumps, names)
}

/// All highlight sets, with "none" as the first one.
fn highlights(safe: &Safe, current: Option<Highlight>) -> (Vec<Highlight>, Vec<String>) {
    let sets = safe.library.highlight_sets();
    let mut choices = vec![Highlight::None];
    choices.extend(sets.iter().map(|set| Highlight::Set(set.id)));
    // One that is gone stays visible until another one is chosen.
    choices.extend(current.filter(|current| !choices.contains(current)));
    let mut names: Vec<_> = choices
        .iter()
        .map(|h| words::highlight(&sets, *h))
        .collect();
    names[0] = "None".into();
    (choices, names)
}

fn text_view(text: &str) -> gtk::TextView {
    let view = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(8)
        .right_margin(8)
        .build();
    view.buffer().set_text(text);
    view
}

fn scrolled(view: &gtk::TextView) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(view)
        .min_content_height(64)
        .max_content_height(64)
        .has_frame(true)
        .build()
}

fn text_of(view: &gtk::TextView) -> String {
    let buffer = view.buffer();
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, false).into()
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

pub fn entry(text: &str) -> gtk::Entry {
    gtk::Entry::builder()
        .text(text)
        .hexpand(true)
        .activates_default(true)
        .build()
}

pub fn note(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(40)
        .css_classes(["secondary"])
        .build()
}

/// A labelled row. The label is visible as long as the widget is.
pub fn grid_row(grid: &gtk::Grid, row: i32, text: &str, widget: &gtk::Widget) {
    if !text.is_empty() {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(1.0)
            .css_classes(["secondary"])
            .mnemonic_widget(widget)
            .build();
        widget
            .bind_property("visible", &label, "visible")
            .sync_create()
            .build();
        grid.attach(&label, 0, row, 1, 1);
    }
    grid.attach(widget, 1, row, 1, 1);
}

pub fn drop_down(texts: &[&str]) -> gtk::DropDown {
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
            Some(Login::Ask { user }) => {
                self.login.set_selected(ASK);
                self.user.set_text(user.as_deref().unwrap_or_default());
            }
            Some(Login::Agent { user, .. }) => {
                self.login.set_selected(AGENT);
                self.user.set_text(user);
            }
            Some(Login::Credential { .. }) => self.login.set_selected(CREDENTIAL),
        }
        let jump = item.settings.jump;
        let jump = self.jumps.iter().position(|other| Some(*other) == jump);
        self.jump.set_selected(jump.map_or(0, |at| at as u32 + 1));
        self.commands.set_selected(match &item.settings.commands {
            None => 0,
            Some(lines) if lines.is_empty() => NO_COMMANDS,
            Some(_) => COMMANDS,
        });
        let logging = LOGGING
            .iter()
            .position(|(value, _)| Some(*value) == item.settings.logging);
        self.logging
            .set_selected(logging.map_or(0, |at| at as u32 + 1));
        match &item.settings.label {
            None => self.label.set_selected(0),
            Some(Label::None) => self.label.set_selected(NO_LABEL),
            Some(Label::Shown { text, color }) => {
                self.label.set_selected(OWN_LABEL);
                self.label_text.set_text(text);
                let at = LabelColor::ALL.iter().position(|other| other == color);
                self.label_color.set_selected(at.unwrap_or(0) as u32);
            }
        }
        let place = |at: Option<usize>| at.map_or(0, |at| at as u32 + 1);
        let colors = item.settings.colors;
        self.colors
            .set_selected(place(Scheme::ALL.iter().position(|s| Some(*s) == colors)));
        let highlight = item.settings.highlight;
        self.highlight.set_selected(place(
            self.highlights.iter().position(|h| Some(*h) == highlight),
        ));
    }

    fn arrange(&self) {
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
        rows.push(("Key", self.agent_key.root.clone().upcast()));
        rows.push(("Credential", self.credential.root.clone().upcast()));
        rows.push(("Jump host", self.jump.clone().upcast()));
        rows.push(("Logging", self.logging.clone().upcast()));
        rows.push(("", self.log_note.clone().upcast()));
        rows.push(("After login", self.commands.clone().upcast()));
        rows.push(("", self.lines_box.clone().upcast()));
        rows.push(("", self.lines_note.clone().upcast()));
        self.lines
            .update_property(&[gtk::accessible::Property::Label("Commands after login")]);
        self.own_label.append(&self.label_text);
        self.own_label.append(&self.label_color);
        self.label_text
            .update_property(&[gtk::accessible::Property::Label("Text of the label")]);
        self.label_color
            .update_property(&[gtk::accessible::Property::Label("Colour of the label")]);
        rows.push(("Label", self.label.clone().upcast()));
        rows.push(("", self.own_label.clone().upcast()));
        rows.push(("Colours", self.colors.clone().upcast()));
        rows.push(("Highlighting", self.highlight.clone().upcast()));
        if let Some((_, _, notes)) = &self.connection {
            rows.push(("Notes", scrolled(notes).upcast()));
            notes.update_property(&[gtk::accessible::Property::Label("Notes")]);
        }
        let hint = note(
            "Label, colours and highlighting change at once in open sessions. Everything else \
             applies the next time a session connects.",
        );
        rows.push(("", hint.upcast()));
        rows.push(("", self.error.clone().upcast()));
        for (row, (text, widget)) in (0..).zip(rows) {
            grid_row(&self.grid, row, text, &widget);
        }
    }

    fn follow_changes(self: &Rc<Self>) {
        let mut entries = vec![&self.name, &self.user, &self.label_text];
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
        let weak = Rc::downgrade(self);
        self.lines.buffer().connect_changed(move |_| {
            if let Some(fields) = weak.upgrade() {
                fields.refresh();
            }
        });
        for list in [
            &self.folder,
            &self.login,
            &self.jump,
            &self.logging,
            &self.commands,
            &self.label,
        ] {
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

    fn login(&self) -> Option<Login> {
        match self.login.selected() {
            ASK => {
                let user = self.user.text().trim().to_owned();
                Some(Login::Ask {
                    user: (!user.is_empty()).then_some(user),
                })
            }
            AGENT => Some(Login::Agent {
                user: self.user.text().trim().to_owned(),
                key: self.agent_key.chosen(),
            }),
            CREDENTIAL => self.credential.chosen().map(|id| Login::Credential { id }),
            _ => None,
        }
    }

    fn parent(&self) -> Option<Id> {
        let at = self.folder.selected() as usize;
        self.folders.get(at).copied().flatten()
    }

    fn commands(&self) -> Option<Vec<String>> {
        match self.commands.selected() {
            NO_COMMANDS => Some(Vec::new()),
            COMMANDS => {
                let text = text_of(&self.lines);
                Some(text.trim_end().lines().map(str::to_owned).collect())
            }
            _ => None,
        }
    }

    fn own_label(&self) -> Option<Label> {
        match self.label.selected() {
            NO_LABEL => Some(Label::None),
            OWN_LABEL => {
                let color = LabelColor::ALL.get(self.label_color.selected() as usize);
                Some(Label::Shown {
                    text: self.label_text.text().trim().to_owned(),
                    color: color.copied().unwrap_or(LabelColor::Red),
                })
            }
            _ => None,
        }
    }

    fn settings(&self) -> Settings {
        let jump = (self.jump.selected() as usize).checked_sub(1);
        let logging = (self.logging.selected() as usize).checked_sub(1);
        let colors = (self.colors.selected() as usize).checked_sub(1);
        let highlight = (self.highlight.selected() as usize).checked_sub(1);
        Settings {
            commands: self.commands(),
            jump: jump.and_then(|at| self.jumps.get(at)).copied(),
            login: self.login(),
            label: self.own_label(),
            colors: colors.and_then(|at| Scheme::ALL.get(at)).copied(),
            highlight: highlight.and_then(|at| self.highlights.get(at)).copied(),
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
                Kind::Connection {
                    host: host.to_owned(),
                    port: port.ok_or(AddressError::BadPort)?,
                    notes: text_of(notes),
                }
            }
        };
        if self.login.selected() == CREDENTIAL && self.credential.chosen().is_none() {
            return Err(TreeError::NoCredential);
        }
        let item = Item {
            name,
            parent: self.parent(),
            settings: self.settings(),
            kind,
        };
        item.check()?;
        // Not the same as "none", so it is not taken for that.
        if self.commands.selected() == COMMANDS
            && item.settings.commands.as_ref().is_some_and(Vec::is_empty)
        {
            return Err(TreeError::BadCommands);
        }
        let mut after = Tree::clone(&self.tree);
        match self.id {
            Some(id) => after.edit(id, item.clone())?,
            None => {
                after.add(item.clone())?;
            }
        }
        after.check_jumps(&self.tree)?;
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
        rename_first(
            &self.login,
            &format!("{from} ({})", words::login(&login, &self.safe.vault)),
        );
        let logging = self.tree.inherited(parent, |s| &s.logging).value;
        rename_first(
            &self.logging,
            &format!("{from} ({})", words::logging(logging)),
        );
        let jump = self.tree.inherited(parent, |s| &s.jump).value;
        // A jump host in the folder that it is set for connects directly.
        let jump = if jump.host().is_some() && jump.host() == self.id {
            Jump::None
        } else {
            jump
        };
        rename_first(
            &self.jump,
            &format!("{from} ({})", words::jump(&self.tree, jump)),
        );
        let commands = self.tree.inherited(parent, |s| &s.commands).value;
        rename_first(
            &self.commands,
            &format!("{from} ({})", words::commands(&commands)),
        );
        let label = self.tree.inherited(parent, |s| &s.label).value;
        rename_first(&self.label, &format!("{from} ({})", words::label(&label)));
        self.own_label
            .set_visible(self.label.selected() == OWN_LABEL);
        let library = &self.safe.library;
        let colors = self.tree.inherited(parent, |s| &s.colors);
        let scheme = match colors.origin {
            Origin::Default => library.default_scheme(),
            Origin::Own | Origin::Folder(_) => colors.value,
        };
        rename_first(&self.colors, &format!("{from} ({})", words::scheme(scheme)));
        let highlight = self.tree.inherited(parent, |s| &s.highlight).value;
        let highlight = words::highlight(&library.highlight_sets(), highlight);
        rename_first(&self.highlight, &format!("{from} ({highlight})"));
        let method = self.login.selected();
        self.user.set_visible(matches!(method, ASK | AGENT));
        self.user.set_placeholder_text(match method {
            ASK => Some("Leave empty to be asked for it"),
            _ => None,
        });
        self.agent_key.root.set_visible(method == AGENT);
        if method == AGENT {
            self.agent_key.load(&self.safe);
        }
        self.credential.root.set_visible(method == CREDENTIAL);
        let own_lines = self.commands.selected() == COMMANDS;
        self.lines_box.set_visible(own_lines);
        self.lines_note.set_visible(own_lines);
        let applies = self.settings().logging.unwrap_or(logging);
        self.log_note.set_visible(applies != Logging::Off);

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
