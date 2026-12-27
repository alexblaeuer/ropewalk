//! Tabs with split panes, and everything that opens, moves and closes them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use ropewalk_core::broadcast::{Candidate, Choice, Message, Target, report};
use ropewalk_core::layout::{Layout, Node, PaneId, Side, Size};
use ropewalk_core::rows::ConnectionId;
use ropewalk_core::session::Sessions;
use ropewalk_core::settings::{Label, LabelColor};
use ropewalk_core::storage::CommandBarSettings;
use ropewalk_core::vault::Vault;

use crate::bar_split::BarSplit;
use crate::command_bar::{self, CommandBar};
use crate::library::Library;
use crate::pane::{DraggedPane, Pane, Request, Source, State};
use crate::safe::Safe;
use crate::split::{Change, DIVIDER, SplitView};
use crate::status_bar::StatusBar;
use crate::tree_view::DraggedItems;
use crate::{dialogs, icons, quick_connect, shortcuts, style};

const DELETED: &str = "This connection no longer exists, so it cannot be opened again.";
/// More sessions than this at once are opened only after asking.
const OPEN_WITHOUT_ASKING: usize = 10;
const SAVE_HEIGHT_AFTER: Duration = Duration::from_millis(500);
/// The space for the sessions has to stay the same for this long before those in
/// the background start with it. It changes while the window opens.
const STEADY_AFTER: Duration = Duration::from_millis(150);

type SavePane = Box<dyn Fn(&Rc<Pane>)>;

pub struct Workspace {
    /// The sessions and the command bar.
    pub area: BarSplit,
    /// The tabs, or a hint if there are none.
    root: gtk::Stack,
    pub command_bar: Rc<CommandBar>,
    /// Who gets what the command bar sends.
    choice: Cell<Choice>,
    saving_height: RefCell<Option<glib::SourceId>>,
    bar_height: Cell<Option<u32>>,
    pub status: StatusBar,
    pub dialogs: Rc<dialogs::Queue>,
    pub safe: Rc<Safe>,
    view: adw::TabView,
    sessions: Sessions,
    library: Rc<Library>,
    /// Gives the keyboard back to the tree.
    focus_tree: RefCell<Option<Box<dyn Fn()>>>,
    save_pane: RefCell<Option<SavePane>>,
    tabs: RefCell<Vec<Rc<Tab>>>,
    next_pane: Cell<PaneId>,
    /// The tab whose context menu was opened last.
    menu_page: RefCell<Option<adw::TabPage>>,
    /// Whether it was arranged to look for sessions to start in the background.
    starts_soon: Cell<bool>,
    /// A tab closes by itself while the keyboard is somewhere else.
    keeps_focus: Cell<bool>,
    /// Called when something changed that menus depend on.
    changed: Box<dyn Fn(&Self)>,
}

struct Tab {
    page: adw::TabPage,
    holder: adw::Bin,
    layout: RefCell<Layout>,
    panes: RefCell<Vec<Rc<Pane>>>,
    active: Cell<PaneId>,
    /// Set by the user.
    name: RefCell<Option<String>>,
    /// Colours of the labels that the tab shows now.
    marks: RefCell<Vec<LabelColor>>,
    /// Which dots the tab shows: receives commands, new output.
    dots: Cell<(bool, bool)>,
    /// The whole title, and the number that stays when it is cut off.
    title: RefCell<(String, String)>,
    /// Where the tab bar shows the title, what covers its end, and the space
    /// that was left last time.
    title_label: glib::WeakRef<gtk::Widget>,
    close_button: glib::WeakRef<gtk::Widget>,
    title_space: Cell<i32>,
}

impl Tab {
    fn pane(&self, id: PaneId) -> Option<Rc<Pane>> {
        self.panes.borrow().iter().find(|p| p.id == id).cloned()
    }

    fn active_pane(&self) -> Option<Rc<Pane>> {
        self.pane(self.active.get())
    }

    /// The name given by the user, or that of the active pane, and the number
    /// of panes that follows it.
    fn title(&self) -> Option<(String, String)> {
        let count = self.panes.borrow().len();
        if let Some(given) = &*self.name.borrow() {
            return Some((given.clone(), count_of_all(count)));
        }
        Some((self.active_pane()?.name(), count_of_others(count)))
    }

    /// How wide the title can be, or 0 if that is not known. It is centred, so
    /// the close button takes the same space on both sides. Other tabs show
    /// the button under the pointer only, but there it must not hide anything.
    fn space_for_title(&self) -> i32 {
        let Some(label) = self.title_label.upgrade() else {
            return 0;
        };
        let width = label.width();
        let covered = self
            .close_button
            .upgrade()
            .and_then(|button| button.compute_bounds(&label))
            .map_or(0, |button| {
                let (left, right) = (button.x() as i32, (button.x() + button.width()) as i32);
                // It is on the left in languages written from right to left.
                (width - left).min(right).max(0)
            });
        (width - 2 * covered).max(0)
    }

    /// Cuts off the text if there is not enough space, but never the number.
    fn show_title(&self) {
        let (text, number) = &*self.title.borrow();
        let label = self.title_label.upgrade();
        let space = self.space_for_title();
        self.title_space.set(space);
        let title = match label {
            Some(label) if space > 0 && !number.is_empty() => {
                // The text inside has the font that counts.
                let inner = label.first_child().unwrap_or(label);
                let layout = inner.create_pango_layout(None);
                shorten(text, number, |title| {
                    layout.set_text(title);
                    layout.pixel_size().0 <= space
                })
            }
            _ => format!("{text}{number}"),
        };
        if self.page.title() != title {
            self.page.set_title(&title);
        }
    }

    fn connected(&self) -> Vec<String> {
        connected(&self.panes.borrow())
    }

    /// Builds the widgets for the layout. Panes are moved, never made anew.
    fn rebuild(self: &Rc<Self>) {
        self.holder.set_child(gtk::Widget::NONE);
        for pane in &*self.panes.borrow() {
            detach(pane.root.upcast_ref());
        }
        let widget = self.layout.borrow().root().and_then(|r| self.build(r));
        self.holder.set_child(widget.as_ref());
    }

