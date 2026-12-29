//! The list of folders and connections: rows, selection, keys, dragging.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene};
use ropewalk_core::rows::{ConnectionId, Row, RowId};
use ropewalk_core::settings::{Field, Label};
use ropewalk_core::tree::{Id, Place, Tree};

use crate::{help, icons, shortcuts, style, words};

pub const ROW_HEIGHT: i32 = 24;
/// Above the heading of an inventory server.
pub const SECTION_SPACE: i32 = 8;
/// Indentation for each level.
const STEP: i32 = 16;
const LEFT: i32 = 10;
/// Resting on a closed folder this long while dragging opens it.
const OPEN_AFTER: Duration = Duration::from_millis(700);
const SCROLL_PAUSE: Duration = Duration::from_millis(30);

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Section(Section),
    Item {
        row: Row,
        /// Connected sessions of this connection.
        sessions: usize,
    },
}

/// The heading of the local tree or of an inventory server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// `None` for the local tree.
    pub server: Option<Id>,
    pub name: String,
    pub open: bool,
    /// When it was synced.
    pub info: String,
    /// What is set on the server itself.
    pub own: Vec<Field>,
}

impl Entry {
    fn id(&self) -> RowId {
        match self {
            Self::Section(section) => RowId::Section(section.server),
            Self::Item { row, .. } => row.id.clone(),
        }
    }

    fn is(&self, id: &RowId) -> bool {
        match self {
            Self::Section(section) => RowId::Section(section.server) == *id,
            Self::Item { row, .. } => row.id == *id,
        }
    }

    /// There is nothing to do with the heading of the local tree.
    fn is_selectable(&self) -> bool {
        !self.is(&RowId::Section(None))
    }

    /// What can be opened in a session.
    fn connection(&self) -> Option<ConnectionId> {
        let Self::Item { row, .. } = self else {
            return None;
        };
        match &row.id {
            RowId::Local(id) if row.folder.is_none() => Some(ConnectionId::Local(*id)),
            RowId::Device(device) => Some(ConnectionId::Device(device.clone())),
            _ => None,
        }
    }

    /// Sections are around everything in them.
    fn depth(&self) -> i64 {
        match self {
            Self::Section(_) => -1,
            Self::Item { row, .. } => row.depth.into(),
        }
    }

    /// For screen readers, which count from 1.
    fn level(&self) -> i32 {
        i32::try_from(self.depth().saturating_add(2)).unwrap_or(i32::MAX)
    }

    /// `None` for a connection.
    fn is_open(&self) -> Option<bool> {
        match self {
            Self::Section(section) => Some(section.open),
            Self::Item { row, .. } => row.folder.map(|folder| folder.open),
        }
    }
}

pub enum Request {
    Selected,
    /// Double-click or Enter on a connection.
    Open(ConnectionId),
    /// Open or close a folder, a group or a section.
    Toggle(RowId),
    Move(Vec<Id>, Place),
    /// Copy groups and devices to the local tree.
    Copy(Vec<RowId>, Place),
    /// Run an action of the window.
    Action(&'static str),
    /// Show the context menu here.
    Menu(f64, f64),
}

/// What is dragged from the tree. A type of its own, so that nothing else
/// accepts it.
#[derive(Debug, Clone, glib::Boxed)]
#[boxed_type(name = "RopewalkDraggedItems")]
pub struct DraggedItems {
    pub ids: Vec<RowId>,
    /// Those that can be opened. Folders are not opened by dragging.
    pub connections: Vec<ConnectionId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spot {
    Before,
    After,
    Into,
}

impl Spot {
    const ALL: [(Self, &str); 3] = [
        (Self::Before, "drop-before"),
        (Self::After, "drop-after"),
        (Self::Into, "drop-into"),
    ];

