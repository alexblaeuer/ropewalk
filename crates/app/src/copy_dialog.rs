//! The dialog for copying devices to the local tree.

use adw::prelude::*;
use ropewalk_core::inventory::CopyPlan;
use ropewalk_core::tree::{Id, Place, Tree};

use crate::dialogs::{CANCEL, CONTINUE, answer};
use crate::edit_dialog::{drop_down, folders, grid, grid_row, note, save_dialog};
use crate::words;

/// Whether there is something to ask about.
pub fn is_needed(plan: &CopyPlan) -> bool {
    plan.groups > 0 || plan.in_local > 0
}

/// `start` is where the copies go. With `is_fixed`, another folder cannot be
/// chosen. `done` gets the place, and whether groups become folders.
pub fn new(
    tree: &Tree,
    plan: &CopyPlan,
    start: Place,
    is_fixed: bool,
    done: impl FnOnce(Place, bool) + 'static,
) -> adw::AlertDialog {
    let what = words::count(plan.devices, "device");
    let mut body =
        "The copies are ordinary connections. They keep the settings made on the device \
                    itself and take all others from the folder. Later syncs do not change them."
            .to_owned();
    if is_fixed {
        let folder = start.parent.map(|id| words::full_path(tree, id));
        let folder = folder.map_or("the top level".into(), |path| format!("“{path}”"));
        body = format!("To {folder}. {body}");
    }
    let dialog = save_dialog(&format!("Copy {what} to the local inventory?"), Some(&body));
    let again = plan.in_local > 0;
    dialog.set_response_label(CONTINUE, if again { "Copy again" } else { "Copy" });
    if again {
        dialog.set_default_response(Some(CANCEL));
    }
    dialog.set_response_enabled(CONTINUE, plan.devices > 0);

    let grid = grid();
    let (ids, names) = folders(tree, &[]);
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let folder = drop_down(&names);
    let at = ids.iter().position(|id| *id == start.parent);
    folder.set_selected(at.unwrap_or(0) as u32);
    let mut rows: Vec<(&str, gtk::Widget)> = Vec::new();
    if !is_fixed {
        rows.push(("Folder", folder.clone().upcast()));
    }
    let with_folders = gtk::CheckButton::builder()
        .label("Create the groups as folders too")
        .active(true)
        .build();
    if plan.groups > 0 {
        rows.push(("", with_folders.clone().upcast()));
    }
    if again {
        let text = match plan.in_local {
            1 => "1 of them has a copy in the local inventory already. It gets another one.".into(),
            count => format!(
                "{count} of them have a copy in the local inventory already. They get another one."
            ),
        };
        let note = note(&text);
        note.set_css_classes(&["error"]);
        rows.push(("", note.upcast()));
    }
    if plan.without_address > 0 {
        let left_out = words::count(plan.without_address, "device");
        let text = format!("{left_out} without a usable address will be left out.");
        rows.push(("", note(&text).upcast()));
    }
    for (row, (text, widget)) in (0..).zip(rows) {
        grid_row(&grid, row, text, &widget);
    }
    dialog.set_extra_child(Some(&grid));
    answer(&dialog, move |response| {
        if response == CONTINUE {
            let chosen: Option<Id> = ids.get(folder.selected() as usize).copied().flatten();
            let place = if chosen == start.parent {
                start
            } else {
                Place {
                    parent: chosen,
                    before: None,
                }
            };
            done(place, with_folders.is_active());
        }
    });
    dialog
}
