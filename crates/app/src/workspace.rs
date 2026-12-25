//! Tabs with split panes, and everything that opens, moves and closes them.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use ropewalk_core::Target;
use ropewalk_core::layout::{Layout, Node, PaneId, Side, Size};
use ropewalk_core::session::Sessions;

use crate::dialogs;
use crate::pane::{DraggedPane, Pane, Request, State};
use crate::split::{Change, DIVIDER, SplitView};
use crate::status_bar::StatusBar;

pub struct Workspace {
    pub root: gtk::Box,
    pub status: StatusBar,
    pub dialogs: Rc<dialogs::Queue>,
    view: adw::TabView,
    /// The tabs, or a hint if there are none.
    stack: gtk::Stack,
    sessions: Sessions,
    tabs: RefCell<Vec<Rc<Tab>>>,
    next_pane: Cell<PaneId>,
    /// The tab whose context menu was opened last.
    menu_page: RefCell<Option<adw::TabPage>>,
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
}

impl Tab {
    fn pane(&self, id: PaneId) -> Option<Rc<Pane>> {
        self.panes.borrow().iter().find(|p| p.id == id).cloned()
    }

    fn active_pane(&self) -> Option<Rc<Pane>> {
        self.pane(self.active.get())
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

    /// Title, state and the mark of the active pane.
    fn refresh(&self, selected: bool) {
        let panes = self.panes.borrow();
        let active = self.active.get();
        for pane in &*panes {
            pane.set_active(panes.len() > 1 && pane.id == active);
        }
        let states: Vec<_> = panes.iter().map(|pane| pane.state()).collect();
        let name = match (&*self.name.borrow(), self.active_pane()) {
            (Some(name), _) => name.clone(),
            (None, Some(pane)) => pane.target.to_string(),
            (None, None) => return,
        };
        // The state comes first, because long titles are cut off at the end.
        self.page.set_title(&match summary(&states) {
            Some(state) => format!("{state}: {name}"),
            None => name,
        });
        let lines: Vec<_> = panes
            .iter()
            .map(|pane| {
                let state = pane.state().text().unwrap_or("connected");
                format!("{}: {state}", pane.target)
            })
            .collect();
        // The tooltip is markup.
        self.page
            .set_tooltip(&glib::markup_escape_text(&lines.join("\n")));
        self.page.set_loading(states.contains(&State::Connecting));
        self.page
            .set_needs_attention(!selected && states.contains(&State::Waiting));
    }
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
        .map(|pane| pane.target.to_string())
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
        changed: impl Fn(&Self) + 'static,
    ) -> Rc<Self> {
        let view = adw::TabView::new();
        // The other shortcuts of the tab view belong to the programs inside.
        view.set_shortcuts(
            adw::TabViewShortcuts::CONTROL_PAGE_UP | adw::TabViewShortcuts::CONTROL_PAGE_DOWN,
        );
        let menu = gio::Menu::new();
        menu.append(Some("Rename…"), Some("win.rename-tab"));
        menu.append(Some("Open again in new tab"), Some("win.repeat-tab"));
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
            .description("Start Ropewalk with an address, for example: ropewalk user@host")
            .build();
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&hint, Some("hint"));
        stack.add_named(&tabs, Some("tabs"));