    fn at(y: f64, height: f64, folder: bool) -> Self {
        let edge = if folder { 0.25 } else { 0.5 };
        if y < height * edge {
            Self::Before
        } else if y >= height * (1.0 - edge) {
            Self::After
        } else {
            Self::Into
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TreeRow {
        pub entry: RefCell<Option<Entry>>,
        pub arrow: gtk::Image,
        pub icon: gtk::DrawingArea,
        pub name: gtk::Label,
        /// Thin bar in the color of the label.
        pub mark: gtk::Box,
        /// For entries with settings of their own.
        pub own: gtk::DrawingArea,
        /// For sections that can only be read.
        pub lock: gtk::DrawingArea,
        pub info: gtk::Label,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TreeRow {
        const NAME: &'static str = "RopewalkTreeRow";
        type Type = super::TreeRow;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for TreeRow {}

    impl WidgetImpl for TreeRow {
        fn root(&self) {
            self.parent_root();
            self.obj().tell_screen_readers();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let depth = match &*self.entry.borrow() {
                Some(Entry::Item { row, .. }) => row.depth,
                _ => 0,
            };
            let mut color = self.obj().color();
            color.set_alpha(style::guide_strength());
            let height = self.obj().height() as f32;
            for level in 0..depth {
                let x = (LEFT + STEP / 2) as f32 + (STEP as f32) * level as f32;
                snapshot.append_color(&color, &graphene::Rect::new(x, 0.0, 1.0, height));
            }
            self.parent_snapshot(snapshot);
        }
    }

    impl BoxImpl for TreeRow {}
}

glib::wrapper! {
    pub struct TreeRow(ObjectSubclass<imp::TreeRow>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl TreeRow {
    fn new() -> Self {
        let row: Self = glib::Object::builder()
            .property("spacing", 6)
            .property("height-request", ROW_HEIGHT)
            .build();
        row.add_css_class("tree-row");
        let imp = row.imp();
        imp.arrow.set_pixel_size(16);
        icons::prepare(&imp.icon);
        imp.icon.add_css_class("icon");
        imp.name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        imp.name.set_xalign(0.0);
        imp.name.set_hexpand(true);
        imp.info.add_css_class("info");
        help::show_if_cut(&imp.name);
        row.append(&imp.arrow);
        row.append(&imp.icon);
        imp.mark.add_css_class("label-mark");
        imp.mark.set_valign(gtk::Align::Center);
        row.append(&imp.name);
        icons::prepare(&imp.lock);
        icons::draw_lock(&imp.lock);
        imp.lock.set_tooltip_text(Some("Ropewalk only reads there"));
        row.append(&imp.lock);
        icons::prepare(&imp.own);
        icons::draw_sliders(&imp.own);
        imp.own.add_css_class("own-mark");
        row.append(&imp.own);
        row.append(&imp.mark);
        row.append(&imp.info);
        row
    }

    /// Fills the row. Returns a text that describes it.
    fn show(&self, entry: &Entry) -> String {
        let imp = self.imp();
        let open = entry.is_open();
        imp.arrow.set_icon_name(Some(match open {
            Some(true) => "pan-down-symbolic",
            _ => "pan-end-symbolic",
        }));
        imp.arrow
            .set_opacity(if open.is_some() { 1.0 } else { 0.0 });
        let help = open.map(|open| {
            if open {
                shortcuts::with_key("Hide what is inside", shortcuts::CLOSE_FOLDER)
            } else {
                shortcuts::with_key("Show what is inside", shortcuts::OPEN_FOLDER)
            }
        });
        imp.arrow.set_tooltip_text(help.as_deref());
        for class in ["section", "folder", "open"] {
            self.remove_css_class(class);
        }
        let label = match entry {
            Entry::Item { row, .. } => &row.label,
            Entry::Section(_) => &Label::None,
        };
        let is_section = matches!(entry, Entry::Section(_));
        // In a heading, the lock stands right behind the name.
        imp.name.set_hexpand(!is_section);
        imp.info.set_xalign(1.0);
        let is_server = matches!(entry, Entry::Section(s) if s.server.is_some());
        self.set_margin_top(if is_server { SECTION_SPACE } else { 0 });
        imp.lock.set_visible(is_server);
        imp.mark.set_visible(*label != Label::None);
        if let Label::Shown { text, color } = label {
            style::set_label_color(&imp.mark, *color);
            imp.mark.set_tooltip_text(Some(text));
        }
        let own = words::set_here(match entry {
            Entry::Section(section) => &section.own,
            Entry::Item { row, .. } => &row.own,
        });
        imp.own.set_visible(own.is_some());
        imp.own.set_tooltip_text(own.as_deref());
        // In a heading, it stands beside the text on the right.
        imp.own.set_hexpand(is_section);
        imp.own.set_halign(if is_section {
            gtk::Align::End
        } else {
            gtk::Align::Center
        });
        imp.info.set_hexpand(is_section && own.is_none());
        let mut text = match entry {
            Entry::Section(section) => {
                self.add_css_class("section");
                imp.arrow.set_margin_start(LEFT);
                imp.icon.set_visible(false);
                imp.name.set_label(&section.name);
                imp.info.set_label(&section.info);
                let info = match &*section.info {
                    "" => String::new(),
                    info => format!(", {info}"),
                };
                format!("Section {}{info}", section.name)
            }
            Entry::Item { row, sessions } => {
                let indent = STEP.saturating_mul(i32::try_from(row.depth).unwrap_or(i32::MAX));
                // Very deep rows stay readable, although no longer indented.
                imp.arrow.set_margin_start(LEFT + indent.min(STEP * 40));
                imp.icon.set_visible(true);
                imp.name.set_label(&row.name);
                match row.folder {
                    Some(folder) => {
                        self.add_css_class("folder");
                        icons::draw_folder(&imp.icon);
                        imp.info.set_label(&folder.connections.to_string());
                        let inside = words::count(folder.connections, "connection");
                        format!("Folder {}, {inside}", row.name)
                    }
                    None => {
                        icons::draw_monitor(&imp.icon, *sessions > 0);
                        let mut parts = Vec::new();
                        if !row.has_address {
                            parts.push("no address".to_owned());
                        }
                        if row.in_local {
                            parts.push("in local".into());
                        }
                        match sessions {
                            0 => {}
                            1 => parts.push("open".into()),
                            count => parts.push(format!("{count} open")),
                        }
                        let info = parts.join(", ");
                        if *sessions > 0 {
                            self.add_css_class("open");
                        }
                        imp.info.set_label(&info);
                        let info = if info.is_empty() { "not open" } else { &info };
                        format!("{}, {info}", row.name)
                    }
                }
            }
        };
        if let Label::Shown { text: label, .. } = label {
            text += &format!(", label {label}");
        }
        if let Some(own) = own {
            text += &format!(", {own}");
        }
        imp.entry.replace(Some(entry.clone()));
        self.queue_draw();
        text
    }

    /// Whether the entry is open. Screen readers see the widget that GTK puts
    /// around the row, not the row.
    ///
    /// Only for a row in a window. Before that, nobody owns the widget around
    /// it: `parent()` would take it over and free it, and GTK would crash.
    fn tell_screen_readers(&self) {
        let (Some(entry), Some(around)) = (self.entry(), self.parent()) else {
            return;
        };
        // Another entry may have used the widget before, so this is always set.
        around.update_state(&[gtk::accessible::State::Expanded(entry.is_open())]);
    }

    fn entry(&self) -> Option<Entry> {
        self.imp().entry.borrow().clone()
    }

    fn mark(&self, spot: Option<Spot>) {
        for (this, class) in Spot::ALL {
            if spot == Some(this) {
                self.add_css_class(class);
            } else {
                self.remove_css_class(class);
            }
        }
    }
}

type Callback = Box<dyn Fn(Request)>;

pub struct TreeView {
    pub root: gtk::ScrolledWindow,
    list: gtk::ListView,
    store: gio::ListStore,
    selection: gtk::MultiSelection,
    tree: RefCell<Arc<Tree>>,
    updating: Cell<bool>,
    editable: Cell<bool>,
    /// Row under the pointer while something is dragged.
    marked: RefCell<Option<TreeRow>>,
    /// Waits to open a folder while something is dragged over it.
    opening: RefCell<Option<glib::SourceId>>,
    scrolling: RefCell<Option<glib::SourceId>>,
    callback: Callback,
}

impl TreeView {
    pub fn new(callback: impl Fn(Request) + 'static) -> Rc<Self> {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::MultiSelection::new(Some(store.clone()));
        let list = gtk::ListView::builder()
            .model(&selection)
            .css_classes(["tree"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label("Connections")]);
        let root = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let view = Rc::new(Self {
            root,
            list,
            store,
            selection,
            tree: RefCell::default(),
            updating: Cell::default(),
            editable: Cell::default(),
            marked: RefCell::default(),
            opening: RefCell::default(),
            scrolling: RefCell::default(),
            callback: Box::new(callback),
        });
        view.build_rows();
        view.connect_selection();
        view.connect_keys();
        view.connect_menu();
        view.connect_drag();
        view.connect_drop();
        view
    }

    fn request(&self, request: Request) {
        (self.callback)(request);
    }

    fn build_rows(self: &Rc<Self>) {
        let factory = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        factory.connect_setup(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let row = TreeRow::new();
            let click = gtk::GestureClick::new();
            let (weak, clicked) = (weak.clone(), row.downgrade());
            click.connect_pressed(move |gesture, _, _, _| {
                let (Some(view), Some(row)) = (weak.upgrade(), clicked.upgrade()) else {
                    return;
                };
                if let Some(entry) = row.entry()
                    && entry.is_open().is_some()
                {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    view.request(Request::Toggle(entry.id()));
                }
            });
            row.imp().arrow.add_controller(click);
            item.set_child(Some(&row));
        });
        factory.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let (Some(row), Some(object)) = (
                item.child().and_downcast::<TreeRow>(),
                item.item().and_downcast::<glib::BoxedAnyObject>(),
            ) else {
                return;
            };
            let entry = object.borrow::<Entry>();
            item.set_accessible_label(&row.show(&entry));
            // GTK 4.14 does not pass the property for the level on to screen
            // readers, but it does this text.
            item.set_accessible_description(&format!("Level {}", entry.level()));
            // The first time, this happens when the row gets into the window.
            if row.root().is_some() {
                row.tell_screen_readers();
            }
            item.set_selectable(entry.is_selectable());
        });
        self.list.set_factory(Some(&factory));

        let weak = Rc::downgrade(self);
        self.list.connect_activate(move |_, position| {
            let Some(view) = weak.upgrade() else { return };
            match view.entry(position) {
                Some(entry) if entry.is_open().is_some() => {
                    view.request(Request::Toggle(entry.id()));
                }
                Some(entry) => {
                    if let Some(id) = entry.connection() {
                        view.request(Request::Open(id));
                    }
                }
                None => {}
            }
        });
    }

    // Content

    fn entry(&self, position: u32) -> Option<Entry> {
        let object = self.store.item(position)?;
        let object = object.downcast::<glib::BoxedAnyObject>().ok()?;
        Some(object.borrow::<Entry>().clone())
    }

    fn position_of(&self, id: &RowId) -> Option<u32> {
        (0..self.store.n_items()).find(|p| {
            let object = self.store.item(*p).and_downcast::<glib::BoxedAnyObject>();
            object.is_some_and(|object| object.borrow::<Entry>().is(id))
        })
    }

    fn selected_entries(&self) -> Vec<Entry> {
        let bits = self.selection.selection();
        let positions = (0..bits.size()).map(|n| bits.nth(n as u32));
        let entries = positions.filter_map(|p| self.entry(p));
        entries.filter(Entry::is_selectable).collect()
    }

    /// Shows these rows. Only what differs is replaced, so that the list does
    /// not jump. The selection stays with the items.
    pub fn update(&self, tree: Arc<Tree>, editable: bool, entries: &[Entry]) {
        self.tree.replace(tree);
        self.editable.set(editable);
        let old: Vec<_> = (0..self.store.n_items())
            .filter_map(|p| self.entry(p))
            .collect();
        if old == entries {
            return;
        }
        let selected = self.selected();
        let had_focus = self.has_focus();
        let focused = self.focused().map(|entry| entry.id());
        let was_at = old
            .iter()
            .position(|entry| focused.as_ref().is_some_and(|id| entry.is(id)));
        let start = old.iter().zip(entries).take_while(|(a, b)| a == b).count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(entries[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let new: Vec<_> = entries[start..entries.len() - end]
            .iter()
            .map(|entry| glib::BoxedAnyObject::new(entry.clone()))
            .collect();
        self.updating.set(true);
        let removed = old.len() - end - start;
        self.store.splice(start as u32, removed as u32, &new);
        self.mark_selected(&selected);
        self.updating.set(false);
        if had_focus {
            let next = focused.or_else(|| selected.first().cloned());
            let next = next.and_then(|id| self.position_of(&id));
            let last = self.store.n_items().saturating_sub(1);
            // The one that follows, if the row is gone.
            let next = next.unwrap_or_else(|| last.min(was_at.unwrap_or(start) as u32));
            self.focus_row(next);
        }
        self.request(Request::Selected);
    }

    pub fn selected(&self) -> Vec<RowId> {
        self.selected_entries().iter().map(Entry::id).collect()
    }

    fn mark_selected(&self, ids: &[RowId]) {
        let bits = gtk::Bitset::new_empty();
        let ids: HashSet<_> = ids.iter().collect();
        for position in 0..self.store.n_items() {
            if ids.is_empty() {
                break;
            }
            if self.entry(position).is_some_and(|e| ids.contains(&e.id())) {
                bits.add(position);
            }
        }
        let all = gtk::Bitset::new_range(0, self.store.n_items());
        self.selection.set_selection(&bits, &all);
    }

    pub fn select(&self, ids: &[RowId]) {
        self.mark_selected(ids);
        if let Some(position) = ids.first().and_then(|id| self.position_of(id)) {
            self.list
                .scroll_to(position, gtk::ListScrollFlags::NONE, None);
        }
    }

    fn connect_selection(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.selection.connect_selection_changed(move |_, _, _| {
            if let Some(view) = weak.upgrade()
                && !view.updating.get()
            {
                view.request(Request::Selected);
            }
        });
    }

    // Keyboard

    pub fn has_focus(&self) -> bool {
        self.list.focus_child().is_some() && self.focused().is_some()
    }

    /// The row with the keyboard.
    fn focused(&self) -> Option<Entry> {
        let focus = self.list.root()?.focus()?;
        if !focus.is_ancestor(&self.list) {
            return None;
        }
        focus.first_child().and_downcast::<TreeRow>()?.entry()
    }

    /// Gives the keyboard to the first selected row, or to the last one that
    /// had it.
    pub fn focus(&self) {
        let selected = self.selected();
        match selected.first().and_then(|id| self.position_of(id)) {
            Some(position) => self.focus_row(position),
            None => {
                self.list.grab_focus();
            }
        }
    }

    fn focus_row(&self, position: u32) {
        // This only chooses the row. The keyboard goes there with the list.
        self.list
            .scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
        self.list.grab_focus();
    }

    fn connect_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            use gdk::Key;
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
            let shift = modifiers == gdk::ModifierType::SHIFT_MASK;
            if let Some(action) = shortcuts::tree_action(key, modifiers) {
                view.request(Request::Action(action));
                return glib::Propagation::Stop;
            }
            if key == Key::Menu || (shift && key == Key::F10) {
                view.menu_at_focus();
                return glib::Propagation::Stop;
            }
            if !modifiers.is_empty() {
                return glib::Propagation::Proceed;
            }
            match key {
                Key::Left | Key::KP_Left => view.step_out(),
                Key::Right | Key::KP_Right => view.step_in(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.list.add_controller(keys);
    }

    /// Closes the folder, or goes to the one around it.
    fn step_out(&self) {
        let Some(entry) = self.focused() else { return };
        if entry.is_open() == Some(true) {
            self.request(Request::Toggle(entry.id()));
            return;
        }
        let parent = self.position_of(&entry.id()).and_then(|at| {
            let mut above = (0..at).rev().filter_map(|p| Some((p, self.entry(p)?)));
            above.find(|(_, above)| above.depth() < entry.depth())
        });
        if let Some((position, _)) = parent.filter(|(_, entry)| entry.is_selectable()) {
            let flags = gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT;
            self.list.scroll_to(position, flags, None);
        }
    }

    fn step_in(&self) {
        if let Some(entry) = self.focused()
            && entry.is_open() == Some(false)
        {
            self.request(Request::Toggle(entry.id()));
        }
    }

    // Context menu

    fn connect_menu(self: &Rc<Self>) {
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(view) = weak.upgrade() else { return };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let entry = view.row_at(x, y).and_then(|(row, _)| row.entry());
            match entry.filter(Entry::is_selectable).map(|entry| entry.id()) {
                Some(id) if view.selected().contains(&id) => {}
                Some(id) => view.mark_selected(&[id]),
                None => view.mark_selected(&[]),
            }
            view.focus();
            view.request_menu(x, y);
        });
        self.list.add_controller(click);
    }

    fn menu_at_focus(&self) {
        let place = self
            .list
            .root()
            .and_then(|root| root.focus())
            .and_then(|focus| focus.compute_bounds(&self.list));
        if let Some(place) = place {
            let y = place.y() + place.height();
            self.request_menu(40.0, y.into());
        }
    }

    /// Place in the list, turned into a place in the scrolled window.
    fn request_menu(&self, x: f64, y: f64) {
        let point = graphene::Point::new(x as f32, y as f32);
        if let Some(point) = self.list.compute_point(&self.root, &point) {
            self.request(Request::Menu(point.x().into(), point.y().into()));
        }
    }

    // Dragging

    /// The row at a place in the list, and how far down in that row.
    fn row_at(&self, x: f64, y: f64) -> Option<(TreeRow, f64)> {
        let mut widget = self.list.pick(x, y, gtk::PickFlags::DEFAULT)?;
        let row = loop {
            if let Some(row) = widget.downcast_ref::<TreeRow>() {
                break row.clone();
            }
            // A row does not fill the whole width of its list item.
            if let Some(row) = widget.first_child().and_downcast::<TreeRow>() {
                break row;
            }
            widget = widget.parent().filter(|w| w != &self.list)?;
        };
        let point = graphene::Point::new(x as f32, y as f32);
        let y = self.list.compute_point(&row, &point)?.y();
        Some((row, y.into()))
    }

    fn connect_drag(self: &Rc<Self>) {
        let source = gtk::DragSource::builder()
            .actions(gdk::DragAction::MOVE)
            .build();
        let weak = Rc::downgrade(self);
        source.connect_prepare(move |_, x, y| {
            let view = weak.upgrade()?;
            let (row, _) = view.row_at(x, y)?;
            let id = row.entry()?.id();
            if matches!(id, RowId::Section(_)) {
                return None;
            }
            if !view.selected().contains(&id) {
                view.mark_selected(&[id]);
            }
            let mut entries = view.selected_entries();
            entries.retain(|entry| matches!(entry, Entry::Item { .. }));
            let dragged = DraggedItems {
                connections: entries.iter().filter_map(Entry::connection).collect(),
                ids: entries.iter().map(Entry::id).collect(),
            };
            Some(gdk::ContentProvider::for_value(&dragged.to_value()))
        });
        let weak = Rc::downgrade(self);
        source.connect_drag_begin(move |_, drag| {
            let Some(view) = weak.upgrade() else { return };
            let text = match &view.selected_entries()[..] {
                [Entry::Item { row, .. }] => row.name.clone(),
                entries => words::count(entries.len(), "item"),
            };
            let label = gtk::Label::builder()
                .label(text)
                .css_classes(["drag-label"])
                .build();
            gtk::DragIcon::for_drag(drag).set_child(Some(&label));
            drag.set_hotspot(-12, 0);
        });
        self.list.add_controller(source);
    }

    fn connect_drop(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(DraggedItems::static_type(), gdk::DragAction::MOVE);
        // To know early what is being dragged.
        target.set_preload(true);
        let weak = Rc::downgrade(self);
        let over = move |target: &gtk::DropTarget, x: f64, y: f64| {
            let Some(view) = weak.upgrade() else {
                return gdk::DragAction::empty();
            };
            view.scroll_near_edge(y);
            let dragged = target.value().and_then(|v| v.get::<DraggedItems>().ok());
            let place = dragged.and_then(|dragged| view.place_at(&dragged.ids, x, y));
            match place {
                Some((_, mark)) => {
                    // Free space: the end of the top level.
                    view.mark_free_space(mark.is_none());
                    view.mark_drop(mark);
                    gdk::DragAction::MOVE
                }
                None => {
                    view.mark_free_space(false);
                    view.mark_drop(None);
                    gdk::DragAction::empty()
                }
            }
        };
        target.connect_enter(over.clone());
        target.connect_motion(over);
        let weak = Rc::downgrade(self);
        target.connect_leave(move |_| {
            if let Some(view) = weak.upgrade() {
                view.mark_free_space(false);
                view.mark_drop(None);
                view.stop_scrolling();
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, x, y| {
            let (Some(view), Ok(dragged)) = (weak.upgrade(), value.get::<DraggedItems>()) else {
                return false;
            };
            view.mark_free_space(false);
            view.mark_drop(None);
            view.stop_scrolling();
            let Some((place, _)) = view.place_at(&dragged.ids, x, y) else {
                return false;
            };
            // After the drop has finished, because it changes the rows.
            glib::idle_add_local_once(move || {
                let local: Vec<_> = dragged.ids.iter().filter_map(RowId::local).collect();
                view.request(if local.len() == dragged.ids.len() {
                    Request::Move(local, place)
                } else {
                    Request::Copy(dragged.ids, place)
                });
            });
            true
        });
        self.list.add_controller(target);
    }

    /// Where a drop at this place would put the items, and what to mark.
    /// `None` if they cannot go there.
    #[allow(clippy::type_complexity)]
    fn place_at(&self, ids: &[RowId], x: f64, y: f64) -> Option<(Place, Option<(TreeRow, Spot)>)> {
        if !self.editable.get() {
            return None;
        }
        let tree = self.tree.borrow();
        let end_of = |parent| Place {
            parent,
            before: None,
        };
        let (place, mark) = match self.row_at(x, y) {
            None => (end_of(None), None),
            Some((row, y)) => {
                let entry = row.entry()?;
                let (place, spot) = match entry.id() {
                    RowId::Section(None) => (end_of(None), Spot::Into),
                    // Nothing changes on a server.
                    RowId::Section(Some(_)) | RowId::Group(_) | RowId::Device(_) => return None,
                    RowId::Local(id) => {
                        let spot = Spot::at(y, row.height().into(), entry.is_open().is_some());
                        // Below an open folder is the first place inside it.
                        let inside = spot == Spot::After && entry.is_open() == Some(true);
                        (place_beside(&tree, id, spot, inside)?, spot)
                    }
                };
                (place, Some((row, spot)))
            }
        };
        let local: Vec<_> = ids.iter().filter_map(RowId::local).collect();
        // Some would be moved and others copied, which is hard to foresee.
        if !local.is_empty() && local.len() < ids.len() {
            return None;
        }
        tree.check_move(&local, place.parent).ok()?;
        Some((place, mark))
    }

    fn mark_free_space(&self, marked: bool) {
        if marked {
            self.root.add_css_class("drop-into");
        } else {
            self.root.remove_css_class("drop-into");
        }
    }

    fn mark_drop(self: &Rc<Self>, mark: Option<(TreeRow, Spot)>) {
        let (row, spot) = mark.unzip();
        let old = self.marked.replace(row.clone());
        if let Some(old) = &old
            && Some(old) != row.as_ref()
        {
            old.mark(None);
        }
        if let Some(row) = &row {
            row.mark(spot);
        }
        let closed = row
            .as_ref()
            .and_then(|row| row.entry())
            .filter(|entry| spot == Some(Spot::Into) && entry.is_open() == Some(false));
        if old == row && closed.is_some() && self.opening.borrow().is_some() {
            return;
        }
        if let Some(timer) = self.opening.take() {
            timer.remove();
        }
        if let Some(entry) = closed {
            let weak = Rc::downgrade(self);
            let timer = glib::timeout_add_local_once(OPEN_AFTER, move || {
                if let Some(view) = weak.upgrade() {
                    view.opening.take();
                    view.request(Request::Toggle(entry.id()));
                }
            });
            self.opening.replace(Some(timer));
        }
    }

    /// Scrolls while something is held near the top or bottom edge.
    fn scroll_near_edge(self: &Rc<Self>, y: f64) {
        let height = f64::from(self.list.height());
        let edge = f64::from(ROW_HEIGHT);
        let step = if y < edge {
            -8.0
        } else if y > height - edge {
            8.0
        } else {
            0.0
        };
        self.stop_scrolling();
        if step == 0.0 {
            return;
        }
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local(SCROLL_PAUSE, move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let place = view.root.vadjustment();
            place.set_value(place.value() + step);
            glib::ControlFlow::Continue
        });
        self.scrolling.replace(Some(timer));
    }

    fn stop_scrolling(&self) {
        if let Some(timer) = self.scrolling.take() {
            timer.remove();
        }
    }
}

fn place_beside(tree: &Tree, id: Id, spot: Spot, inside: bool) -> Option<Place> {
    let parent = tree.get(id)?.parent;
    Some(match spot {
        Spot::Into => Place {
            parent: Some(id),
            before: None,
        },
        Spot::After if inside => Place {
            parent: Some(id),
            before: tree.children(Some(id)).first().copied(),
        },
        Spot::Before => Place {
            parent,
            before: Some(id),
        },
        Spot::After => {
            let mut siblings = tree.children(parent).iter().copied();
            siblings.find(|sibling| *sibling == id)?;
            Place {
                parent,
                before: siblings.next(),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_count_from_the_section() {
        let section = Entry::Section(Section {
            server: None,
            name: "Local".into(),
            open: true,
            info: String::new(),
            own: Vec::new(),
        });
        let item = |depth| Entry::Item {
            row: Row {
                id: RowId::Local(Id::new_v4()),
                name: "a".into(),
                depth,
                label: Label::None,
                own: Vec::new(),
                folder: None,
                in_local: false,
                has_address: true,
            },
            sessions: 0,
        };
        assert_eq!(section.level(), 1);
        assert_eq!(item(0).level(), 2);
        assert_eq!(item(3).level(), 5);
        assert_eq!(item(u32::MAX).level(), i32::MAX);
    }

    #[test]
    fn where_a_drop_lands() {
        assert_eq!(Spot::at(3.0, 24.0, true), Spot::Before);
        assert_eq!(Spot::at(12.0, 24.0, true), Spot::Into);
        assert_eq!(Spot::at(20.0, 24.0, true), Spot::After);
        assert_eq!(Spot::at(11.0, 24.0, false), Spot::Before);
        assert_eq!(Spot::at(12.0, 24.0, false), Spot::After);
    }
}
