//! The window for a new or existing folder or connection.

use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use ropewalk_core::reach::Reach;
use ropewalk_core::template::Template;
use ropewalk_core::tree::{Id, Item, Kind, Tree, TreeError};
use ropewalk_core::{AddressError, address};

use crate::config_window::{
    ConfigWindow, Problem, Saving, choice_row, entry_row, group, number, number_row, wide_row,
};
use crate::dialogs::{Ask, CANCEL, CONTINUE};
use crate::safe::Safe;
use crate::settings_fields::{Above, Purpose, SettingsFields};
use crate::words;

/// The place of the first category.
const GENERAL: usize = 0;

struct Fields {
    window: Rc<ConfigWindow>,
    /// The item to edit, or `None` for a new one.
    id: Option<Id>,
    /// As it was when the window opened.
    start: Item,
    tree: Arc<Tree>,
    /// "None" and all templates, for a new connection.
    template: gtk::DropDown,
    templates: Vec<Template>,
    name: adw::EntryRow,
    /// Host, port and notes of a connection.
    connection: Option<(adw::EntryRow, adw::SpinRow, gtk::TextView)>,
    /// Folders to choose from, in the order of the list.
    folders: Vec<Option<Id>>,
    folder: gtk::DropDown,
    settings: Rc<SettingsFields>,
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
) -> adw::Dialog {
    let heading = match (id, item.is_folder()) {
        (None, true) => "New folder",
        (None, false) => "New connection",
        (Some(_), true) => "Edit folder",
        (Some(_), false) => "Edit connection",
    };
    let window = ConfigWindow::new(heading);
    let (folders, names) = folders(tree, id.as_slice());
    let templates = if id.is_none() && !item.is_folder() {
        safe.library.templates()
    } else {
        Vec::new()
    };
    let mut template_names = vec!["None"];
    template_names.extend(templates.iter().map(|template| template.name.as_str()));
    let template = drop_down(&template_names);
    let fields = Rc::new_cyclic(|weak: &Weak<Fields>| Fields {
        window: window.clone(),
        id,
        tree: tree.clone(),
        template,
        name: entry_row(
            if item.is_folder() {
                "Name"
            } else {
                "Name (same as host if empty)"
            },
            &item.name,
        ),
        connection: match &item.kind {
            Kind::Folder => None,
            Kind::Connection {
                host, port, notes, ..
            } => Some((
                entry_row("Host name or IP address", host),
                port_row(*port),
                text_view(notes),
            )),
        },
        folder: drop_down(&names.iter().map(String::as_str).collect::<Vec<_>>()),
        folders,
        settings: SettingsFields::new(tree, safe, Purpose::Item(id), &item.settings, {
            let weak = weak.clone();
            move || {
                if let Some(fields) = weak.upgrade() {
                    fields.refresh();
                }
            }
        }),
        templates,
        start: item,
    });
    let parent = fields.start.parent;
    let folder = fields.folders.iter().position(|id| *id == parent);
    fields.folder.set_selected(folder.unwrap_or(0) as u32);
    fields.arrange(remark);
    fields.follow_changes();
    fields.refresh();
    let first = match &fields.connection {
        Some((host, ..)) if id.is_none() => host,
        _ => &fields.name,
    };
    window.set_focus(first);
    window.on_answer(move |response| {
        if response == CONTINUE
            && let Ok(item) = fields.read()
        {
            done(item);
        }
    });
    window.dialog()
}

/// A dialog with "Cancel" and "Save".
pub fn save_dialog(heading: &str, body: Option<&str>) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(heading), body);
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Save")]);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some(CONTINUE));
    dialog.set_close_response(CANCEL);
    dialog
}

pub fn grid() -> gtk::Grid {
    gtk::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .width_request(420)
        .build()
}

pub fn error_label() -> gtk::Label {
    let label = note("");
    label.set_css_classes(&["error"]);
    label
}

/// A row for a port from 1 to 65535.
pub fn port_row(port: u16) -> adw::SpinRow {
    number_row("Port", "", port.into(), 1.0..65535.0, 1.0)
}

pub fn port(row: &adw::SpinRow) -> u16 {
    // The row has no other numbers.
    number(row).clamp(1.0, 65535.0) as u16
}

/// Several lines of notes.
pub fn notes_group(notes: &gtk::TextView) -> gtk::Widget {
    notes.update_property(&[gtk::accessible::Property::Label("Notes")]);
    let view = gtk::ScrolledWindow::builder()
        .child(notes)
        .min_content_height(80)
        .max_content_height(80)
        .build();
    group("Notes", &[wide_row(&view).upcast_ref()])
}

/// From 1 to 65535.
pub fn read_port(entry: &impl IsA<gtk::Editable>) -> Result<u16, AddressError> {
    let port = entry.text().trim().parse().ok().filter(|port| *port != 0);
    port.ok_or(AddressError::BadPort)
}

pub fn text_view(text: &str) -> gtk::TextView {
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

pub fn text_of(view: &gtk::TextView) -> String {
    let buffer = view.buffer();
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, false).into()
}

