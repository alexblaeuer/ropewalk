//! The dialog for changing several folders and connections together.

use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use ropewalk_core::bulk::{BulkEdit, Outcome};
use ropewalk_core::settings::Settings;
use ropewalk_core::tree::{Id, Tree, TreeError};

use crate::dialogs::{CONTINUE, answer};
use crate::edit_dialog::{
    drop_down, entry, error_label, folders, grid, grid_row, note, read_port, save_dialog,
    with_footer,
};
use crate::safe::Safe;
use crate::settings_fields::{Above, LEAVE_UNCHANGED, Purpose, SettingsFields, WHEN_IT_APPLIES};
use crate::words;

struct Fields {
    dialog: adw::AlertDialog,
    tree: Arc<Tree>,
    safe: Rc<Safe>,
    ids: Vec<Id>,
    grid: gtk::Grid,
    /// Folders to choose from, after "Leave unchanged".
    folders: Vec<Option<Id>>,
    folder: gtk::DropDown,
    port: gtk::Entry,
    settings: Rc<SettingsFields>,
    /// What will change on how many items.
    summary: gtk::Label,
    error: gtk::Label,
}

/// `done` gets the changes to apply to these items.
pub fn new(
    tree: &Arc<Tree>,
    safe: &Rc<Safe>,
    ids: Vec<Id>,
    done: impl FnOnce(BulkEdit) + 'static,
) -> adw::AlertDialog {
    let folders_among = ids.iter().filter(|id| tree.is_folder(**id)).count();
    let connections = ids.len() - folders_among;
    let mut kinds = Vec::new();
    if folders_among > 0 {
        kinds.push(words::count(folders_among, "folder"));
    }
    if connections > 0 {
        kinds.push(words::count(connections, "connection"));
    }
    let mut body = format!("{} selected.", kinds.join(" and "));
    if folders_among > 0 {
        body += " What is inside a folder is not changed itself, but it can inherit new settings.";
    }
    let dialog = save_dialog(&format!("Edit {} items", ids.len()), Some(&body));

    let (folders, names) = folders(tree, &ids);
    let mut folder_names = vec![LEAVE_UNCHANGED];
    folder_names.extend(names.iter().map(String::as_str));
    let fields = Rc::new_cyclic(|weak: &Weak<Fields>| Fields {
        dialog: dialog.clone(),
        tree: tree.clone(),
        safe: safe.clone(),
        ids,
        grid: grid(),
        folder: drop_down(&folder_names),
        folders,
        port: entry(""),
        settings: SettingsFields::new(tree, safe, Purpose::Several, &Settings::default(), {
            let weak = weak.clone();
            move || {
                if let Some(fields) = weak.upgrade() {
                    fields.refresh();
                }
            }
        }),
        summary: note(""),
        error: error_label(),
    });
    fields.port.set_placeholder_text(Some(LEAVE_UNCHANGED));
    fields.port.set_visible(connections > 0);
    let port_note = note("Only for the selected connections. Folders have no port.");
    port_note.set_visible(connections > 0 && folders_among > 0);
    fields.summary.remove_css_class("secondary");
    let mut rows: Vec<(&str, gtk::Widget)> = vec![
        ("Folder", fields.folder.clone().upcast()),
        ("Port", fields.port.clone().upcast()),
        ("", port_note.upcast()),
    ];
    rows.extend(fields.settings.rows());
    rows.push(("", note(WHEN_IT_APPLIES).upcast()));
    for (row, (text, widget)) in (0..).zip(rows) {
        grid_row(&fields.grid, row, text, &widget);
    }
    let weak = Rc::downgrade(&fields);
    fields.port.connect_changed(move |_| {
        if let Some(fields) = weak.upgrade() {
            fields.refresh();
        }
    });
    let weak = Rc::downgrade(&fields);
    fields.folder.connect_selected_notify(move |_| {
        if let Some(fields) = weak.upgrade() {
            fields.refresh();
        }
    });
    fields.refresh();
    let content = with_footer(&fields.grid, &[&fields.summary, &fields.error]);
    dialog.set_extra_child(Some(&content));
    dialog.set_focus(Some(&fields.folder));
    answer(&dialog, move |response| {
        if response == CONTINUE
            && let Ok((edit, _)) = fields.read()
        {
            done(edit);
        }
    });
    dialog
}

impl Fields {
    /// The chosen folder, or `None` to leave it unchanged.
    fn parent(&self) -> Option<Option<Id>> {
        let at = (self.folder.selected() as usize).checked_sub(1)?;
        self.folders.get(at).copied()
    }

    /// What to change, and what that does.
    fn read(&self) -> Result<(BulkEdit, Outcome), TreeError> {
        let port = match self.port.text().trim() {
            "" => None,
            _ => Some(read_port(&self.port)?),
        };
        let edit = BulkEdit {
            folder: self.parent(),
            port,
            fields: self.settings.chosen(),
            values: self.settings.read()?,
        };
        let mut after = Tree::clone(&self.tree);
        let outcome = edit.apply(&mut after, &self.ids)?;
        after.check_jumps(&self.tree)?;
        Ok((edit, outcome))
    }

    /// The folder that all items are in afterwards, if it is the same one.
    fn above(&self) -> Above {
        if let Some(parent) = self.parent() {
            // Items inside a selected folder stay there.
            if self.tree.outermost(&self.ids).len() == self.ids.len() {
                return Above::Folder(parent);
            }
            return Above::Unknown;
        }
        let mut parents = self
            .ids
            .iter()
            .map(|id| self.tree.get(*id).and_then(|item| item.parent));
        match parents.next() {
            Some(first) if parents.all(|parent| parent == first) => Above::Folder(first),
            _ => Above::Unknown,
        }
    }

    fn refresh(&self) {
        self.settings.refresh(self.above());
        let (summary, error, possible) = match self.read() {
            Ok((edit, outcome)) => (
                self.describe(&edit, &outcome),
                String::new(),
                outcome.items > 0,
            ),
            Err(error) => (String::new(), error.to_string(), false),
        };
        self.dialog.set_response_enabled(CONTINUE, possible);
        for (label, text) in [(&self.summary, summary), (&self.error, error)] {
            label.set_visible(!text.is_empty());
            label.set_label(&text);
        }
    }

    fn describe(&self, edit: &BulkEdit, outcome: &Outcome) -> String {
        if edit.is_empty() {
            return "No changes yet.".into();
        }
        let line = |name: &str, value: &str, count: usize, one: &str| match count {
            0 => format!("{name}: {value}, as it is already"),
            _ => format!("{name}: {value}, on {}", words::count(count, one)),
        };
        let mut lines = Vec::new();
        if let Some(parent) = edit.folder {
            let name = match parent {
                Some(id) => words::full_path(&self.tree, id),
                None => "top level".into(),
            };
            lines.push(line("Folder", &name, outcome.folder, "item"));
        }
        if let Some(port) = edit.port {
            lines.push(line("Port", &port.to_string(), outcome.port, "connection"));
        }
        for (field, count) in &outcome.fields {
            let value = words::setting(*field, &edit.values, &self.tree, &self.safe);
            lines.push(line(words::field(*field), &value, *count, "item"));
        }
        lines.push(format!(
            "In total, {} of {} selected items will change.",
            outcome.items,
            self.ids.len()
        ));
        lines.join("\n")
    }
}
