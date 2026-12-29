//! The window for changing several folders and connections together.

use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use ropewalk_core::AddressError;
use ropewalk_core::bulk::{BulkEdit, Outcome};
use ropewalk_core::settings::Settings;
use ropewalk_core::tree::{Id, Tree, TreeError};

use crate::config_window::{ConfigWindow, Problem, Saving, choice_row, entry_row, group};
use crate::dialogs::{Ask, CONTINUE};
use crate::edit_dialog::{drop_down, folders, note, read_port, show_error};
use crate::safe::Safe;
use crate::settings_fields::{Above, LEAVE_UNCHANGED, Purpose, SettingsFields};
use crate::words;

struct Fields {
    window: Rc<ConfigWindow>,
    tree: Arc<Tree>,
    safe: Rc<Safe>,
    ids: Vec<Id>,
    /// Folders to choose from, after "Leave unchanged".
    folders: Vec<Option<Id>>,
    folder: gtk::DropDown,
    port: adw::EntryRow,
    settings: Rc<SettingsFields>,
}

/// `done` gets the changes to apply to these items.
pub fn new(
    tree: &Arc<Tree>,
    safe: &Rc<Safe>,
    ids: Vec<Id>,
    done: impl FnOnce(BulkEdit) + 'static,
) -> adw::Dialog {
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
    let window = ConfigWindow::new(&format!("Edit {} items", ids.len()));

    let (folders, names) = folders(tree, &ids);
    let mut folder_names = vec![LEAVE_UNCHANGED];
    folder_names.extend(names.iter().map(String::as_str));
    let fields = Rc::new_cyclic(|weak: &Weak<Fields>| Fields {
        window: window.clone(),
        tree: tree.clone(),
        safe: safe.clone(),
        ids,
        folder: drop_down(&folder_names),
        folders,
        port: entry_row("Port (empty to leave it unchanged)", ""),
        settings: SettingsFields::new(tree, safe, Purpose::Several, &Settings::default(), {
            let weak = weak.clone();
            move || {
                if let Some(fields) = weak.upgrade() {
                    fields.refresh();
                }
            }
        }),
    });
    fields.port.set_visible(connections > 0);
    let folder = choice_row("Folder", "", &fields.folder);
    let mut page = vec![
        note(&body).upcast(),
        group("", &[folder.upcast_ref(), fields.port.upcast_ref()]),
    ];
    if connections > 0 && folders_among > 0 {
        let text = "The port is only for the selected connections. Folders have none.";
        page.push(note(text).upcast());
    }
    window.add("General", "go-home-symbolic", &page);
    fields.settings.add_to(&window);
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
    window.set_focus(&fields.folder);
    window.on_answer(move |response| {
        if response == CONTINUE
            && let Ok((edit, _)) = fields.read()
        {
            done(edit);
        }
    });
    window.dialog()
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

    /// The folder that all items are in afterward, if it is the same one.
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
        self.settings.count_in(&self.window);
        let result = self.read();
        let is_bad_port = matches!(result, Err(TreeError::Address(AddressError::BadPort)));
        show_error(&self.port, is_bad_port);
        let (summary, saving) = match result {
            Ok((edit, outcome)) => (
                self.describe(&edit, &outcome),
                match outcome.items {
                    0 => Saving::Later("Nothing would change"),
                    _ => Saving::Ready,
                },
            ),
            Err(error) => (String::new(), Saving::Wrong(self.problem(&error))),
        };
        self.window.set_info(&summary);
        self.window.set_saving(saving);
    }

    fn problem(&self, error: &TreeError) -> Problem {
        self.settings.problem(error).unwrap_or_else(|| Problem {
            text: error.to_string(),
            category: 0,
            widget: match error {
                TreeError::Address(_) => self.port.clone().upcast(),
                _ => self.folder.clone().upcast(),
            },
        })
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