    fn build(self: &Rc<Self>, node: &Node) -> Option<gtk::Widget> {
        match node {
            Node::Pane(id) => self.pane(*id).map(|pane| pane.root.clone().upcast()),
            Node::Split {
                id,
                axis,
                share,
                first,
                second,
            } => {
                let half = |node: &Node| -> Option<(gtk::Widget, Size)> {
                    Some((self.build(node)?, node.min_size(DIVIDER)))
                };
                let (a, b) = (half(first)?, half(second)?);
                let weak = Rc::downgrade(self);
                let id = *id;
                let split =
                    SplitView::new(*axis, *share, (&a.0, a.1), (&b.0, b.1), move |change| {
                        let Some(tab) = weak.upgrade() else { return };
                        match change {
                            Change::Share(share) => tab.layout.borrow_mut().set_share(id, share),
                            Change::Done => {
                                if let Some(pane) = tab.active_pane() {
                                    pane.focus();
                                }
                            }
                        }
                    });
                Some(split.upcast())
            }
        }
    }

    fn is_new(&self) -> bool {
        self.panes.borrow().iter().any(|p| p.state() == State::New)
    }

    /// Gives a tab in the background the size it will have when it is shown,
    /// which starts its sessions. GTK does this only for the visible tab.
    fn place(&self, width: i32, height: i32) {
        let least = |orientation, other| self.holder.measure(orientation, other).0;
        let width = width.max(least(gtk::Orientation::Horizontal, -1));
        let height = height.max(least(gtk::Orientation::Vertical, width));
        self.holder.allocate(width, height, -1, None);
    }

    /// Title, state and the mark of the active pane.
    fn refresh(&self, selected: bool) {
        let panes = self.panes.borrow();
        let active = self.active.get();
        for pane in &*panes {
            pane.set_active(panes.len() > 1 && pane.id == active);
            if selected {
                pane.hurry();
                pane.set_unseen_output(false);
            }
        }
        let states: Vec<_> = panes.iter().map(|pane| pane.state()).collect();
        let Some((name, number)) = self.title() else {
            return;
        };
        // The state comes first, because long titles are cut off at the end.
        let text = match summary(&states) {
            Some(state) => format!("{state}: {name}"),
            None => name,
        };
        self.title.replace((text, number));
        self.show_title();
        self.page.set_loading(states.contains(&State::Connecting));
        self.page
            .set_needs_attention(!selected && states.contains(&State::Waiting));
        self.show_marks(&panes);
        self.show_details(&panes);
    }

    /// The tooltip, and the dots for what it says beyond the state.
    fn show_details(&self, panes: &[Rc<Pane>]) {
        let lines: Vec<_> = panes
            .iter()
            .map(|pane| {
                let mut state = pane.state().text().unwrap_or("connected").to_owned();
                if pane.has_unseen_output() {
                    state += ", new output";
                }
                if pane.receives() {
                    state += ", receives commands";
                }
                match pane.label() {
                    Label::Shown { text, .. } => format!("{} [{text}]: {state}", pane.name()),
                    Label::None => format!("{}: {state}", pane.name()),
                }
            })
            .collect();
        // The tooltip is markup.
        self.page
            .set_tooltip(&glib::markup_escape_text(&lines.join("\n")));
        let receives = panes.iter().any(|pane| pane.receives());
        let unseen = panes.iter().any(|pane| pane.has_unseen_output());
        if self.dots.replace((receives, unseen)) != (receives, unseen) {
            let colors: Vec<_> = [(receives, style::RECEIVES), (unseen, style::NEW_OUTPUT)]
                .into_iter()
                .filter(|(shown, _)| *shown)
                .map(|(_, color)| style::color(color))
                .collect();
            let icon = (!colors.is_empty()).then(|| icons::dots(&colors));
            self.page.set_indicator_icon(icon.as_ref());
        }
    }

    /// One bar for each label in this tab.
    fn show_marks(&self, panes: &[Rc<Pane>]) {
        let mut labels: Vec<Label> = Vec::new();
        for pane in panes {
            let label = pane.label();
            if label != Label::None && !labels.contains(&label) {
                labels.push(label);
            }
        }
        let colors: Vec<_> = labels
            .iter()
            .filter_map(|label| match label {
                Label::Shown { color, .. } => Some(*color),
                Label::None => None,
            })
            .collect();
        if *self.marks.borrow() != colors {
            let marks: Vec<_> = colors.iter().map(|c| style::label_mark(*c)).collect();
            let icon = (!marks.is_empty()).then(|| icons::bars(&marks));
            self.page.set_icon(icon.as_ref());
            self.marks.replace(colors);
        }
    }
}

/// Follows a name given by the user, which stands for all panes.
fn count_of_all(panes: usize) -> String {
    match panes {
        0 | 1 => String::new(),
        _ => format!(" ({panes})"),
    }
}

/// Follows the name of the active pane.
fn count_of_others(panes: usize) -> String {
    match panes {
        0 | 1 => String::new(),
        _ => format!(" +{}", panes - 1),
    }
}

/// As much of the text as fits together with the number.
fn shorten(text: &str, number: &str, fits: impl Fn(&str) -> bool) -> String {
    let whole = format!("{text}{number}");
    if fits(&whole) {
        return whole;
    }
    let cut = |end: usize| format!("{}…{number}", text[..end].trim_end());
    let ends: Vec<_> = text.char_indices().map(|(at, _)| at).collect();
    let fitting = ends.partition_point(|end| fits(&cut(*end)));
    cut(fitting.checked_sub(1).map_or(0, |last| ends[last]))
}

/// The widget of each tab. libadwaita has no function for it, so without a
/// match the titles are simply not shortened.
fn tab_widgets(widget: &gtk::Widget, found: &mut Vec<(adw::TabPage, gtk::Widget)>) {
    let mut next = widget.first_child();
    while let Some(child) = next {
        if child.type_().name() == "AdwTab" {
            if child.has_property_with_type("page", adw::TabPage::static_type())
                && let Some(page) = child.property::<Option<adw::TabPage>>("page")
            {
                found.push((page, child.clone()));
            }
        } else {
            tab_widgets(&child, found);
        }
        next = child.next_sibling();
    }
}

