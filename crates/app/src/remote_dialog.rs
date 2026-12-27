//! The dialog for the settings of a group or device on an inventory server.

use std::rc::{Rc, Weak};

use adw::prelude::*;
use ropewalk_core::inventory::Remote;
use ropewalk_core::settings::Settings;

use crate::dialogs::{CONTINUE, answer};
use crate::edit_dialog::{error_label, grid, grid_row, note, save_dialog, with_footer};
use crate::safe::Safe;
use crate::settings_fields::{Above, Inherited, Purpose, SettingsFields, WHEN_IT_APPLIES};

struct Fields {
    dialog: adw::AlertDialog,
    name: String,
    inherited: Inherited,
    settings: Rc<SettingsFields>,
    error: gtk::Label,
}

/// For the group or device at this place. `done` gets its new settings.
pub fn new(
    safe: &Rc<Safe>,
    remote: &Remote,
    at: usize,
    done: impl FnOnce(Settings) + 'static,
) -> adw::AlertDialog {
    let (name, server) = (remote.name(at), &remote.server);
    let source = safe.library.sources.get(&server.source);
    let source = source.map_or("the server", |source| source.name());
    let body = if remote.device(at).is_some() {
        format!(
            "Stored in Ropewalk only and never sent to {source}. These settings apply to this \
             device only and win over those of its groups. Its name, address and place stay \
             managed in {source}."
        )
    } else {
        format!(
            "Stored in Ropewalk only and never sent to {source}. These settings apply to the \
             devices in this group, wherever it appears in “{}”.",
            server.name
        )
    };
    let dialog = save_dialog(&format!("Settings for “{name}”"), Some(&body));
    let own = remote.own_settings(at).cloned();
    let fields = Rc::new_cyclic(|weak: &Weak<Fields>| Fields {
        dialog: dialog.clone(),
        name,
        inherited: Inherited::new(remote, at),
        settings: SettingsFields::new(
            &safe.library.tree(),
            safe,
            Purpose::Inventory,
            &own.unwrap_or_default(),
            {
                let weak = weak.clone();
                move || {
                    if let Some(fields) = weak.upgrade() {
                        fields.refresh();
                    }
                }
            },
        ),
        error: error_label(),
    });
    let grid = grid();
    let mut rows = fields.settings.rows();
    let first = rows.first().map(|(_, widget)| widget.clone());
    rows.push(("", note(WHEN_IT_APPLIES).upcast()));
    for (row, (text, widget)) in (0..).zip(rows) {
        grid_row(&grid, row, text, &widget);
    }
    dialog.set_extra_child(Some(&with_footer(&grid, &[&fields.error])));
    dialog.set_focus(first.as_ref());
    fields.refresh();
    answer(&dialog, move |response| {
        if response == CONTINUE
            && let Ok(settings) = fields.settings.read_for_inventory(&fields.name)
        {
            done(settings);
        }
    });
    dialog
}

impl Fields {
    fn refresh(&self) {
        let above = Above::Inventory(self.inherited.clone());
        self.settings.refresh(above);
        let result = self.settings.read_for_inventory(&self.name);
        self.dialog.set_response_enabled(CONTINUE, result.is_ok());
        let text = result.err().map(|error| error.to_string());
        self.error.set_visible(text.is_some());
        self.error.set_label(&text.unwrap_or_default());
    }
}
