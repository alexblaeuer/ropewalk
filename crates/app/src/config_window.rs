//! The frame of all configuration windows: categories on the left, the page of
//! the chosen one on the right, and a line below that is visible in each of them.
//! With only one category, there is no list of them.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::dialogs::{Ask, CANCEL, CONTINUE};
use crate::help;

const WIDTH: i32 = 820;
const HEIGHT: i32 = 600;
const SIDEBAR_WIDTH: i32 = 215;
/// Wider rows would tear names and controls apart.
const PAGE_WIDTH: i32 = 600;
/// Leaves room for the name of the setting.
const MAX_VALUE_CHARS: i32 = 40;
/// About five lines.
const INFO_HEIGHT: i32 = 100;

/// Whether the values can be saved.
pub enum Saving {
    Ready,
    /// Not a mistake, only not filled in yet. The text says what to do.
    Later(&'static str),
    Wrong(Problem),
}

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
    /// A few words, for example how many settings are set here.
    remark: gtk::Label,
}

impl Category {
    /// Tells screen readers what the row shows.
    fn speak(&self) {
        let mut name = self.name.to_owned();
        let remark = self.remark.label();
        if !remark.is_empty() {
            name += &format!(", {remark}");
        }
        if self.warning.get_visible() {
            name += ", needs a correction";
        }
        self.row
            .update_property(&[gtk::accessible::Property::Label(&name)]);
    }
}

