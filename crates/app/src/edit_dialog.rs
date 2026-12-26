//! The dialog for a new or existing folder or connection.

use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use ropewalk_core::template::Template;
use ropewalk_core::tree::{Id, Item, Kind, Tree, TreeError};
use ropewalk_core::{AddressError, address};

use crate::dialogs::{CANCEL, CONTINUE, answer};
use crate::safe::Safe;
use crate::settings_fields::{Above, Purpose, SettingsFields, WHEN_IT_APPLIES};
use crate::words;

struct Fields {
    dialog: adw::AlertDialog,
    /// The item to edit, or `None` for a new one.
    id: Option<Id>,
    /// As it was when the dialog opened.
    start: Item,
    tree: Arc<Tree>,
    grid: gtk::Grid,
    /// "None" and all templates, for a new connection.
    template: gtk::DropDown,
    templates: Vec<Template>,
    name: gtk::Entry,
    /// Host, port and notes of a connection.
    connection: Option<(gtk::Entry, gtk::Entry, gtk::TextView)>,
    /// Folders to choose from, in the order of the list.
    folders: Vec<Option<Id>>,
    folder: gtk::DropDown,
    settings: Rc<SettingsFields>,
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
    let dialog = save_dialog(heading, remark);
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
        dialog: dialog.clone(),
        id,
        tree: tree.clone(),
        grid: grid(),
        template,
        name: entry(&item.name),
        connection: match &item.kind {
            Kind::Folder => None,
            Kind::Connection {
                host, port, notes, ..
            } => Some((entry(host), entry(&port.to_string()), text_view(notes))),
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
        error: error_label(),
        templates,
        start: item,
    });
    let parent = fields.start.parent;
    let folder = fields.folders.iter().position(|id| *id == parent);
    fields.folder.set_selected(folder.unwrap_or(0) as u32);
    fields.arrange();
    fields.follow_changes();
    fields.refresh();
    dialog.set_extra_child(Some(&with_footer(&fields.grid, &[&fields.error])));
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

/// Fields that scroll in a small window. What is below them stays visible.
pub fn with_footer(grid: &gtk::Grid, footer: &[&gtk::Label]) -> gtk::Box {
    // Room for the focus outline and the scroll bar.
    grid.set_margin_start(2);
    grid.set_margin_end(12);
    let fields = gtk::ScrolledWindow::builder()
        .child(grid)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .min_content_height(120)
        .vexpand(true)
        .build();
    let all = gtk::Box::new(gtk::Orientation::Vertical, 8);
    all.append(&fields);
    for label in footer {
        all.append(*label);
    }
    all
}

pub fn error_label() -> gtk::Label {
    let label = note("");
    label.set_css_classes(&["error"]);
    label
}

/// From 1 to 65535.
pub fn read_port(entry: &gtk::Entry) -> Result<u16, AddressError> {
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

pub fn scrolled(view: &gtk::TextView) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(view)
        .min_content_height(64)
        .max_content_height(64)
        .has_frame(true)
        .build()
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
    fn arrange(&self) {
        let mut rows: Vec<(&str, gtk::Widget)> = Vec::new();
        if !self.templates.is_empty() {
            rows.push(("Start from template", self.template.clone().upcast()));
        }
        rows.push(("Name", self.name.clone().upcast()));
        if let Some((host, port, _)) = &self.connection {
            self.name.set_placeholder_text(Some("Same as host"));
            host.set_placeholder_text(Some("Name or IP address"));
            rows.push(("Host", host.clone().upcast()));
            rows.push(("Port", port.clone().upcast()));
        }
        rows.push(("Folder", self.folder.clone().upcast()));
        rows.extend(self.settings.rows());
        if let Some((_, _, notes)) = &self.connection {
            rows.push(("Notes", scrolled(notes).upcast()));
            notes.update_property(&[gtk::accessible::Property::Label("Notes")]);
        }
        rows.push(("", note(WHEN_IT_APPLIES).upcast()));
        for (row, (text, widget)) in (0..).zip(rows) {
            grid_row(&self.grid, row, text, &widget);
        }
    }

    fn follow_changes(self: &Rc<Self>) {
        let mut entries = vec![&self.name];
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
        let (Some((_, port_entry, notes_view)), Kind::Connection { port, notes, .. }) =
            (&self.connection, &self.start.kind)
        else {
            return;
        };
        let at = (self.template.selected() as usize).checked_sub(1);
        let (port, notes, settings) = match at.and_then(|at| self.templates.get(at)) {
            Some(template) => (template.port, &template.notes, &template.settings),
            None => (*port, notes, &self.start.settings),
        };
        port_entry.set_text(&port.to_string());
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
            Some((host, port, notes)) => {
                let host = host.text();
                // Also in the form that is needed in other places.
                let host = host.trim().trim_start_matches('[').trim_end_matches(']');
                address::check_host(host)?;
                if name.is_empty() {
                    host.clone_into(&mut name);
                }
                Kind::Connection {
                    host: host.to_owned(),
                    port: read_port(port)?,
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