/// All folders that items can be in. A folder cannot be inside itself.
pub fn folders(tree: &Tree, items: &[Id]) -> (Vec<Option<Id>>, Vec<String>) {
    let (mut ids, mut names) = (vec![None], vec!["Top level".to_owned()]);
    for (folder, _) in tree.walk(None) {
        if tree.is_folder(folder) && !items.iter().any(|id| tree.is_within(folder, *id)) {
            ids.push(Some(folder));
            names.push(words::full_path(tree, folder));
        }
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

/// A labeled row. The label is visible as long as the widget is.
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
    fn arrange(&self, remark: Option<&str>) {
        let mut page = Vec::new();
        if let Some(remark) = remark {
            page.push(note(remark).upcast());
        }
        if !self.templates.is_empty() {
            let template = choice_row("Start from template", "", &self.template);
            page.push(group("", &[template.upcast_ref()]));
        }
        let folder = choice_row("Folder", "", &self.folder);
        if let Some((host, port, notes)) = &self.connection {
            page.push(group(
                "",
                &[
                    host.upcast_ref(),
                    self.name.upcast_ref(),
                    port.upcast_ref(),
                    folder.upcast_ref(),
                ],
            ));
            page.push(notes_group(notes));
        } else {
            page.push(group("", &[self.name.upcast_ref(), folder.upcast_ref()]));
        }
        self.window.add("General", "go-home-symbolic", &page);
        if let Some(id) = self.id.filter(|id| self.tree.is_folder(*id)) {
            let reach = Reach::local(&self.tree, id);
            self.settings.set_reach(reach, "connection");
        }
        self.settings.add_to(&self.window);
    }

    fn follow_changes(self: &Rc<Self>) {
        let mut entries = vec![&self.name];
        if let Some((host, ..)) = &self.connection {
            entries.push(host);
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
        self.folder.connect_selected_notify(move |_| {
            if let Some(fields) = weak.upgrade() {
                fields.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        self.template.connect_selected_notify(move |_| {
            if let Some(fields) = weak.upgrade() {
                fields.use_template();
            }
        });
    }

    /// Copies the values of the chosen template. "None" brings back what the
    /// dialog started with. Name, host and folder stay as they are.
    fn use_template(&self) {
        let (Some((_, port_row, notes_view)), Kind::Connection { port, notes, .. }) =
            (&self.connection, &self.start.kind)
        else {
            return;
        };
        let at = (self.template.selected() as usize).checked_sub(1);
        let (port, notes, settings) = match at.and_then(|at| self.templates.get(at)) {
            Some(template) => (template.port, &template.notes, &template.settings),
            None => (*port, notes, &self.start.settings),
        };
        port_row.set_value(port.into());
        notes_view.buffer().set_text(notes);
        self.settings.fill(settings);
        self.refresh();
    }

    fn parent(&self) -> Option<Id> {
        let at = self.folder.selected() as usize;
        self.folders.get(at).copied().flatten()
    }

    fn read(&self) -> Result<Item, TreeError> {
        let mut name = self.name.text().trim().to_owned();
        let kind = match &self.connection {
            None => Kind::Folder,
            Some((host, port_row, notes)) => {
                let host = host.text();
                // Also in the form that is needed in other places.
                let host = host.trim().trim_start_matches('[').trim_end_matches(']');
                address::check_host(host)?;
                if name.is_empty() {
                    host.clone_into(&mut name);
                }
                Kind::Connection {
                    host: host.to_owned(),
                    port: port(port_row),
                    notes: text_of(notes),
                    origin: match &self.start.kind {
                        Kind::Connection { origin, .. } => origin.clone(),
                        Kind::Folder => None,
                    },
                }
            }
        };
        let item = Item {
            name,
            parent: self.parent(),
            settings: self.settings.read()?,
            kind,
        };
        item.check()?;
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
        self.settings.refresh(Above::Folder(self.parent()));
        self.settings.count_in(&self.window);
        let result = self.read();
        if let Some((host, ..)) = &self.connection {
            let is_wrong = matches!(result, Err(TreeError::Address(AddressError::BadHost)));
            show_error(host, is_wrong);
        }
        self.window.set_saving(match result {
            Ok(_) => Saving::Ready,
            // Not a mistake, only not filled in yet.
            Err(TreeError::NoName) => Saving::Later("Enter a name first"),
            Err(TreeError::Address(AddressError::MissingHost)) => {
                Saving::Later("Enter a host first")
            }
            Err(error) => Saving::Wrong(self.problem(&error)),
        });
    }

    fn problem(&self, error: &TreeError) -> Problem {
        if let Some(problem) = self.settings.problem(error) {
            return problem;
        }
        let host = self.connection.as_ref().map(|(host, ..)| host);
        let (text, widget): (_, &gtk::Widget) = match (error, host, &self.connection) {
            (TreeError::Address(AddressError::BadHost), Some(host), _) => (
                "Enter a host name or an IP address, without user name and port.".into(),
                host.upcast_ref(),
            ),
            (TreeError::Address(_), Some(host), _) => (error.to_string(), host.upcast_ref()),
            (TreeError::LongNotes, _, Some((.., notes))) => (error.to_string(), notes.upcast_ref()),
            (TreeError::IntoItself | TreeError::NoFolder, ..) => {
                (error.to_string(), self.folder.upcast_ref())
            }
            _ => (error.to_string(), self.name.upcast_ref()),
        };
        Problem {
            text,
            category: GENERAL,
            widget: widget.clone(),
        }
    }
}

/// Marks a row with a mistake.
pub fn show_error(row: &impl IsA<gtk::Widget>, is_wrong: bool) {
    if is_wrong {
        row.add_css_class("error");
    } else {
        row.remove_css_class("error");
    }
}
