//! The button in the edit windows that lists who has a nearer value for a
//! setting, so that a change does not reach them.

use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use ropewalk_core::reach::{Owner, Reach};
use ropewalk_core::rows::RowId;
use ropewalk_core::settings::Field;
use ropewalk_core::tree::Tree;

use crate::safe::Safe;
use crate::{help, icons, words};

/// More would make the list slow to open.
const SHOWN: usize = 100;
const WIDTH: i32 = 340;
const MAX_HEIGHT: i32 = 280;

/// Only for a setting that something below has a value for.
pub fn button(
    reach: &Rc<Reach>,
    field: Field,
    one: &'static str,
    tree: &Arc<Tree>,
    safe: &Rc<Safe>,
) -> gtk::MenuButton {
    let name = format!("Show what has its own value for “{}”", words::field(field));
    let button = gtk::MenuButton::builder()
        .icon_name("view-list-symbolic")
        .tooltip_text(&name)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    let (reach, tree, safe) = (reach.clone(), tree.clone(), safe.clone());
    // Each time, because the names of credentials need an open vault.
    button.set_create_popup_func(move |button| {
        button.set_popover(Some(&popover(&reach, field, one, &tree, &safe)));
    });
    button
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes([class])
        .build();
    help::show_if_cut(&label);
    label
}

fn popover(reach: &Reach, field: Field, one: &str, tree: &Tree, safe: &Safe) -> gtk::Popover {
    let found = reach.of(field);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["nearer"])
        .build();
    let title = format!("Own value for “{}”", words::field(field));
    list.update_property(&[gtk::accessible::Property::Label(&title)]);
    for (owner, count) in found.nearer.iter().take(SHOWN) {
        let value = words::setting(field, &owner.own, tree, safe);
        list.append(&row(owner, *count, one, &value, tree));
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(MAX_HEIGHT)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .width_request(WIDTH)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    content.append(&label(&title, "secondary"));
    content.append(&scrolled);
    if found.nearer.len() > SHOWN {
        let more = format!("and {} more", found.nearer.len() - SHOWN);
        content.append(&label(&more, "secondary"));
    }
    gtk::Popover::builder().child(&content).build()
}

fn row(owner: &Owner, count: usize, one: &str, value: &str, tree: &Tree) -> gtk::ListBoxRow {
    let icon = gtk::DrawingArea::new();
    icons::prepare(&icon);
    let is_folder = match &owner.id {
        RowId::Local(id) => tree.is_folder(*id),
        RowId::Group(_) | RowId::Section(_) => true,
        RowId::Device(_) => false,
    };
    let mut place = owner.path.join(" / ");
    if is_folder {
        icons::draw_folder(&icon);
        place = format!("{}, in {place}", words::count(count, one));
    } else {
        icons::draw_monitor(&icon, false);
    }
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .build();
    texts.append(&label(&owner.name, "own"));
    texts.append(&label(&place, "secondary"));
    let content = gtk::Box::builder().spacing(10).build();
    content.append(&icon);
    content.append(&texts);
    let shown = label(value, "value");
    shown.set_max_width_chars(20);
    content.append(&shown);
    let row = gtk::ListBoxRow::builder()
        .child(&content)
        .activatable(false)
        .build();
    let spoken = format!("{}: {value}, {place}", owner.name);
    row.update_property(&[gtk::accessible::Property::Label(&spoken)]);
    row
}
