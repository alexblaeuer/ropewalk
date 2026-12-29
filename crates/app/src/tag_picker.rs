//! A field for several values out of a long list. The chosen ones are shown
//! as tags that can be removed.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{glib, pango};
use ropewalk_core::inventory::Choice;

use crate::wrap::wrap_box;

pub struct TagPicker {
    pub root: gtk::Box,
    title: String,
    add: gtk::MenuButton,
    search: gtk::SearchEntry,
    /// Everything that is not chosen yet.
    names: gtk::StringList,
    /// The choices behind `names`.
    offered: RefCell<Vec<Choice>>,
    all: RefCell<Vec<Choice>>,
    tags: gtk::Box,
    chosen: RefCell<Vec<Choice>>,
    changed: Box<dyn Fn()>,
}

impl TagPicker {
    pub fn new(
        title: &str,
        note: Option<&str>,
        chosen: Vec<Choice>,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        let names = gtk::StringList::new(&[]);
        let expression = gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            gtk::Expression::NONE,
            "string",
        );
        let filter = gtk::StringFilter::builder()
            .expression(&expression)
            .match_mode(gtk::StringFilterMatchMode::Substring)
            .ignore_case(true)
            .build();
        let search = gtk::SearchEntry::new();
        search
            .bind_property("text", &filter, "search")
            .sync_create()
            .build();
        let found = gtk::FilterListModel::new(Some(names.clone()), Some(filter));
        let selection = gtk::SingleSelection::new(Some(found));
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::Middle)
                .build();
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                item.set_child(Some(&label));
            }
        });
        factory.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let text = item.item().and_downcast::<gtk::StringObject>();
            let label = item.child().and_downcast::<gtk::Label>();
            if let (Some(text), Some(label)) = (text, label) {
                label.set_label(&text.string());
                label.set_tooltip_text(Some(&text.string()));
            }
        });
        let list = gtk::ListView::builder()
            .model(&selection)
            .factory(&factory)
            .single_click_activate(true)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_width(280)
            .min_content_height(220)
            .build();
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 6);
        inside.append(&search);
        inside.append(&scrolled);
        let popover = gtk::Popover::builder().child(&inside).build();
        let add = gtk::MenuButton::builder()
            .label("Add…")
            .popover(&popover)
            .css_classes(["small"])
            .build();
        add.update_property(&[gtk::accessible::Property::Label(&format!("Add: {title}"))]);

        let head = gtk::Box::builder().spacing(8).build();
        head.append(&gtk::Label::builder().label(title).xalign(0.0).build());
        if let Some(note) = note {
            let note = gtk::Label::builder()
                .label(note)
                .css_classes(["secondary", "small"])
                .build();
            head.append(&note);
        }
        add.set_halign(gtk::Align::End);
        add.set_hexpand(true);
        head.append(&add);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
        root.add_css_class("in-row");
        root.append(&head);
        let tags = wrap_box();
        root.append(&tags);
        let picker = Rc::new(Self {
            root,
            title: title.to_owned(),
            add,
            search,
            names,
            offered: RefCell::default(),
            all: RefCell::default(),
            tags,
            chosen: RefCell::new(chosen),
            changed: Box::new(changed),
        });

        let weak = Rc::downgrade(&picker);
        popover.connect_show(move |_| {
            if let Some(picker) = weak.upgrade() {
                picker.offer();
                picker.search.set_text("");
                picker.search.grab_focus();
            }
        });
        let weak = Rc::downgrade(&picker);
        list.connect_activate(move |list, at| {
            let item = list.model().and_then(|model| model.item(at));
            if let (Some(picker), Some(item)) = (weak.upgrade(), item) {
                picker.choose(&item);
            }
        });
        // Enter in the search field takes the first match.
        let weak = Rc::downgrade(&picker);
        picker.search.connect_activate(move |_| {
            if let (Some(picker), Some(item)) = (weak.upgrade(), selection.selected_item()) {
                picker.choose(&item);
            }
        });
        picker.show();
        picker
    }

    pub fn chosen(&self) -> Vec<Choice> {
        self.chosen.borrow().clone()
    }

    /// What can be chosen, or why nothing can.
    pub fn set_all(&self, all: Result<Vec<Choice>, &str>) {
        self.add.set_sensitive(all.is_ok());
        let problem = all.as_ref().err().copied();
        self.add.set_tooltip_text(problem);
        self.all.replace(all.unwrap_or_default());
    }

    fn offer(&self) {
        let chosen = self.chosen.borrow();
        let all = self.all.borrow();
        let rest = all.iter().filter(|a| !chosen.iter().any(|c| c.id == a.id));
        let rest: Vec<_> = rest.cloned().collect();
        let names: Vec<_> = rest.iter().map(|choice| choice.name.as_str()).collect();
        self.names.splice(0, self.names.n_items(), &names);
        self.offered.replace(rest);
    }

    fn choose(self: &Rc<Self>, item: &glib::Object) {
        // By object and not by name, because two can have the same name.
        let at = (0..self.names.n_items()).find(|at| self.names.item(*at).as_ref() == Some(item));
        let choice = at.and_then(|at| self.offered.borrow().get(at as usize).cloned());
        self.add.popdown();
        if let Some(choice) = choice {
            self.chosen.borrow_mut().push(choice);
            self.show();
            (self.changed)();
        }
    }

    fn remove(self: &Rc<Self>, id: &str) {
        self.chosen.borrow_mut().retain(|choice| choice.id != id);
        self.show();
        // The button that had it is gone.
        self.add.grab_focus();
        (self.changed)();
    }

    fn show(self: &Rc<Self>) {
        while let Some(tag) = self.tags.first_child() {
            self.tags.remove(&tag);
        }
        let chosen = self.chosen.borrow();
        self.tags.set_visible(!chosen.is_empty());
        for choice in &*chosen {
            let text = gtk::Label::builder()
                .label(&choice.name)
                .ellipsize(pango::EllipsizeMode::Middle)
                .max_width_chars(28)
                .build();
            let inside = gtk::Box::builder().spacing(6).build();
            inside.append(&text);
            inside.append(&gtk::Label::new(Some("×")));
            let button = gtk::Button::builder()
                .child(&inside)
                .css_classes(["tag"])
                .tooltip_text(format!("Remove “{}”", choice.name))
                .build();
            let name = format!("Remove “{}” from {}", choice.name, self.title);
            button.update_property(&[gtk::accessible::Property::Label(&name)]);
            let (weak, id) = (Rc::downgrade(self), choice.id.clone());
            button.connect_clicked(move |_| {
                if let Some(picker) = weak.upgrade() {
                    picker.remove(&id);
                }
            });
            self.tags.append(&button);
        }
    }
}