fn descendant(widget: &gtk::Widget, wanted: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
    let mut next = widget.first_child();
    while let Some(child) = next {
        if wanted(&child) {
            return Some(child);
        }
        if let Some(found) = descendant(&child, wanted) {
            return Some(found);
        }
        next = child.next_sibling();
    }
    None
}

/// The state of a tab in words, if there is anything to say.
fn summary(states: &[State]) -> Option<String> {
    for state in [State::Waiting, State::Connecting, State::Disconnected] {
        let count = states.iter().filter(|s| **s == state).count();
        if let (1.., Some(text)) = (count, state.text()) {
            return Some(if states.len() > 1 {
                format!("{count} {text}")
            } else {
                text.to_owned()
            });
        }
    }
    None
}

fn connected(panes: &[Rc<Pane>]) -> Vec<String> {
    panes
        .iter()
        .filter(|pane| pane.is_connected())
        .map(|pane| pane.name())
        .collect()
}

fn detach(widget: &gtk::Widget) {
    let Some(parent) = widget.parent() else {
        return;
    };
    if let Some(paned) = parent.downcast_ref::<gtk::Paned>() {
        SplitView::release(paned, widget);
    } else if let Some(bin) = parent.downcast_ref::<adw::Bin>() {
        bin.set_child(gtk::Widget::NONE);
    }
}

