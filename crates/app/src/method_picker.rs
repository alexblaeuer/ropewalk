//! Check boxes for the SSH methods that a session may use.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use ropewalk_core::algorithms::{METHODS, Method, Purpose, Selection, Strength};

use crate::words;

pub struct MethodPicker {
    pub root: gtk::Box,
    checks: Vec<(&'static Method, gtk::CheckButton)>,
    /// One for each purpose, with a summary as its title.
    parts: Vec<(Purpose, gtk::Expander)>,
    /// While all are set together.
    is_filling: Cell<bool>,
    changed: Box<dyn Fn()>,
}

impl MethodPicker {
    /// Starts with what is usual. `changed` is called after each change by the
    /// user.
    pub fn new(changed: impl Fn() + 'static) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let picker = Rc::new_cyclic(|weak: &Weak<Self>| {
            let (mut checks, mut parts) = (Vec::new(), Vec::new());
            for purpose in Purpose::ALL {
                let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
                list.set_margin_start(12);
                for method in METHODS.iter().filter(|m| m.purpose == purpose) {
                    let check = check_button(method);
                    let weak = weak.clone();
                    check.connect_toggled(move |_| {
                        if let Some(picker) = weak.upgrade()
                            && !picker.is_filling.get()
                        {
                            picker.show_counts();
                            (picker.changed)();
                        }
                    });
                    list.append(&check);
                    checks.push((method, check));
                }
                let part = gtk::Expander::builder().child(&list).build();
                root.append(&part);
                parts.push((purpose, part));
            }
            Self {
                root,
                checks,
                parts,
                is_filling: Cell::default(),
                changed: Box::new(changed),
            }
        });
        picker.choose(&Selection::from_strength(Strength::default()));
        picker
    }

    pub fn choose(&self, selection: &Selection) {
        self.is_filling.set(true);
        for (method, check) in &self.checks {
            check.set_active(selection.contains(method));
        }
        self.is_filling.set(false);
        self.show_counts();
    }

    pub fn chosen(&self) -> Selection {
        Selection::new(|method| {
            let mut checks = self.checks.iter();
            checks.any(|(other, check)| *other == method && check.is_active())
        })
    }

    fn show_counts(&self) {
        for (purpose, part) in &self.parts {
            let of = self.checks.iter().filter(|(m, _)| m.purpose == *purpose);
            let active = of.clone().filter(|(_, check)| check.is_active());
            let count = |strength| {
                let active = active.clone();
                active.filter(|(m, _)| m.strength == strength).count()
            };
            let (all, allowed) = (of.count(), active.clone().count());
            let mut text = format!("{}: {allowed} of {all}", words::purpose(*purpose));
            text += &words::outdated(count(Strength::Weak), count(Strength::Insecure));
            part.set_label(Some(&text));
        }
    }
}

fn check_button(method: &Method) -> gtk::CheckButton {
    let label = |text: &str| gtk::Label::builder().label(text).xalign(0.0).build();
    let line = gtk::Box::builder().spacing(8).build();
    let name = label(method.name);
    name.set_hexpand(true);
    line.append(&name);
    let strength = label(method.strength.name());
    strength.add_css_class(match method.strength {
        Strength::Strong | Strength::Acceptable => "secondary",
        Strength::Weak | Strength::Insecure => "error",
    });
    line.append(&strength);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&line);
    let mut spoken = format!("{}, {}", method.name, method.strength.name());
    if !method.remark.is_empty() {
        let remark = label(method.remark);
        remark.add_css_class("secondary");
        content.append(&remark);
        spoken += &format!(", {}", method.remark);
    }
    content.set_hexpand(true);
    let check = gtk::CheckButton::builder().child(&content).build();
    check.update_property(&[gtk::accessible::Property::Label(&spoken)]);
    check
}
