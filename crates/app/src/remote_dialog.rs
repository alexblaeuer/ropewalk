//! The window for the settings of a group or device on an inventory server.

use std::rc::{Rc, Weak};

use ropewalk_core::inventory::Remote;
use ropewalk_core::reach::Reach;
use ropewalk_core::settings::Settings;

use crate::config_window::{ConfigWindow, Problem, Saving};
use crate::dialogs::{Ask, CONTINUE};
use crate::safe::Safe;
use crate::settings_fields::{Above, Inherited, Purpose, SettingsFields};

struct Fields {
    window: Rc<ConfigWindow>,
    name: String,
    inherited: Inherited,
    settings: Rc<SettingsFields>,
}

/// For the group or device at this place. `done` gets its new settings.
pub fn new(
    safe: &Rc<Safe>,
    remote: &Remote,
    at: usize,
    done: impl FnOnce(Settings) + 'static,
) -> adw::Dialog {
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
    let window = ConfigWindow::new(&format!("Settings for “{name}”"));
    // It is about the settings in all categories.
    window.set_info(&body);
    let own = remote.own_settings(at).cloned();
    let fields = Rc::new_cyclic(|weak: &Weak<Fields>| Fields {
        window: window.clone(),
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
    });
    if remote.device(at).is_none() {
        let reach = Reach::remote(remote, Some(at));
        fields.settings.set_reach(reach, "device");
    }
    fields.settings.add_to(&window);
    window.set_focus(&fields.settings.first());
    fields.refresh();
    window.on_answer(move |response| {
        if response == CONTINUE
            && let Ok(settings) = fields.settings.read_for_inventory(&fields.name)
        {
            done(settings);
        }
    });
    window.dialog()
}

impl Fields {
    fn refresh(&self) {
        let above = Above::Inventory(self.inherited.clone());
        self.settings.refresh(above);
        self.settings.count_in(&self.window);
        let result = self.settings.read_for_inventory(&self.name);
        self.window.set_saving(match result {
            Ok(_) => Saving::Ready,
            Err(error) => Saving::Wrong(self.settings.problem(&error).unwrap_or_else(|| Problem {
                text: error.to_string(),
                category: 0,
                widget: self.settings.first(),
            })),
        });
    }
}
