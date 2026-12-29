//! The frame of the windows that manage a list, for example of credentials: a
//! button to add an entry at the top, and one row for each entry, with a menu.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use ropewalk_core::tree::Id;

use crate::dialogs::{Ask, CANCEL};
use crate::edit_dialog::note;

const WIDTH: i32 = 600;
const HEIGHT: i32 = 520;
/// The group of the actions in the menus.
const GROUP: &str = "manager";

/// One entry of the list.
pub struct Item {
    pub id: Id,
    pub title: String,
    /// What is known of it, below the title.
    pub lines: Vec<String>,
}

struct Row {
    id: Id,
    row: adw::ActionRow,
    menu: gtk::MenuButton,
}

impl Row {
    fn set_texts(&self, item: &Item) {
        self.row.set_title(&item.title);
        self.row.set_subtitle(&item.lines.join("\n"));
        let name = format!("More for “{}”", item.title);
        self.menu
            .update_property(&[gtk::accessible::Property::Label(&name)]);
    }
}

/// An entry of the menu that each row has.
struct Command {
    label: &'static str,
    run: Rc<dyn Fn(Id)>,
}

pub struct ManagerWindow {
    dialog: adw::Dialog,
    header: adw::HeaderBar,
    page: gtk::Box,
    list: gtk::ListBox,
    rows: RefCell<Vec<Row>>,
    commands: RefCell<Vec<Command>>,
    add: RefCell<Option<gtk::Widget>>,
}

impl ManagerWindow {
    pub fn new(title: &str, explanation: &str, empty: &str) -> Rc<Self> {
        let header = adw::HeaderBar::new();
        let empty = note(empty);
        empty.set_margin_top(24);
        empty.set_margin_bottom(24);
        empty.set_xalign(0.5);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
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
        let view = adw::ToolbarView::builder().content(&scrolled).build();
        view.add_top_bar(&header);
        let dialog = adw::Dialog::builder()
            .title(title)
            .child(&view)
            .content_width(WIDTH)
            .content_height(HEIGHT)
            .build();
        Rc::new(Self {
            dialog,
            header,
            page,
            list,
            rows: RefCell::default(),
            commands: RefCell::default(),
            add: RefCell::default(),
        })
    }

    /// The button that adds an entry. With several kinds of entries, it has a
    /// menu to choose one. `run` gets the place of the kind.
    pub fn set_add(&self, help: &str, kinds: &[&str], run: impl Fn(usize) + 'static) {
        let button: gtk::Widget = if kinds.len() > 1 {
            let (menu, actions) = (gio::Menu::new(), gio::SimpleActionGroup::new());
            let run = Rc::new(run);
            for (place, kind) in kinds.iter().enumerate() {
                let run = run.clone();
                add_command(&menu, &actions, place, kind, move || run(place));
            }
            let button = gtk::MenuButton::builder()
                .icon_name("list-add-symbolic")
                .menu_model(&menu)
                .build();
            button.insert_action_group(GROUP, Some(&actions));
            button.upcast()
        } else {
            let button = gtk::Button::from_icon_name("list-add-symbolic");
            button.connect_clicked(move |_| run(0));
            button.upcast()
        };
        button.set_tooltip_text(Some(help));
        button.update_property(&[gtk::accessible::Property::Label(help)]);
        self.header.pack_start(&button);
        self.add.replace(Some(button));
    }

    /// Adds a command to the menu of each row. Before the first `show`.
    pub fn add_command(&self, label: &'static str, run: impl Fn(Id) + 'static) {
        let run = Rc::new(run);
        self.commands.borrow_mut().push(Command { label, run });
    }

    /// For a click or Enter on an entry.
    pub fn on_open(self: &Rc<Self>, run: impl Fn(Id) + 'static) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            let Some(window) = weak.upgrade() else { return };
            // Not borrowed any more when it runs.
            let id = window.rows.borrow().get(row.index() as usize).map(|r| r.id);
            if let Some(id) = id {
                run(id);
            }
        });
    }

    /// Adds something below the list.
    pub fn append(&self, widget: &impl IsA<gtk::Widget>) {
        self.page.append(widget);
    }

    /// Changes only what is different, so that a row keeps the keyboard and its
    /// open menu.
    pub fn show(&self, items: Vec<Item>) {
        let mut old = self.rows.take();
        old.retain(|row| {
            let stays = items.iter().any(|item| item.id == row.id);
            if !stays {
                // Otherwise GTK looks for another place itself, later, and takes
                // the keyboard from the row that gets it then.
                let focus = self.dialog.root().and_then(|root| root.focus());
                if let (Some(focus), Some(add)) = (focus, &*self.add.borrow())
                    && (focus == row.row || focus.is_ancestor(&row.row))
                {
                    add.grab_focus();
                }
                self.list.remove(&row.row);
            }
            stays
        });
        let mut rows = Vec::new();
        for (place, item) in items.iter().enumerate() {
            let known = old.iter().position(|row| row.id == item.id);
            let row = match known {
                Some(known) => old.remove(known),
                None => self.new_row(item.id),
            };
            if row.row.parent().is_none() {
                self.list.insert(&row.row, place as i32);
            } else if row.row.index() != place as i32 {
                self.list.remove(&row.row);
                self.list.insert(&row.row, place as i32);
            }
            row.set_texts(item);
            rows.push(row);
        }
        self.rows.replace(rows);
    }

    fn new_row(&self, id: Id) -> Row {
        let (model, actions) = (gio::Menu::new(), gio::SimpleActionGroup::new());
        for (place, command) in self.commands.borrow().iter().enumerate() {
            let run = command.run.clone();
            add_command(&model, &actions, place, command.label, move || run(id));
        }
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .menu_model(&model)
            .valign(gtk::Align::Center)
            .tooltip_text("More")
            .css_classes(["flat"])
            .build();
        menu.insert_action_group(GROUP, Some(&actions));
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .activatable(true)
            .build();
        row.add_suffix(&menu);
        Row { id, row, menu }
    }

    /// The row of this entry, or the first one, or the button to add one.
    fn stop(&self, id: Option<Id>) -> Option<gtk::Widget> {
        let rows = self.rows.borrow();
        let row = rows.iter().find(|row| Some(row.id) == id);
        match row.or(rows.first()) {
            Some(row) => Some(row.row.clone().upcast()),
            None => self.add.borrow().clone(),
        }
    }

    /// Gives this entry the keyboard, or else the first one. The one that had it
    /// may be gone, and without a focus, Escape would not close the window.
    pub fn focus(&self, id: Option<Id>) {
        if let Some(widget) = self.stop(id) {
            widget.grab_focus();
        }
    }
}

fn add_command(
    menu: &gio::Menu,
    actions: &gio::SimpleActionGroup,
    place: usize,
    label: &str,
    run: impl Fn() + Clone + 'static,
) {
    let name = format!("command-{place}");
    let action = gio::SimpleAction::new(&name, None);
    action.connect_activate(move |_, _| {
        // Once the menu is closed. It gives the keyboard back, and would take it
        // from a window that is opened before.
        glib::idle_add_local_once(run.clone());
    });
    actions.add_action(&action);
    menu.append(Some(label), Some(&format!("{GROUP}.{name}")));
}

impl Ask for Rc<ManagerWindow> {
    fn dialog(&self) -> adw::Dialog {
        self.dialog.set_focus(self.stop(None).as_ref());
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