impl Workspace {
    pub fn new(
        window: &adw::ApplicationWindow,
        sessions: &Sessions,
        library: &Rc<Library>,
        vault: &Vault,
        changed: impl Fn(&Self) + 'static,
    ) -> Rc<Self> {
        let view = adw::TabView::new();
        // Most of its shortcuts belong to the programs inside, and it would also
        // change the tab behind an open dialog. See `next_tab`.
        view.set_shortcuts(adw::TabViewShortcuts::empty());
        let menu = gio::Menu::new();
        menu.append(Some("Rename…"), Some("win.rename-tab"));
        menu.append(Some("Open again in new tab"), Some("win.repeat-tab"));
        menu.append(Some("Save as connection…"), Some("win.save-tab"));
        menu.append(Some("Close tab"), Some("win.close-tab"));
        view.set_menu_model(Some(&menu));

        let bar = adw::TabBar::builder()
            .view(&view)
            .autohide(false)
            .expand_tabs(false)
            .build();
        let tabs = gtk::Box::new(gtk::Orientation::Vertical, 0);
        tabs.append(&bar);
        tabs.append(&view);
        let hint = adw::StatusPage::builder()
            .title("No session")
            .description(shortcuts::with_keys(
                "Open a connection from the list on the left, or use Quick connect",
                "quick-connect",
            ))
            .build();
        let root = gtk::Stack::builder().vexpand(true).build();
        root.add_named(&hint, Some("hint"));
        root.add_named(&tabs, Some("tabs"));

        let status = StatusBar::new();

        let workspace = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let this = weak.clone();
            let dialogs = dialogs::Queue::new(window, move |before| {
                if let Some(workspace) = this.upgrade() {
                    workspace.focus_after_dialog(before);
                }
            });
            let this = weak.clone();
            let safe = Safe::new(vault.clone(), library, &dialogs, move |text| {
                if let Some(workspace) = this.upgrade() {
                    workspace.status.show(text);
                }
            });
            let this = weak.clone();
            let command_bar = CommandBar::new(move |request| {
                if let Some(workspace) = this.upgrade() {
                    workspace.handle_bar(request);
                }
            });
            Self {
                area: command_bar.below(&root),
                root,
                command_bar,
                choice: Cell::default(),
                saving_height: RefCell::default(),
                bar_height: Cell::default(),
                status,
                dialogs,
                safe,
                view,
                sessions: sessions.clone(),
                library: library.clone(),
                focus_tree: RefCell::default(),
                save_pane: RefCell::default(),
                tabs: RefCell::default(),
                next_pane: Cell::default(),
                menu_page: RefCell::default(),
                starts_soon: Cell::default(),
                keeps_focus: Cell::default(),
                changed: Box::new(changed),
            }
        });
        workspace.connect_view();
        workspace.connect_bar(&bar);
        workspace.fit_titles(&bar);
        workspace.connect_hint(&hint);
        workspace
    }

    fn connect_view(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.view.connect_selected_page_notify(move |_| {
            // At once, so that nothing is sent to the tab that was shown before.
            let mut keeps_focus = false;
            if let Some(workspace) = weak.upgrade() {
                workspace.show_targets();
                keeps_focus = workspace.keeps_focus.get();
            }
            let weak = weak.clone();
            // The new page takes the keyboard only once it is visible.
            glib::idle_add_local_once(move || {
                if let Some(workspace) = weak.upgrade() {
                    workspace.refresh();
                    if !keeps_focus {
                        workspace.focus_active();
                    }
                }
            });
        });

        let weak = Rc::downgrade(self);
        self.view.connect_close_page(move |view, page| {
            let Some(tab) = weak.upgrade().and_then(|w| w.tab_of(page)) else {
                return glib::Propagation::Proceed;
            };
            let names = tab.connected();
            if names.is_empty() {
                view.close_page_finish(page, true);
            } else if let Some(workspace) = weak.upgrade() {
                let (view, page) = (view.clone(), page.clone());
                workspace
                    .dialogs
                    .show(dialogs::close_sessions(&names, move |close| {
                        view.close_page_finish(&page, close);
                    }));
            }
            glib::Propagation::Stop
        });

        let weak = Rc::downgrade(self);
        self.view.connect_page_detached(move |_, page, _| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            if let Some(tab) = workspace.tab_of(page) {
                for pane in tab.panes.take() {
                    pane.close();
                }
                workspace.tabs.borrow_mut().retain(|t| !Rc::ptr_eq(t, &tab));
            }
            workspace.refresh();
        });

        let weak = Rc::downgrade(self);
        self.view.connect_setup_menu(move |_, page| {
            // Not cleared when the menu closes, as its action runs after that.
            if let (Some(workspace), Some(page)) = (weak.upgrade(), page) {
                workspace.menu_page.replace(Some(page.clone()));
                (workspace.changed)(&workspace);
            }
        });
    }

    /// Without any tab, connections can be dropped on the hint.
    fn connect_hint(self: &Rc<Self>, hint: &adw::StatusPage) {
        let target = gtk::DropTarget::new(DraggedItems::static_type(), gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            weak.upgrade().is_some_and(|w| w.drop_in_tabs(value))
        });
        hint.add_controller(target);
    }

    /// Opens dropped connections in tabs of their own.
    fn drop_in_tabs(self: &Rc<Self>, value: &glib::Value) -> bool {
        match value.get::<DraggedItems>() {
            Ok(items) if !items.connections.is_empty() => {
                self.open_later(items.connections, None);
                true
            }
            _ => false,
        }
    }

    /// Panes can be dropped on a tab, or beside the tabs for a tab of its own.
    fn connect_bar(self: &Rc<Self>, bar: &adw::TabBar) {
        bar.setup_extra_drop_target(
            gdk::DragAction::MOVE,
            &[DraggedPane::static_type(), DraggedItems::static_type()],
        );
        // Without an answer, libadwaita passes an action on that GDK rejects.
        bar.connect_extra_drag_value(|_, _, _| gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        bar.connect_extra_drag_drop(move |_, page, value| {
            if value.is::<DraggedItems>() {
                return weak.upgrade().is_some_and(|w| w.drop_in_tabs(value));
            }
            let (Some(workspace), Ok(DraggedPane(id))) = (weak.upgrade(), value.get()) else {
                return false;
            };
            let Some(tab) = workspace.tab_of(page) else {
                return false;
            };
            if tab.pane(id).is_some() {
                return false;
            }
            let at = tab.active.get();
            workspace.move_later(id, Some((at, Side::Right)));
            true
        });
        let free = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::MOVE);
        free.set_types(&[DraggedPane::static_type(), DraggedItems::static_type()]);
        let weak = Rc::downgrade(self);
        free.connect_drop(move |_, value, _, _| {
            if value.is::<DraggedItems>() {
                return weak.upgrade().is_some_and(|w| w.drop_in_tabs(value));
            }
            let (Some(workspace), Ok(DraggedPane(id))) = (weak.upgrade(), value.get()) else {
                return false;
            };
            workspace.move_later(id, None);
            true
        });
        bar.add_controller(free);
    }

    /// The width of a tab depends on the window and on the other tabs. It can
    /// only change with a new frame, and this does not ask for any.
    fn fit_titles(self: &Rc<Self>, bar: &adw::TabBar) {
        let weak = Rc::downgrade(self);
        bar.connect_realize(move |bar| {
            let Some(clock) = bar.frame_clock() else {
                return;
            };
            let (weak, bar) = (weak.clone(), bar.downgrade());
            clock.connect_after_paint(move |_| {
                if let (Some(workspace), Some(bar)) = (weak.upgrade(), bar.upgrade()) {
                    workspace.update_titles(&bar);
                }
            });
        });
    }

    fn update_titles(&self, bar: &adw::TabBar) {
        let tabs = self.tabs.borrow().clone();
        if tabs.iter().any(|tab| tab.title_label.upgrade().is_none()) {
            let mut found = Vec::new();
            tab_widgets(bar.upcast_ref(), &mut found);
            for (page, widget) in found {
                if let Some(tab) = tabs.iter().find(|tab| tab.page == page) {
                    let label = descendant(&widget, &|w| w.type_().name() == "AdwFadingLabel");
                    let button = descendant(&widget, &|w| w.has_css_class("tab-close-button"));
                    tab.title_label.set(label.as_ref());
                    tab.close_button.set(button.as_ref());
                }
            }
        }
        for tab in tabs {
            if tab.space_for_title() != tab.title_space.get() {
                tab.show_title();
            }
        }
    }

    fn tab_of(&self, page: &adw::TabPage) -> Option<Rc<Tab>> {
        self.tabs.borrow().iter().find(|t| t.page == *page).cloned()
    }

    fn tab_with(&self, pane: PaneId) -> Option<Rc<Tab>> {
        let tabs = self.tabs.borrow();
        tabs.iter().find(|t| t.pane(pane).is_some()).cloned()
    }

    fn current(&self) -> Option<Rc<Tab>> {
        self.tab_of(&self.view.selected_page()?)
    }

    fn active_pane(&self) -> Option<Rc<Pane>> {
        self.current()?.active_pane()
    }

    pub fn has_pane(&self) -> bool {
        self.active_pane().is_some()
    }

    fn focus_active(&self) {
        // A dialog keeps the keyboard, and so does the command bar.
        if !self.dialogs.is_busy()
            && !self.command_bar.has_focus()
            && let Some(pane) = self.active_pane()
        {
            pane.focus();
        }
    }

    /// The tree saves the address of a pane as a connection.
    pub fn on_save_pane(&self, save: impl Fn(&Rc<Pane>) + 'static) {
        self.save_pane.replace(Some(Box::new(save)));
    }

    pub fn on_focus_tree(&self, focus: impl Fn() + 'static) {
        self.focus_tree.replace(Some(Box::new(focus)));
    }

    /// The keyboard goes back to where it was: the tree or a terminal.
    fn focus_after_dialog(self: &Rc<Self>, before: Option<gtk::Widget>) {
        if let Some(before) = &before
            && before.is_ancestor(&self.command_bar.root)
        {
            self.command_bar.focus();
            return;
        }
        if before.is_none_or(|before| before.is_ancestor(&self.root)) {
            self.focus_active();
            return;
        }
        let weak = Rc::downgrade(self);
        // The dialog first gives it back to the widget that had it, which may
        // show another row by now.
        glib::idle_add_local_once(move || {
            if let Some(workspace) = weak.upgrade()
                && !workspace.dialogs.is_busy()
                && let Some(focus) = &*workspace.focus_tree.borrow()
            {
                focus();
            }
        });
    }

    /// How many connected sessions each saved connection has.
    pub fn open_counts(&self) -> HashMap<ConnectionId, usize> {
        let mut counts = HashMap::new();
        for tab in &*self.tabs.borrow() {
            for pane in &*tab.panes.borrow() {
                if let (Some(id), true) = (pane.saved(), pane.is_connected()) {
                    *counts.entry(id).or_default() += 1;
                }
            }
        }
        counts
    }

    /// After settings have changed.
    pub fn refresh_looks(&self) {
        for tab in &*self.tabs.borrow() {
            for pane in &*tab.panes.borrow() {
                pane.refresh_look();
            }
        }
        self.refresh();
    }

    fn refresh(&self) {
        let selected = self.view.selected_page();
        let (mut connected, mut all, mut logging) = (0, 0, 0);
        for tab in &*self.tabs.borrow() {
            tab.refresh(selected.as_ref() == Some(&tab.page));
            connected += tab.connected().len();
            all += tab.panes.borrow().len();
            logging += tab.panes.borrow().iter().filter(|p| p.is_logging()).count();
        }
        self.status.set_connected(connected, all);
        self.status.set_logging(logging);
        self.root
            .set_visible_child_name(if all == 0 { "hint" } else { "tabs" });
        self.show_targets();
        (self.changed)(self);
    }

    /// Starts the sessions in tabs that are not shown.
    fn start_soon(self: &Rc<Self>) {
        let is_new = self.tabs.borrow().iter().any(|tab| tab.is_new());
        if is_new && !self.starts_soon.replace(true) {
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move { start_in_background(weak).await });
        }
    }

    fn space(&self) -> (i32, i32) {
        (self.view.width(), self.view.height())
    }

    /// A tab that still has to connect and is not shown.
    fn next_in_background(&self) -> Option<Rc<Tab>> {
        let selected = self.view.selected_page();
        let tabs = self.tabs.borrow();
        let mut waiting = tabs.iter().filter(|tab| tab.is_new());
        waiting
            .find(|tab| selected.as_ref() != Some(&tab.page))
            .cloned()
    }

    // Command bar

    pub fn toggle_command_bar(self: &Rc<Self>) {
        let root = &self.command_bar.root;
        if root.is_visible() {
            let had_focus = self.command_bar.has_focus();
            root.set_visible(false);
            if had_focus {
                self.leave_command_bar();
            }
        } else {
            root.set_visible(true);
            self.command_bar.focus();
        }
        self.show_targets();
    }

    /// Ctrl+Space while the command bar is open, wherever the keyboard is.
    /// Returns whether the key was used.
    pub fn send_space(self: &Rc<Self>) -> bool {
        if !self.command_bar.root.is_visible() || self.dialogs.is_busy() {
            return false;
        }
        self.send(Message::Space);
        true
    }

    fn leave_command_bar(&self) {
        match self.active_pane() {
            Some(pane) => pane.focus(),
            None => {
                if let Some(focus) = &*self.focus_tree.borrow() {
                    focus();
                }
            }
        }
    }

    /// Finds out who gets what is sent, and shows it on the bar and the panes.
    fn show_targets(&self) {
        let selected = self.view.selected_page();
        let tabs = self.tabs.borrow();
        // In the order in which the tabs are shown.
        let mut candidates = Vec::new();
        for n in 0..self.view.n_pages() {
            let page = self.view.nth_page(n);
            let Some(tab) = tabs.iter().find(|tab| tab.page == page) else {
                continue;
            };
            let order = tab.layout.borrow().panes();
            let panes = order.into_iter().filter_map(|id| tab.pane(id));
            candidates.extend(panes.map(|pane| Candidate {
                pane: pane.id,
                name: pane.name(),
                in_tab: selected.as_ref() == Some(&page),
                active: pane.id == tab.active.get(),
                connected: pane.is_connected(),
            }));
        }
        let choice = self.choice.get();
        let targets = choice.pick(&candidates);
        let visible = self.command_bar.root.is_visible();
        for tab in &*tabs {
            let panes = tab.panes.borrow();
            for pane in &*panes {
                pane.set_receives(visible && targets.receives(pane.id));
            }
            tab.show_details(&panes);
        }
        self.command_bar.show_targets(choice, targets);
    }

    fn handle_bar(self: &Rc<Self>, request: command_bar::Request) {
        use command_bar::Request;
        match request {
            Request::Send => self.send(Message::Lines(self.command_bar.lines())),
            Request::Choose(choice) => {
                self.choice.set(choice);
                self.show_targets();
            }
            Request::Resized(height) => self.save_height_soon(height),
            Request::Leave => self.leave_command_bar(),
        }
    }

    fn send(self: &Rc<Self>, message: Message) {
        if self.dialogs.is_busy() {
            return;
        }
        // Those that are marked, and no others.
        let targets = self.command_bar.targets();
        if targets.receiving.is_empty() {
            self.status
                .show("Nothing was sent, because no target is connected.");
            return;
        }
        if !targets.needs_confirmation() {
            self.send_now(&targets.receiving, &targets.skipped, message);
            return;
        }
        let names: Vec<_> = targets.receiving.iter().map(|t| t.name.as_str()).collect();
        let weak = Rc::downgrade(self);
        let known = targets.clone();
        self.dialogs
            .show(dialogs::send(&names, message, move |message| {
                if let Some(workspace) = weak.upgrade() {
                    workspace.send_now(&known.receiving, &known.skipped, message);
                }
            }));
    }

    /// Some may have been disconnected or closed since they were listed.
    fn send_now(&self, receiving: &[Target], skipped: &[Target], message: Message) {
        let mut missed: Vec<_> = skipped.iter().map(|target| target.name.clone()).collect();
        let mut sent = 0;
        for target in receiving {
            let tab = self.tab_with(target.pane);
            let pane = tab.and_then(|tab| tab.pane(target.pane));
            if pane.is_some_and(|pane| pane.send(message.bytes())) {
                sent += 1;
            } else {
                missed.push(target.name.clone());
            }
        }
        self.status.show(&report(sent, &missed));
        if let (1.., Message::Lines(lines)) = (sent, message) {
            self.command_bar.sent(lines);
        }
    }

    pub fn find(self: &Rc<Self>) {
        if let Some(pane) = self.active_pane() {
            pane.find();
        }
    }

    pub async fn load(&self) {
        match self.library.storage.load_command_bar().await {
            Ok(settings) => {
                self.bar_height.set(settings.height);
                self.command_bar.set_height(settings.height);
            }
            Err(error) => self.status.show(&error.to_string()),
        }
    }

    fn save_height_soon(self: &Rc<Self>, height: Option<u32>) {
        self.bar_height.set(height);
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(SAVE_HEIGHT_AFTER, move || {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            workspace.saving_height.take();
            glib::spawn_future_local(async move { workspace.save_height().await });
        });
        if let Some(old) = self.saving_height.replace(Some(timer)) {
            old.remove();
        }
    }

    async fn save_height(&self) {
        let settings = CommandBarSettings {
            height: self.bar_height.get(),
        };
        if let Err(error) = self.library.storage.save_command_bar(settings).await {
            self.status.show(&error.to_string());
        }
    }

    /// Before the program ends.
    pub async fn save_all(&self) {
        let waiting = self.saving_height.take();
        if let Some(timer) = waiting {
            timer.remove();
            self.save_height().await;
        }
    }

    // Opening

    fn new_pane(self: &Rc<Self>, source: Source) -> Option<Rc<Pane>> {
        let id = self.next_pane.get();
        self.next_pane.set(id + 1);
        let weak = Rc::downgrade(self);
        Pane::new(
            id,
            &self.sessions,
            &self.dialogs,
            &self.library,
            &self.safe,
            source,
            move |pane, request| {
                if let Some(workspace) = weak.upgrade() {
                    workspace.handle(pane, request);
                }
            },
        )
    }

    fn add_tab(self: &Rc<Self>, pane: Rc<Pane>) {
        let holder = adw::Bin::new();
        let id = pane.id;
        // The page must be known to us before it can be selected.
        let page = self.view.append(&holder);
        let tab = Rc::new(Tab {
            page: page.clone(),
            holder,
            layout: RefCell::new(Layout::new(id)),
            panes: RefCell::new(vec![pane]),
            active: Cell::new(id),
            name: RefCell::default(),
            marks: RefCell::default(),
            dots: Cell::default(),
            title: RefCell::default(),
            title_label: glib::WeakRef::new(),
            close_button: glib::WeakRef::new(),
            title_space: Cell::default(),
        });
        tab.rebuild();
        self.tabs.borrow_mut().push(tab);
        self.start_soon();
    }

    pub fn open(self: &Rc<Self>, source: Source) {
        if let Some(pane) = self.new_pane(source) {
            self.add_tab(pane);
        }
        self.refresh();
    }

    pub fn quick_connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let dialog = quick_connect::new(&self.safe, move |source| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            if let Some(pane) = workspace.new_pane(source) {
                let id = pane.id;
                workspace.add_tab(pane);
                workspace.select(id);
            }
        });
        self.dialogs.show(dialog);
    }

    /// Opens saved connections: in tabs, or beside a pane. Asks first if they
    /// are many.
    pub fn open_saved(self: &Rc<Self>, ids: Vec<ConnectionId>, beside: Option<(PaneId, Side)>) {
        if ids.len() <= OPEN_WITHOUT_ASKING {
            self.open_now(&ids, beside);
            return;
        }
        let weak = Rc::downgrade(self);
        self.dialogs.show(dialogs::open_many(ids.len(), move || {
            // Many panes in one tab would be too small to use.
            if let Some(workspace) = weak.upgrade() {
                workspace.open_now(&ids, None);
            }
        }));
    }

    /// Opens saved connections beside the active pane, if there is one.
    pub fn open_in_split(self: &Rc<Self>, ids: Vec<ConnectionId>) {
        let beside = self.active_pane().map(|pane| (pane.id, Side::Right));
        self.open_saved(ids, beside);
    }

    fn open_now(self: &Rc<Self>, ids: &[ConnectionId], mut beside: Option<(PaneId, Side)>) {
        let mut first = None;
        for id in ids {
            let Some(pane) = self.new_pane(Source::Saved(id.clone())) else {
                continue;
            };
            let new = pane.id;
            first.get_or_insert(new);
            match &mut beside {
                Some((at, side)) => {
                    if !self.put_beside(pane, *at, *side) {
                        return;
                    }
                    // The next one goes behind this one.
                    *at = new;
                    *side = match side {
                        Side::Left | Side::Right => Side::Right,
                        Side::Top | Side::Bottom => Side::Bottom,
                    };
                }
                None => self.add_tab(pane),
            }
        }
        if let Some(first) = first {
            self.select(first);
        }
    }

    fn put_beside(&self, pane: Rc<Pane>, at: PaneId, side: Side) -> bool {
        let Some(tab) = self.tab_with(at) else {
            return false;
        };
        if !tab.layout.borrow_mut().split(at, pane.id, side) {
            return false;
        }
        tab.panes.borrow_mut().push(pane);
        tab.rebuild();
        true
    }

    /// After a drop has finished, because this changes the widgets involved.
    fn open_later(self: &Rc<Self>, ids: Vec<ConnectionId>, beside: Option<(PaneId, Side)>) {
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(workspace) = weak.upgrade() {
                workspace.open_saved(ids, beside);
            }
        });
    }

    fn repeat(self: &Rc<Self>, tab: Option<Rc<Tab>>) {
        let Some(pane) = tab.and_then(|tab| tab.active_pane()) else {
            return;
        };
        let Some(new) = self.new_pane(pane.source()) else {
            self.status.show(DELETED);
            return;
        };
        let id = new.id;
        self.add_tab(new);
        self.select(id);
    }

    pub fn split_active(self: &Rc<Self>, side: Side) {
        if let Some(pane) = self.active_pane() {
            self.split(&pane, side);
        }
    }

    fn split(self: &Rc<Self>, pane: &Pane, side: Side) {
        let Some(new) = self.new_pane(pane.source()) else {
            self.status.show(DELETED);
            return;
        };
        let id = new.id;
        if self.put_beside(new, pane.id, side) {
            self.select(id);
        }
    }

    /// As shown in the tab bar. After the last tab comes the first one.
    pub fn next_tab(&self) {
        self.go_to_tab(1);
    }

    pub fn previous_tab(&self) {
        self.go_to_tab(-1);
    }

    fn go_to_tab(&self, step: i32) {
        let Some(page) = self.view.selected_page() else {
            return;
        };
        let position = self.view.page_position(&page) + step;
        let count = self.view.n_pages();
        self.view
            .set_selected_page(&self.view.nth_page(position.rem_euclid(count)));
    }

    fn select(&self, pane: PaneId) {
        if let Some(tab) = self.tab_with(pane) {
            self.view.set_selected_page(&tab.page);
            // Afterwards, because the tab view gives the keyboard back to the
            // pane that had it last, which makes that one active.
            tab.active.set(pane);
        }
        self.refresh();
        self.focus_active();
    }

    // Reconnecting

    pub fn can_reconnect(&self) -> bool {
        self.active_pane()
            .is_some_and(|pane| pane.state().can_reconnect())
    }

    pub fn can_reconnect_tab(&self) -> bool {
        self.current().is_some_and(|tab| {
            let panes = tab.panes.borrow();
            panes.iter().any(|pane| pane.state().can_reconnect())
        })
    }

    pub fn reconnect_active(self: &Rc<Self>) {
        self.reconnect(self.active_pane().into_iter().collect());
    }

    pub fn reconnect_tab(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        let order = tab.layout.borrow().panes();
        self.reconnect(order.into_iter().filter_map(|id| tab.pane(id)).collect());
    }

    /// Asks first if any of them is connected. Those that are about to connect
    /// or wait for the user are left alone.
    fn reconnect(self: &Rc<Self>, mut panes: Vec<Rc<Pane>>) {
        panes.retain(|pane| pane.state().can_reconnect());
        let names = connected(&panes);
        if names.is_empty() {
            for pane in panes {
                pane.reconnect();
            }
            // Otherwise the keyboard stays in the menu.
            self.focus_active();
            return;
        }
        let ids: Vec<_> = panes.iter().map(|pane| pane.id).collect();
        let weak = Rc::downgrade(self);
        self.dialogs
            .show(dialogs::reconnect_sessions(&names, move || {
                let Some(workspace) = weak.upgrade() else {
                    return;
                };
                for id in ids {
                    // It may have been closed in the meantime.
                    if let Some(pane) = workspace.tab_with(id).and_then(|tab| tab.pane(id)) {
                        pane.reconnect();
                    }
                }
            }));
    }

    // Moving

    /// Moves a pane to a side of another one, or into a tab of its own. Done
    /// after the drop has finished, because it rebuilds the widgets involved.
    fn move_later(self: &Rc<Self>, pane: PaneId, to: Option<(PaneId, Side)>) {
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(workspace) = weak.upgrade() {
                workspace.move_pane(pane, to);
            }
        });
    }

    fn move_pane(self: &Rc<Self>, id: PaneId, to: Option<(PaneId, Side)>) {
        let Some(from) = self.tab_with(id) else {
            return;
        };
        let Some((at, side)) = to else {
            if from.panes.borrow().len() > 1 {
                if let Some(pane) = self.take_pane(&from, id) {
                    self.add_tab(pane);
                }
            } else {
                // It has a tab of its own already. Put that where it was dropped.
                self.view.reorder_last(&from.page);
            }
            self.select(id);
            return;
        };
        let Some(tab) = self.tab_with(at) else { return };
        if Rc::ptr_eq(&tab, &from) {
            if !tab.layout.borrow_mut().move_to(id, at, side) {
                return;
            }
        } else {
            let Some(pane) = self.take_pane(&from, id) else {
                return;
            };
            tab.layout.borrow_mut().split(at, id, side);
            tab.panes.borrow_mut().push(pane);
        }
        tab.rebuild();
        self.select(id);
    }

    /// Takes a pane out of its tab. An empty tab closes.
    fn take_pane(&self, tab: &Rc<Tab>, id: PaneId) -> Option<Rc<Pane>> {
        let pane = tab.pane(id)?;
        // Who gets the keyboard next: a neighbour, if there is one.
        let next = [Side::Left, Side::Top, Side::Right, Side::Bottom]
            .into_iter()
            .find_map(|side| tab.layout.borrow().neighbour(id, side));
        tab.layout.borrow_mut().remove(id);
        tab.panes.borrow_mut().retain(|pane| pane.id != id);
        detach(pane.root.upcast_ref());
        if tab.active.get() == id
            && let Some(next) = next
        {
            tab.active.set(next);
        }
        tab.rebuild();
        if tab.panes.borrow().is_empty() {
            self.view.close_page(&tab.page);
        }
        Some(pane)
    }

    // Closing

    pub fn close_active(self: &Rc<Self>) {
        if let Some(pane) = self.active_pane() {
            self.close_pane(&pane);
        }
    }

    fn close_pane(self: &Rc<Self>, pane: &Rc<Pane>) {
        if !pane.is_connected() {
            self.remove_pane(pane.id);
            return;
        }
        let (weak, id) = (Rc::downgrade(self), pane.id);
        let names = [pane.name()];
        self.dialogs
            .show(dialogs::close_sessions(&names, move |close| {
                if let (true, Some(workspace)) = (close, weak.upgrade()) {
                    workspace.remove_pane(id);
                }
            }));
    }

    fn remove_pane(self: &Rc<Self>, id: PaneId) {
        if let Some(tab) = self.tab_with(id)
            && let Some(pane) = self.take_pane(&tab, id)
        {
            pane.close();
        }
        self.refresh();
        self.focus_active();
    }

    /// Closes a pane whose session the user has left. This can happen a moment
    /// later, so the keyboard stays where it is, unless it was in that pane.
    fn remove_left(self: &Rc<Self>, pane: &Rc<Pane>) {
        let focus = self.root.root().and_then(|root| root.focus());
        let before = focus.filter(|widget| !widget.is_ancestor(&pane.root));
        let Some(before) = before else {
            self.remove_pane(pane.id);
            if !self.has_pane() {
                // Otherwise it would end up on some button.
                self.leave_command_bar();
            }
            return;
        };
        self.keeps_focus.set(true);
        if let Some(tab) = self.tab_with(pane.id) {
            self.take_pane(&tab, pane.id);
        }
        self.keeps_focus.set(false);
        pane.close();
        self.refresh();
        // The other panes of the tab were taken out and put back. GTK moves the
        // keyboard away from them only later, so it is not visible here yet.
        if before.root().is_some() {
            match before.downcast_ref::<gtk::Text>() {
                Some(text) => {
                    text.grab_focus_without_selecting();
                }
                None => {
                    before.grab_focus();
                }
            }
        }
    }

    /// Names of all connected sessions.
    pub fn connected(&self) -> Vec<String> {
        self.tabs
            .borrow()
            .iter()
            .flat_map(|t| t.connected())
            .collect()
    }

    /// Ends all sessions, without asking.
    pub fn close_all(&self) {
        for tab in &*self.tabs.borrow() {
            for pane in &*tab.panes.borrow() {
                pane.close();
            }
        }
    }

    // Requests

    fn handle(self: &Rc<Self>, pane: &Rc<Pane>, request: Request) {
        match request {
            Request::StateChanged => self.refresh(),
            Request::Output => {
                // The selected tab is in view already. Nothing but this tab
                // changes, so there is no need to refresh everything.
                if let Some(tab) = self.tab_with(pane.id)
                    && self.view.selected_page().as_ref() != Some(&tab.page)
                {
                    pane.set_unseen_output(true);
                    tab.refresh(false);
                }
            }
            Request::Message(text) => self.status.show(&text),
            Request::Activate => {
                if let Some(tab) = self.tab_with(pane.id)
                    && tab.active.replace(pane.id) != pane.id
                {
                    self.refresh();
                }
            }
            Request::Split(side) => self.split(pane, side),
            Request::Close => self.close_pane(pane),
            Request::Reconnect => {
                // The keyboard goes to the pane whose button was clicked.
                self.select(pane.id);
                self.reconnect(vec![pane.clone()]);
            }
            Request::Left => self.remove_left(pane),
            Request::Save => self.save_pane(pane),
            Request::GoTo(side) => {
                let next = self
                    .tab_with(pane.id)
                    .and_then(|tab| tab.layout.borrow().neighbour(pane.id, side));
                if let Some(next) = next {
                    self.select(next);
                }
            }
            Request::Open(ids, side) => self.open_later(ids, Some((pane.id, side))),
            Request::Drop(id, side) => self.move_later(id, Some((pane.id, side))),
        }
    }

    // Saving a session as a connection

    fn save_pane(&self, pane: &Rc<Pane>) {
        if let Some(save) = &*self.save_pane.borrow()
            && !self.dialogs.is_busy()
        {
            save(pane);
        }
    }

    /// Whether the active session belongs to no connection yet.
    pub fn can_save(&self) -> bool {
        self.active_pane()
            .is_some_and(|pane| pane.saved().is_none())
    }

    pub fn save(self: &Rc<Self>) {
        if let Some(pane) = self.active_pane() {
            self.save_pane(&pane);
        }
    }

    /// The same for the tab whose menu was opened last.
    pub fn can_save_tab(&self) -> bool {
        let pane = self.menu_tab().and_then(|tab| tab.active_pane());
        pane.is_some_and(|pane| pane.saved().is_none())
    }

    pub fn save_tab(self: &Rc<Self>) {
        if let Some(pane) = self.menu_tab().and_then(|tab| tab.active_pane()) {
            // So that the session can be seen behind the dialog.
            self.select(pane.id);
            self.save_pane(&pane);
        }
    }

    // Context menu of a tab

    fn menu_tab(&self) -> Option<Rc<Tab>> {
        self.tab_of(self.menu_page.borrow().as_ref()?)
    }

    pub fn repeat_tab(self: &Rc<Self>) {
        self.repeat(self.menu_tab());
    }

    pub fn close_tab(&self) {
        if let Some(tab) = self.menu_tab() {
            self.view.close_page(&tab.page);
        }
    }

    pub fn rename_tab(self: &Rc<Self>) {
        let Some(tab) = self.menu_tab() else { return };
        let current = tab.name.borrow().clone().unwrap_or_default();
        let weak = Rc::downgrade(self);
        self.dialogs
            .show(dialogs::rename_tab(&current, move |name| {
                tab.name
                    .replace((!name.is_empty()).then(|| name.to_owned()));
                if let Some(workspace) = weak.upgrade() {
                    workspace.refresh();
                }
            }));
    }
}