        let status = StatusBar::new();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&stack);
        root.append(&status.root);

        let workspace = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let weak = weak.clone();
            Self {
                root,
                status,
                dialogs: dialogs::Queue::new(window, move || {
                    if let Some(workspace) = weak.upgrade() {
                        workspace.focus_active();
                    }
                }),
                view,
                stack,
                sessions: sessions.clone(),
                tabs: RefCell::default(),
                next_pane: Cell::default(),
                menu_page: RefCell::default(),
                changed: Box::new(changed),
            }
        });
        workspace.connect_view();
        workspace.connect_bar(&bar);
        workspace
    }

    fn connect_view(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.view.connect_selected_page_notify(move |_| {
            let weak = weak.clone();
            // The new page takes the keyboard only once it is visible.
            glib::idle_add_local_once(move || {
                if let Some(workspace) = weak.upgrade() {
                    workspace.refresh();
                    workspace.focus_active();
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
            }
        });
    }

    /// Panes can be dropped on a tab, or beside the tabs for a tab of its own.
    fn connect_bar(self: &Rc<Self>, bar: &adw::TabBar) {
        bar.setup_extra_drop_target(gdk::DragAction::MOVE, &[DraggedPane::static_type()]);
        // Without an answer, libadwaita passes an action on that GDK rejects.
        bar.connect_extra_drag_value(|_, _, _| gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        bar.connect_extra_drag_drop(move |_, page, value| {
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
        let free = gtk::DropTarget::new(DraggedPane::static_type(), gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        free.connect_drop(move |_, value, _, _| {
            let (Some(workspace), Ok(DraggedPane(id))) = (weak.upgrade(), value.get()) else {
                return false;
            };
            workspace.move_later(id, None);
            true
        });
        bar.add_controller(free);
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
        // A dialog keeps the keyboard.
        if !self.dialogs.is_busy()
            && let Some(pane) = self.active_pane()
        {
            pane.focus();
        }
    }

    fn refresh(&self) {
        let selected = self.view.selected_page();
        let (mut connected, mut all) = (0, 0);
        for tab in &*self.tabs.borrow() {
            tab.refresh(selected.as_ref() == Some(&tab.page));
            connected += tab.connected().len();
            all += tab.panes.borrow().len();
        }
        self.status.set_connected(connected, all);
        self.stack
            .set_visible_child_name(if all == 0 { "hint" } else { "tabs" });
        (self.changed)(self);
    }

    // Opening

    fn new_pane(self: &Rc<Self>, target: Target, key_file: Option<PathBuf>) -> Rc<Pane> {
        let id = self.next_pane.get();
        self.next_pane.set(id + 1);
        let weak = Rc::downgrade(self);
        Pane::new(
            id,
            &self.sessions,
            &self.dialogs,
            target,
            key_file,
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
        });
        tab.rebuild();
        self.tabs.borrow_mut().push(tab);
    }

    pub fn open(self: &Rc<Self>, target: Target, key_file: Option<PathBuf>) {
        self.add_tab(self.new_pane(target, key_file));
        self.refresh();
    }

    fn repeat(self: &Rc<Self>, tab: Option<Rc<Tab>>) {
        let Some(pane) = tab.and_then(|tab| tab.active_pane()) else {
            return;
        };
        let new = self.new_pane(pane.target.clone(), pane.key_file.clone());
        let id = new.id;
        self.add_tab(new);
        self.select(id);
    }

    /// Opens the connection of the active pane again, in a new tab.
    pub fn repeat_active(self: &Rc<Self>) {
        self.repeat(self.current());
    }

    pub fn split_active(self: &Rc<Self>, side: Side) {
        if let Some(pane) = self.active_pane() {
            self.split(&pane, side);
        }
    }

    fn split(self: &Rc<Self>, pane: &Pane, side: Side) {
        let Some(tab) = self.tab_with(pane.id) else {
            return;
        };
        let new = self.new_pane(pane.target.clone(), pane.key_file.clone());
        let id = new.id;
        if tab.layout.borrow_mut().split(pane.id, id, side) {
            tab.panes.borrow_mut().push(new);
            tab.rebuild();
            self.select(id);
        }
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
        let names = [pane.target.to_string()];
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
            Request::GoTo(side) => {
                let next = self
                    .tab_with(pane.id)
                    .and_then(|tab| tab.layout.borrow().neighbour(pane.id, side));
                if let Some(next) = next {
                    self.select(next);
                }
            }
            Request::Drop(id, side) => self.move_later(id, Some((pane.id, side))),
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

#[cfg(test)]
mod tests {
    use super::*;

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
