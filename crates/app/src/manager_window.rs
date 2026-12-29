//! The frame of the windows that manage a list, for example of credentials: the
//! list in the middle and the buttons for it below.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::pango;
use ropewalk_core::tree::Id;

use crate::dialogs::{Ask, CANCEL};
use crate::edit_dialog::note;
use crate::help;

const WIDTH: i32 = 600;
const HEIGHT: i32 = 520;

/// One entry of the list.
pub struct Item {
    pub id: Id,
    pub title: String,
    /// What is known of it, below the title.
    pub lines: Vec<String>,
}

pub struct ManagerWindow {
    dialog: adw::Dialog,
    page: gtk::Box,
    list: gtk::ListBox,
    ids: RefCell<Vec<Id>>,
    buttons: gtk::Box,
    /// The buttons that do something with the selected entry.
    for_selected: RefCell<Vec<gtk::Button>>,
}

impl ManagerWindow {
    pub fn new(title: &str, explanation: &str, empty: &str) -> Rc<Self> {
        let close = gtk::Button::with_label("Close");
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&close);

        let empty = note(empty);
        empty.set_margin_top(24);
        empty.set_margin_bottom(24);
        empty.set_xalign(0.5);
        let list = gtk::ListBox::builder()
            .css_classes(["boxed-list", "credentials"])
            .activate_on_single_click(false)
            // The text for an empty list counts as the last row, so the real one
            // has no round corners by itself.
            .overflow(gtk::Overflow::Hidden)
            .build();
        list.set_placeholder(Some(&empty));
        list.update_property(&[gtk::accessible::Property::Label(title)]);
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(20)
            .margin_top(20)
            .margin_bottom(20)
            .margin_start(20)
            .margin_end(20)
            .build();
        page.append(&note(explanation));
        page.append(&list);
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&page)
            .vexpand(true)
            .css_classes(["config-page"])
            .build();
        // Always visible, also below a long list.
        let buttons = gtk::Box::builder()
            .spacing(6)
            .css_classes(["config-bottom"])
            .build();
        let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
        all.append(&scrolled);
        all.append(&buttons);
        let view = adw::ToolbarView::builder().content(&all).build();
        view.add_top_bar(&header);
        let dialog = adw::Dialog::builder()
            .title(title)
            .child(&view)
            .content_width(WIDTH)
            .content_height(HEIGHT)
            .build();

        let weak = dialog.downgrade();
        close.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        let window = Rc::new(Self {
            dialog,
            page,
            list,
            ids: RefCell::default(),
            buttons,
            for_selected: RefCell::default(),
        });
        let weak = Rc::downgrade(&window);
        window.list.connect_row_selected(move |_, _| {
            if let Some(window) = weak.upgrade() {
                window.enable();
            }
        });
        window
    }

    pub fn add_button(&self, label: &str, run: impl Fn() + 'static) {
        let button = gtk::Button::with_label(label);
        button.connect_clicked(move |_| run());
        self.buttons.append(&button);
    }

    /// A button that can only be used while an entry is selected.
    pub fn add_button_for_selected(&self, label: &str, run: impl Fn() + 'static) {
        self.add_button(label, run);
        let button = self.buttons.last_child().and_downcast();
        self.for_selected.borrow_mut().extend(button);
        self.enable();
    }

    /// For a double-click or Enter on an entry.
    pub fn on_open(&self, run: impl Fn() + 'static) {
        self.list.connect_row_activated(move |_, _| run());
    }

    /// Adds something below the list.
    pub fn append(&self, widget: &impl IsA<gtk::Widget>) {
        self.page.append(widget);
    }

    pub fn selected(&self) -> Option<Id> {
        let row = self.list.selected_row()?;
        self.ids.borrow().get(row.index() as usize).copied()
    }

    fn enable(&self) {
        let is_selected = self.list.selected_row().is_some();
        for button in &*self.for_selected.borrow() {
            button.set_sensitive(is_selected);
        }
    }

    /// Shows these entries and selects this one, or the first one.
    pub fn show(&self, items: Vec<Item>, select: Option<Id>) {
        // Not `remove_all`, which also removes the text for an empty list.
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        self.ids.replace(items.iter().map(|item| item.id).collect());
        let at = items.iter().position(|item| Some(item.id) == select);
        for item in items {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .build();
            let lines = item.lines.into_iter().map(|line| (line, "secondary"));
            for (text, class) in [(item.title, "title")].into_iter().chain(lines) {
                let label = gtk::Label::builder()
                    .label(text)
                    .xalign(0.0)
                    // Both ends of a path say something.
                    .ellipsize(pango::EllipsizeMode::Middle)
                    .css_classes([class])
                    .build();
                help::show_if_cut(&label);
                row.append(&label);
            }
            self.list.append(&row);
        }
        let row = self.list.row_at_index(at.unwrap_or(0) as i32);
        self.list.select_row(row.as_ref());
        self.enable();
    }

    /// The selected entry, or the first button if there is none.
    fn first(&self) -> Option<gtk::Widget> {
        let row = self.list.selected_row().and_upcast();
        row.or_else(|| self.buttons.first_child())
    }

    /// The row and the button that had the keyboard may be gone. Without a
    /// focus, Escape would not close the window.
    pub fn grab_focus(&self) {
        if let Some(widget) = self.first() {
            widget.grab_focus();
        }
    }
}

impl Ask for Rc<ManagerWindow> {
    fn dialog(&self) -> adw::Dialog {
        self.dialog.set_focus(self.first().as_ref());
        self.dialog.clone()
    }

    fn on_answer(&self, callback: impl FnOnce(&str) + 'static) {
        let callback = Cell::new(Some(callback));
        self.dialog.connect_closed(move |_| {
            if let Some(callback) = callback.take() {
                callback(CANCEL);
            }
        });
    }
}