/// One tab after the other, so that the window can react in between.
async fn start_in_background(workspace: Weak<Workspace>) {
    let mut last = (0, 0);
    loop {
        glib::timeout_future(STEADY_AFTER).await;
        let Some(workspace) = workspace.upgrade() else {
            return;
        };
        let space = workspace.space();
        // Without any size, the window is not on the screen yet.
        if space == last && space.0 > 0 && space.1 > 0 {
            break;
        }
        last = space;
    }
    loop {
        let Some(workspace) = workspace.upgrade() else {
            return;
        };
        let (width, height) = workspace.space();
        let next = workspace.next_in_background();
        if let Some(tab) = &next {
            tab.place(width, height);
        }
        // Without a size of its own, a session starts when its tab is shown.
        if next.is_none_or(|tab| tab.is_new()) {
            workspace.starts_soon.set(false);
            return;
        }
        drop(workspace);
        glib::timeout_future(Duration::from_millis(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_title_counts_panes() {
        assert_eq!(count_of_others(1), "");
        assert_eq!(count_of_others(2), " +1");
        assert_eq!(count_of_others(3), " +2");
        assert_eq!(count_of_all(1), "");
        assert_eq!(count_of_all(3), " (3)");
    }

    #[test]
    fn long_titles_keep_the_number() {
        let short = |text, number, width| {
            shorten(text, number, |title: &str| title.chars().count() <= width)
        };
        assert_eq!(short("web-01", " +2", 9), "web-01 +2");
        assert_eq!(short("web-01", " +2", 8), "web-… +2");
        assert_eq!(short("Web servers", " (3)", 9), "Web… (3)");
        assert_eq!(short("Zürich", " +2", 6), "Zü… +2");
        assert_eq!(short("web-01", " +2", 1), "… +2");
        assert_eq!(short("", " +2", 1), "… +2");
    }

    #[test]
    fn tab_state_in_words() {
        use State::{Connected, Connecting, Disconnected, Waiting};
        assert_eq!(summary(&[Connected, Connected]), None);
        assert_eq!(summary(&[Disconnected]).as_deref(), Some("disconnected"));
        assert_eq!(
            summary(&[Connected, Disconnected]).as_deref(),
            Some("1 disconnected")
        );
        assert_eq!(
            summary(&[Disconnected, Connecting, Waiting]).as_deref(),
            Some("1 waiting for you")
        );
    }
}
