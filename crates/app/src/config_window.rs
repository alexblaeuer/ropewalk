//! The frame of all configuration windows: categories on the left, the page of
//! the chosen one on the right, and a line below that is visible in each of them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::dialogs::{Ask, CANCEL, CONTINUE};

const WIDTH: i32 = 820;
const HEIGHT: i32 = 600;
const SIDEBAR_WIDTH: i32 = 215;
/// Wider rows would tear names and controls apart.
const PAGE_WIDTH: i32 = 600;

/// Why the values cannot be saved.
pub struct Problem {
    pub text: String,
    /// The place of the category, in the order in which they were added.
    pub category: usize,
    /// What has to be corrected.
    pub widget: gtk::Widget,
}

struct Category {
    name: &'static str,
    row: gtk::ListBoxRow,
    warning: gtk::Image,
}

pub struct ConfigWindow {
    dialog: adw::Dialog,
    save: gtk::Button,
    list: gtk::ListBox,
    pages: gtk::Stack,
    categories: RefCell<Vec<Category>>,
    bottom: gtk::Box,
    problem_text: gtk::Label,
    /// Goes to the category with the problem.
    go: gtk::Button,
    problem: RefCell<Option<Problem>>,
    is_saved: Rc<Cell<bool>>,
}

impl ConfigWindow {
    pub fn new(title: &str) -> Rc<Self> {
        let cancel = gtk::Button::with_label("Cancel");
        let save = gtk::Button::builder()
            .label("Save")
            .css_classes(["suggested-action"])
            .build();
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel);
        header.pack_end(&save);

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Browse)
            .css_classes(["navigation-sidebar"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label("Categories")]);
        let sidebar = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .width_request(SIDEBAR_WIDTH)
            .css_classes(["config-sidebar"])
            .build();
        // Not as large as the largest page, which may have to scroll.
        let pages = gtk::Stack::builder()
            .hhomogeneous(false)
            .vhomogeneous(false)
            .hexpand(true)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&sidebar);
        content.append(&pages);

        let problem_text = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .hexpand(true)
            .css_classes(["error"])
            .accessible_role(gtk::AccessibleRole::Alert)
            .build();
        let go = gtk::Button::new();
        let bottom = gtk::Box::builder()
            .spacing(8)
            .visible(false)
            .css_classes(["config-bottom"])
            .build();
        bottom.append(&warning_sign());
        bottom.append(&problem_text);
        bottom.append(&go);

        let view = adw::ToolbarView::builder().content(&content).build();
        view.add_top_bar(&header);
        view.add_bottom_bar(&bottom);
        let dialog = adw::Dialog::builder()
            .title(title)
            .child(&view)
            .content_width(WIDTH)
            .content_height(HEIGHT)
            .default_widget(&save)
            .build();
        let window = Rc::new(Self {
            dialog,
            save,
            list,
            pages,
            categories: RefCell::default(),
            bottom,
            problem_text,
            go,
            problem: RefCell::default(),
            is_saved: Rc::default(),
        });

        let weak = window.dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        let (weak, is_saved) = (window.dialog.downgrade(), window.is_saved.clone());
        window.save.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                is_saved.set(true);
                dialog.close();
            }
        });
        let weak = Rc::downgrade(&window);
        window.list.connect_row_selected(move |_, row| {
            if let (Some(window), Some(row)) = (weak.upgrade(), row) {
                window.show_page(row);
            }
        });
        // The arrow keys choose a category. By itself, Tab would stop at each.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (pages, header) = (window.pages.downgrade(), header.downgrade());
        keys.connect_key_pressed(move |_, key, _, _| {
            let is_moved = match key {
                gdk::Key::Tab => pages
                    .upgrade()
                    .is_some_and(|pages| pages.child_focus(gtk::DirectionType::TabForward)),
                gdk::Key::ISO_Left_Tab => header
                    .upgrade()
                    .is_some_and(|header| header.child_focus(gtk::DirectionType::TabBackward)),
                _ => false,
            };
            is_moved.into()
        });
        window.list.add_controller(keys);
        let weak = Rc::downgrade(&window);
        window.go.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                window.go_to_problem();
            }
        });
        window
    }

    /// Adds a category at the end. The first one is shown at first.
    pub fn add(&self, name: &'static str, icon: &str, content: &[gtk::Widget]) {
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(20)
            .margin_top(20)
            .margin_bottom(20)
            .margin_start(20)
            .margin_end(20)
            .build();
        for widget in content {
            page.append(widget);
        }
        let clamp = adw::Clamp::builder()
            .child(&page)
            .maximum_size(PAGE_WIDTH)
            .build();
        // Also sideways, so that large text never makes the window too wide.
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&clamp)
            .css_classes(["config-page"])
            .build();
        self.pages.add_child(&scrolled);

        let label = gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .build();
        let warning = warning_sign();
        warning.set_visible(false);
        let line = gtk::Box::builder().spacing(10).build();
        line.append(&gtk::Image::from_icon_name(icon));
        line.append(&label);
        line.append(&warning);
        let row = gtk::ListBoxRow::builder().child(&line).build();
        row.update_property(&[gtk::accessible::Property::Label(name)]);
        self.list.append(&row);
        self.categories
            .borrow_mut()
            .push(Category { name, row, warning });
        if self.list.selected_row().is_none() {
            self.list.select_row(self.list.row_at_index(0).as_ref());
        }
    }

    pub fn set_focus(&self, widget: &impl IsA<gtk::Widget>) {
        self.dialog.set_focus(Some(widget));
    }

    /// Says why the values cannot be saved, or allows saving.
    pub fn set_problem(&self, problem: Option<Problem>) {
        let at = problem.as_ref().map(|problem| problem.category);
        for (number, category) in self.categories.borrow().iter().enumerate() {
            let is_wrong = at == Some(number);
            category.warning.set_visible(is_wrong);
            let name = if is_wrong {
                format!("{}, needs a correction", category.name)
            } else {
                category.name.to_owned()
            };
            let name = gtk::accessible::Property::Label(&name);
            category.row.update_property(&[name]);
        }
        let text = problem.as_ref().map(|problem| problem.text.as_str());
        self.problem_text.set_label(text.unwrap_or_default());
        self.save.set_sensitive(text.is_none());
        self.save.set_tooltip_text(text);
        self.bottom.set_visible(text.is_some());
        self.problem.replace(problem);
        self.show_way();
    }

    /// Offers the way to the problem, unless it is on the visible page.
    fn show_way(&self) {
        let shown = self.list.selected_row();
        let categories = self.categories.borrow();
        let problem = self.problem.borrow();
        let wrong = problem.as_ref().and_then(|p| categories.get(p.category));
        let wrong = wrong.filter(|category| shown.as_ref() != Some(&category.row));
        if let Some(category) = wrong {
            self.go.set_label(&format!("Go to {}", category.name));
        }
        self.go.set_visible(wrong.is_some());
    }

    fn show_page(&self, row: &gtk::ListBoxRow) {
        let page = self.pages.pages().item(row.index().max(0) as u32);
        if let Some(page) = page.and_downcast::<gtk::StackPage>() {
            self.pages.set_visible_child(&page.child());
        }
        self.show_way();
    }

    fn go_to_problem(&self) {
        let problem = self.problem.borrow();
        let target = problem.as_ref().and_then(|problem| {
            let categories = self.categories.borrow();
            let row = categories.get(problem.category)?.row.clone();
            Some((row, problem.widget.clone()))
        });
        // Choosing a row looks at the problem again.
        drop(problem);
        if let Some((row, widget)) = target {
            self.list.select_row(Some(&row));
            widget.grab_focus();
        }
    }
}

impl Ask for Rc<ConfigWindow> {
    fn dialog(&self) -> adw::Dialog {
        self.dialog.clone()
    }

    fn on_answer(&self, callback: impl FnOnce(&str) + 'static) {
        let (is_saved, callback) = (self.is_saved.clone(), Cell::new(Some(callback)));
        self.dialog.connect_closed(move |_| {
            if let Some(callback) = callback.take() {
                callback(if is_saved.get() { CONTINUE } else { CANCEL });
            }
        });
    }
}

fn warning_sign() -> gtk::Image {
    gtk::Image::builder()
        .icon_name("dialog-warning-symbolic")
        .css_classes(["error"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// Rows in a box. Other widgets appear below it.
pub fn group(title: &str, content: &[&gtk::Widget]) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(title))
        .build();
    for widget in content {
        group.add(*widget);
    }
    group.upcast()
}

pub fn switch_row(title: &str, explanation: &str, active: bool) -> adw::SwitchRow {
    adw::SwitchRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(explanation)
        .active(active)
        .build()
}

pub fn combo_row(title: &str, explanation: &str, names: &[&str], chosen: usize) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(explanation)
        .model(&gtk::StringList::new(names))
        .build();
    row.set_selected(chosen as u32);
    row
}