pub struct ConfigWindow {
    dialog: adw::Dialog,
    save: gtk::Button,
    list: gtk::ListBox,
    sidebar: gtk::ScrolledWindow,
    /// Always visible below the page.
    footer: gtk::Box,
    pages: gtk::Stack,
    categories: RefCell<Vec<Category>>,
    /// Titles in the list, each with the place of the category below it.
    headings: RefCell<Vec<(usize, &'static str)>>,
    bottom: gtk::Box,
    /// What the values mean, for example what will change.
    info: gtk::Label,
    /// The line with the problem.
    warning: gtk::Box,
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
            .visible(false)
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
        // In the middle, also without the button.
        let warning = gtk::Box::builder().spacing(8).vexpand(true).build();
        warning.append(&warning_sign());
        warning.append(&problem_text);
        warning.append(&go);
        let info = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .hexpand(true)
            .build();
        // A long text must not take the place of the page.
        let info_view = gtk::ScrolledWindow::builder()
            .child(&info)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(INFO_HEIGHT)
            .vexpand(true)
            .valign(gtk::Align::Center)
            .build();
        info.bind_property("visible", &info_view, "visible")
            .sync_create()
            .build();
        let bottom = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .vexpand(false)
            .css_classes(["config-bottom"])
            .build();
        bottom.append(&info_view);
        bottom.append(&warning);

        content.set_vexpand(true);
        // Not a bottom bar of the view, which cuts off text of several lines.
        let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
        all.append(&content);
        let footer = gtk::Box::builder()
            .visible(false)
            .css_classes(["config-bottom"])
            .build();
        all.append(&footer);
        all.append(&bottom);
        let view = adw::ToolbarView::builder().content(&all).build();
        view.add_top_bar(&header);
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
            sidebar,
            footer,
            pages,
            categories: RefCell::default(),
            headings: RefCell::default(),
            bottom,
            info,
            warning,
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
        let weak = Rc::downgrade(&window);
        window.list.set_header_func(move |row, _| {
            let Some(window) = weak.upgrade() else { return };
            let headings = window.headings.borrow();
            let mut headings = headings.iter();
            let heading = headings.find(|(at, _)| row.index() == *at as i32);
            // Not again, because this is called often.
            if let (Some((_, text)), None) = (heading, row.header()) {
                let label = gtk::Label::builder()
                    .label(*text)
                    .xalign(0.0)
                    .css_classes(["secondary", "small", "config-heading"])
                    .build();
                row.set_header(Some(&label));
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
        window.set_info("");
        window.set_saving(Saving::Ready);
        window
    }

    /// Puts a title above the category that is added next.
    pub fn start_section(&self, title: &'static str) {
        let place = self.categories.borrow().len();
        self.headings.borrow_mut().push((place, title));
    }

    /// For a window with little in it.
    pub fn set_size(&self, width: i32, height: i32) {
        self.dialog.set_content_width(width);
        self.dialog.set_content_height(height);
    }

    /// Shows something below the page, which does not scroll away.
    pub fn set_footer(&self, widget: &impl IsA<gtk::Widget>) {
        self.footer.append(widget);
        self.footer.set_visible(true);
    }

    pub fn set_save_label(&self, text: &str) {
        self.save.set_label(text);
    }

    /// Adds a category at the end and returns its place. The first one is shown
    /// at first.
    pub fn add(&self, name: &'static str, icon: &str, content: &[gtk::Widget]) -> usize {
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
        let remark = gtk::Label::builder()
            .css_classes(["secondary", "small"])
            .build();
        line.append(&label);
        line.append(&remark);
        line.append(&warning);
        let row = gtk::ListBoxRow::builder().child(&line).build();
        row.update_property(&[gtk::accessible::Property::Label(name)]);
        self.list.append(&row);
        let place = self.categories.borrow().len();
        self.categories.borrow_mut().push(Category {
            name,
            row,
            warning,
            remark,
        });
        self.sidebar.set_visible(place > 0);
        if self.list.selected_row().is_none() {
            self.list.select_row(self.list.row_at_index(0).as_ref());
        }
        place
    }

    /// Shows a few words next to the name of a category.
    pub fn set_remark(&self, category: usize, text: &str) {
        if let Some(category) = self.categories.borrow().get(category) {
            category.remark.set_label(text);
            category.speak();
        }
    }

    /// Shows a text in the line at the bottom, in all categories.
    pub fn set_info(&self, text: &str) {
        self.info.set_label(text);
        self.info.set_visible(!text.is_empty());
        self.show_bottom();
    }

    fn show_bottom(&self) {
        let has_problem = self.problem.borrow().is_some();
        self.warning.set_visible(has_problem);
        self.bottom
            .set_visible(has_problem || !self.info.label().is_empty());
    }

    pub fn set_focus(&self, widget: &impl IsA<gtk::Widget>) {
        self.dialog.set_focus(Some(widget));
    }

    pub fn set_saving(&self, saving: Saving) {
        self.save.set_sensitive(matches!(saving, Saving::Ready));
        let (help, problem) = match saving {
            Saving::Ready => (None, None),
            Saving::Later(text) => (Some(text.to_owned()), None),
            Saving::Wrong(problem) => (Some(problem.text.clone()), Some(problem)),
        };
        self.save.set_tooltip_text(help.as_deref());
        let at = problem.as_ref().map(|problem| problem.category);
        for (number, category) in self.categories.borrow().iter().enumerate() {
            category.warning.set_visible(at == Some(number));
            // In its place, so that the list does not get wider.
            category.remark.set_visible(at != Some(number));
            category.speak();
        }
        let text = problem.as_ref().map(|problem| problem.text.as_str());
        self.problem_text.set_label(text.unwrap_or_default());
        self.problem.replace(problem);
        self.show_bottom();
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
    explained_group(title, "", content)
}

pub fn explained_group(title: &str, explanation: &str, content: &[&gtk::Widget]) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(title))
        .description(glib::markup_escape_text(explanation))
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

/// A row with a list to choose from. The lists of `adw::ComboRow` have no search
/// in libadwaita 1.5.
pub fn choice_row(title: &str, explanation: &str, list: &gtk::DropDown) -> adw::ActionRow {
    show_as_value(list);
    list.update_property(&[gtk::accessible::Property::Label(title)]);
    control_row(title, explanation, list)
}

/// Gives a list the look of the value in a row.
pub fn show_as_value(list: &gtk::DropDown) {
    // Only for the chosen value. The open list keeps its usual look.
    list.set_list_factory(list.factory().as_ref());
    list.set_factory(Some(&value_factory()));
    list.set_valign(gtk::Align::Center);
    list.add_css_class("value");
}

/// A long value is cut off, and shown in full as a help text.
fn value_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let label = gtk::Label::builder()
                .xalign(1.0)
                .max_width_chars(MAX_VALUE_CHARS)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            help::show_if_cut(&label);
            item.set_child(Some(&label));
        }
    });
    factory.connect_bind(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>()
            && let Some(text) = item.item().and_downcast::<gtk::StringObject>()
            && let Some(label) = item.child().and_downcast::<gtk::Label>()
        {
            label.set_label(&text.string());
        }
    });
    factory
}

/// A row with any control on the right. The control has the keyboard, not the
/// row, so that there is only one stop.
pub fn control_row(
    title: &str,
    explanation: &str,
    control: &impl IsA<gtk::Widget>,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(explanation)
        .focusable(false)
        .activatable_widget(control)
        .build();
    row.add_suffix(control);
    row
}

/// A row that consists of one large control.
pub fn wide_row(control: &impl IsA<gtk::Widget>) -> adw::PreferencesRow {
    adw::PreferencesRow::builder()
        .child(control)
        .activatable(false)
        .focusable(false)
        .build()
}

pub fn entry_row(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder()
        .use_markup(false)
        .title(title)
        .text(text)
        .activates_default(true)
        .build()
}

/// Enter saves here too.
pub fn number_row(
    title: &str,
    explanation: &str,
    value: f64,
    range: Range<f64>,
    step: f64,
) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(range.start, range.end, step);
    row.set_title(title);
    row.set_subtitle(explanation);
    row.set_value(value);
    let mut inner = row.delegate();
    while let Some(editable) = inner {
        if let Some(text) = editable.downcast_ref::<gtk::Text>() {
            text.set_activates_default(true);
        }
        inner = editable.delegate();
    }
    row
}

/// A number that was typed just now counts too.
pub fn number(row: &adw::SpinRow) -> f64 {
    row.update();
    row.value()
}
