//! One session on screen: header, terminal and a line for messages.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, glib};
use ropewalk_core::Target;
use ropewalk_core::algorithms::Algorithms;
use ropewalk_core::known_hosts::KnownHosts;
use ropewalk_core::layout::{Axis, PaneId, Side};
use ropewalk_core::rows::ConnectionId;
use ropewalk_core::session::{
    AgentLogin, End, Event, Options, Prompt, Session, Sessions, TerminalSize, is_answer,
};
use ropewalk_core::settings::{Label, Login};
use ropewalk_core::tree::Id;
use ropewalk_core::vault::{Credential, Status};
use vte4::prelude::*;

use crate::find::Find;
use crate::header_layout::{HeaderLayout, Parts};
use crate::library::{Library, Look, Route, agent_socket};
use crate::safe::{Found, Safe};
use crate::term_view::TermView;
use crate::tree_view::DraggedItems;
use crate::{dialogs, icons, shortcuts, style};

const RECEIVES: &str = "Receives commands";
/// In a pane narrower than this, the button to save has no text.
const ROOM_FOR_TEXT: i32 = 400;
/// After this much output the window gets time to draw and react.
const FEED_BEFORE_PAUSE: usize = 256 * 1024;

/// A server that is gone can no longer switch these off: mouse reports, bracketed
/// paste, and a hidden cursor. Mouse reports would prevent selecting text.
const AFTER_DISCONNECT: &[u8] =
    b"\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25h";
/// Before a new session writes into the same terminal: leave the screen of a
/// full-screen program, and reset scroll area, colors, character set and keys.
/// Setting the scroll area moves the cursor, so its place is kept around that.
const BEFORE_RECONNECT: &[u8] = b"\x1b[?1047l\x1b7\x1b[r\x1b8\x1b[0m\x1b(B\x0f\x1b[?1l\x1b>\r\n";

/// Shows where a new session starts among the output of those before it. Only on
/// the screen, never in a log. Short, so that it fits into most panes.
fn session_mark(time: Option<&str>) -> String {
    let time = time.map(|time| format!(" · {time}")).unwrap_or_default();
    format!("\r\n\x1b[2m──── New session{time} ────\x1b[0m\r\n\r\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Connects once its size is known. Tabs in the background get theirs from
    /// the workspace.
    New,
    Connecting,
    Waiting,
    Connected,
    Disconnected,
}

impl State {
    /// `None` for the normal state, which needs no mention.
    pub fn text(self) -> Option<&'static str> {
        match self {
            Self::New => Some("not connected yet"),
            Self::Connecting => Some("connecting"),
            Self::Waiting => Some("waiting for you"),
            Self::Connected => None,
            Self::Disconnected => Some("disconnected"),
        }
    }

    /// The others are about to connect anyway, or ask the user something.
    pub fn can_reconnect(self) -> bool {
        matches!(self, Self::Connected | Self::Disconnected)
    }
}

/// What a pane wants from the window around it.
pub enum Request {
    StateChanged,
    /// There is output that was not marked as unseen yet.
    Output,
    /// Something to show in the status bar.
    Message(String),
    /// The pane was clicked or got the keyboard in another way.
    Activate,
    Split(Side),
    Close,
    Reconnect,
    /// The user left the session, so the pane is not needed any more.
    Left,
    /// Save the address as a connection.
    Save,
    /// Go to the pane on this side.
    GoTo(Side),
    /// Another pane was dropped on this one.
    Drop(PaneId, Side),
    /// Connections from the tree were dropped on this pane.
    Open(Vec<ConnectionId>, Side),
}

/// What a pane connects to.
#[derive(Debug, Clone)]
pub enum Source {
    /// Given on the command line or in the quick connect dialog.
    Address {
        target: Target,
        login: Login,
        key_file: Option<PathBuf>,
    },
    /// Something in the tree, with its settings at the time of connecting.
    Saved(ConnectionId),
}

/// What is dragged: a pane of this window. A type of its own, so that nothing
/// else accepts it.
#[derive(Debug, Clone, Copy, glib::Boxed)]
#[boxed_type(name = "RopewalkDraggedPane")]
pub struct DraggedPane(pub PaneId);

/// The name is read out, the help text is shown.
fn header_button(icon: &impl IsA<gtk::Widget>, name: &str, help: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(icon)
        .tooltip_text(help)
        .focus_on_click(false)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

type MakeRequest = fn() -> Request;
type Callback = Box<dyn Fn(&Rc<Pane>, Request)>;

pub struct Pane {
    pub id: PaneId,
    pub root: gtk::Overlay,
    content: gtk::Box,
    header: gtk::Box,
    view: TermView,
    state_label: gtk::Label,
    message: gtk::Label,
    /// Covers the half that a dropped pane would get.
    drop_mark: gtk::Box,
    name_label: gtk::Label,
    /// For example "PRODUCTION", if the connection has one.
    label: gtk::Label,
    /// Shown while the command bar sends to this pane.
    receives_dot: gtk::Box,
    receives: Cell<bool>,
    find: Rc<Find>,
    source: RefCell<Source>,
    /// Offered as long as the session belongs to no saved connection.
    save_button: gtk::Button,
    /// "Save", if there is room for it.
    save_text: gtk::Label,
    reconnect_button: gtk::Button,
    /// Who logged in last. The name may have been typed in the login dialog.
    user: RefCell<Option<String>>,
    /// As used last. For a saved connection that has been deleted, it stays.
    route: RefCell<Route>,
    look: RefCell<Look>,
    library: Rc<Library>,
    safe: Rc<Safe>,
    sessions: Sessions,
    session: RefCell<Option<Session>>,
    /// Counts the reconnects. What an older session still reports is ignored.
    attempt: Cell<u64>,
    state: Cell<State>,
    /// A log is being written.
    logging: Cell<bool>,
    /// Why there is no complete log of this session.
    log_problem: RefCell<Option<String>>,
    /// Whether to mark this pane as the active one.
    active: Cell<bool>,
    dragged: Cell<bool>,
    size: Cell<Option<TerminalSize>>,
    /// When something was last typed in this session or sent to it.
    last_input: Cell<Option<Instant>>,
    /// The output that comes with every login is over.
    started: Cell<bool>,
    /// Output arrived while the tab was in the background.
    unseen: Cell<bool>,
    dialogs: Rc<dialogs::Queue>,
    dialog: RefCell<Option<adw::AlertDialog>>,
    callback: Callback,
}

impl Pane {
    /// The session starts once the terminal knows its size. `None` if the
    /// connection does not exist.
    pub fn new(
        id: PaneId,
        sessions: &Sessions,
        dialogs: &Rc<dialogs::Queue>,
        library: &Rc<Library>,
        safe: &Rc<Safe>,
        source: Source,
        callback: impl Fn(&Rc<Self>, Request) + 'static,
    ) -> Option<Rc<Self>> {
        let route = match &source {
            Source::Address { target, login, .. } => Route {
                name: target.to_string(),
                target: target.clone(),
                login: login.clone(),
                jumps: Ok(Vec::new()),
                commands: Vec::new(),
                algorithms: Algorithms::default(),
            },
            Source::Saved(id) => library.route(id)?,
        };
        let save_text = gtk::Label::builder().label("Save").visible(false).build();
        let save_content = gtk::Box::builder().spacing(5).build();
        save_content.append(&icons::new_connection());
        save_content.append(&save_text);
        let save_button = header_button(
            &save_content,
            "Save as connection",
            "Save this address as a connection",
        );
        save_button.add_css_class("save");
        save_button.set_visible(matches!(source, Source::Address { .. }));
        let reconnect_button = header_button(&icons::reconnect(), "Reconnect", "Reconnect");
        let name_label = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .css_classes(["name"])
            .build();
        let state_label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["state"])
            .build();
        let receives_dot = gtk::Box::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .tooltip_text(RECEIVES)
            .accessible_role(gtk::AccessibleRole::Img)
            .css_classes(["receives-dot"])
            .build();
        receives_dot.update_property(&[gtk::accessible::Property::Label(RECEIVES)]);
        let header = gtk::Box::builder()
            .tooltip_text("Drag to move this session to another pane or tab")
            .css_classes(["pane-header"])
            .build();
        header.append(&receives_dot);
        let label = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .has_tooltip(true)
            .css_classes(["pane-label"])
            .build();
        label.connect_query_tooltip(|label, _, _, _, tooltip| {
            tooltip.set_text(Some(&label.label()));
            label.layout().is_ellipsized()
        });
        header.append(&name_label);
        header.append(&label);
        header.append(&state_label);
        header.set_layout_manager(Some(HeaderLayout::new(&Parts {
            dot: receives_dot.clone().upcast(),
            name: name_label.clone().upcast(),
            label: label.clone().upcast(),
            state: state_label.clone().upcast(),
            reconnect: reconnect_button.clone().upcast(),
        })));

        let view = TermView::new();
        let find = Find::new(view.vte());
        let message = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .can_focus(false)
            .visible(false)
            .css_classes(["pane-message"])
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["pane"])
            .build();
        content.append(&header);
        content.append(&find.root);
        content.append(&view);
        content.append(&message);
        let drop_mark = gtk::Box::builder()
            .can_target(false)
            .visible(false)
            .css_classes(["drop-mark"])
            .build();
        let root = gtk::Overlay::builder()
            .child(&content)
            .overflow(gtk::Overflow::Hidden)
            .build();
        root.add_overlay(&drop_mark);

        let pane = Rc::new(Self {
            id,
            root,
            content,
            header,
            view,
            state_label,
            message,
            drop_mark,
            name_label,
            label,
            receives_dot,
            receives: Cell::default(),
            find,
            source: RefCell::new(source),
            save_button,
            save_text,
            reconnect_button,
            user: RefCell::default(),
            route: RefCell::new(route),
            look: RefCell::default(),
            library: library.clone(),
            safe: safe.clone(),
            sessions: sessions.clone(),
            session: RefCell::default(),
            attempt: Cell::default(),
            state: Cell::new(State::New),
            logging: Cell::default(),
            log_problem: RefCell::default(),
            active: Cell::default(),
            dragged: Cell::default(),
            size: Cell::default(),
            last_input: Cell::default(),
            started: Cell::default(),
            unseen: Cell::default(),
            dialogs: dialogs.clone(),
            dialog: RefCell::default(),
            callback: Box::new(callback),
        });
        pane.add_buttons();
        pane.connect_terminal();
        pane.connect_keys();
        pane.connect_middle_click();
        pane.connect_focus();
        pane.connect_drag();
        pane.connect_drop();
        pane.explain_name();
        pane.show_name();
        pane.show_state();
        pane.show_look(Look::default());
        pane.refresh_look();
        Some(pane)
    }

    pub fn name(&self) -> String {
        self.route.borrow().name.clone()
    }

    fn show_name(&self) {
        let route = self.route.borrow();
        self.name_label.set_label(&route.name);
    }

    /// The address, unless it is the name and can be read there.
    fn explain_name(self: &Rc<Self>) {
        self.name_label.set_has_tooltip(true);
        let weak = Rc::downgrade(self);
        self.name_label
            .connect_query_tooltip(move |label, _, _, _, tooltip| {
                let Some(pane) = weak.upgrade() else {
                    return false;
                };
                let address = pane.route.borrow().target.to_string();
                tooltip.set_text(Some(&address));
                address != label.label().as_str() || label.layout().is_ellipsized()
            });
    }

    /// Label, colors and highlighting follow the settings at once, unlike
    /// everything else.
    pub fn refresh_look(&self) {
        self.view.use_settings(self.library.terminal());
        // A connection that was deleted keeps the look it had.
        let Some(look) = self.library.look(self.saved().as_ref()) else {
            return;
        };
        let old = self.look.borrow().clone();
        let same_words = match (&old.highlighter, &look.highlighter) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same_words && let Some(session) = &*self.session.borrow() {
            session.highlight(look.highlighter.clone());
        }
        if !same_words || old.scheme != look.scheme || old.label != look.label {
            self.show_look(look);
        }
    }

    fn show_look(&self, look: Look) {
        style::set_scheme(&self.content, look.scheme);
        self.view.set_scheme(look.scheme);
        if let Label::Shown { text, color } = &look.label {
            self.label.set_label(text);
            style::set_label_color(&self.label, *color);
        }
        self.label.set_visible(look.label != Label::None);
        self.look.replace(look);
    }

    pub fn label(&self) -> Label {
        self.look.borrow().label.clone()
    }

    /// The connection in the tree, if this session belongs to one.
    pub fn saved(&self) -> Option<ConnectionId> {
        match &*self.source.borrow() {
            Source::Saved(id) => Some(id.clone()),
            Source::Address { .. } => None,
        }
    }

    pub fn source(&self) -> Source {
        self.source.borrow().clone()
    }

    /// Who logged in last, if that has worked before.
    pub fn user(&self) -> Option<String> {
        self.user.borrow().clone()
    }

    /// From now on, the session belongs to this connection. Its settings apply
    /// at the next connect.
    pub fn set_saved(self: &Rc<Self>, id: Id) {
        let id = ConnectionId::Local(id);
        self.source.replace(Source::Saved(id.clone()));
        self.save_button.set_visible(false);
        if let Some(route) = self.library.route(&id) {
            self.route.borrow_mut().name = route.name;
        }
        self.show_name();
        self.refresh_look();
        self.request(Request::StateChanged);
    }

    pub fn focus(&self) {
        self.view.vte().grab_focus();
    }

    pub fn state(&self) -> State {
        self.state.get()
    }

    pub fn is_connected(&self) -> bool {
        self.state.get() == State::Connected
    }

    pub fn is_logging(&self) -> bool {
        self.logging.get()
    }

    /// The pane is on the screen now, so it does not wait for its turn.
    pub fn hurry(&self) {
        if self.state.get() == State::Connecting
            && let Some(session) = &*self.session.borrow()
        {
            session.hurry();
        }
    }

    pub fn has_unseen_output(&self) -> bool {
        self.unseen.get()
    }

    pub fn set_unseen_output(&self, unseen: bool) {
        self.unseen.set(unseen);
    }

    /// Marks the pane that shortcuts and menus act on.
    pub fn set_active(&self, active: bool) {
        if self.active.replace(active) != active {
            self.show_state();
        }
    }

    /// Whether the command bar sends to this pane.
    pub fn receives(&self) -> bool {
        self.receives.get()
    }

    /// Marks the pane as a target of the command bar.
    pub fn set_receives(&self, receives: bool) {
        self.receives.set(receives);
        self.receives_dot.set_visible(receives);
        if receives {
            self.header.add_css_class("receives");
        } else {
            self.header.remove_css_class("receives");
        }
    }

    /// Sends what the command bar contains. Returns whether the session took it.
    pub fn send(&self, bytes: Vec<u8>) -> bool {
        match &*self.session.borrow() {
            Some(session) if self.is_connected() => {
                self.last_input.set(Some(Instant::now()));
                session.send(bytes).is_ok()
            }
            _ => false,
        }
    }

    pub fn find(&self) {
        self.find.open();
    }

    /// Ends the session and the connection.
    pub fn close(&self) {
        self.session.take();
        self.logging.set(false);
        self.state.set(State::Disconnected);
        self.close_dialog();
    }

    fn request(self: &Rc<Self>, request: Request) {
        (self.callback)(self, request);
    }

    fn add_buttons(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.save_button.connect_clicked(move |_| {
            if let Some(pane) = weak.upgrade() {
                pane.request(Request::Save);
            }
        });
        self.header.append(&self.save_button);
        let weak = Rc::downgrade(self);
        self.reconnect_button.connect_clicked(move |_| {
            if let Some(pane) = weak.upgrade() {
                pane.request(Request::Reconnect);
            }
        });
        self.header.append(&self.reconnect_button);
        let close = gtk::Image::from_icon_name("window-close-symbolic");
        let (right, down) = (icons::split(Axis::Row), icons::split(Axis::Column));
        let buttons: [(gtk::Widget, &str, &str, MakeRequest); 3] = [
            (right.upcast(), "Split right", "split-right", || {
                Request::Split(Side::Right)
            }),
            (down.upcast(), "Split down", "split-down", || {
                Request::Split(Side::Bottom)
            }),
            (close.upcast(), "Close pane", "close-pane", || {
                Request::Close
            }),
        ];
        for (icon, name, action, request) in buttons {
            let button = header_button(&icon, name, &shortcuts::with_keys(name, action));
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(pane) = weak.upgrade() {
                    pane.request(request());
                }
            });
            self.header.append(&button);
        }
    }

    fn connect_focus(self: &Rc<Self>) {
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_enter(move |_| {
            if let Some(pane) = weak.upgrade() {
                pane.request(Request::Activate);
            }
        });
        self.root.add_controller(focus);

        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, _, _| {
            if let Some(pane) = weak.upgrade() {
                pane.focus();
            }
        });
        self.header.add_controller(click);
    }

    /// The header can be dragged to move the pane.
    fn connect_drag(self: &Rc<Self>) {
        let source = gtk::DragSource::builder()
            .actions(gdk::DragAction::MOVE)
            .content(&gdk::ContentProvider::for_value(
                &DraggedPane(self.id).to_value(),
            ))
            .build();
        let weak = Rc::downgrade(self);
        source.connect_drag_begin(move |source, _| {
            if let Some(pane) = weak.upgrade() {
                pane.dragged.set(true);
                // A still picture: the pane itself may move meanwhile.
                let picture = gtk::WidgetPaintable::new(Some(&pane.header)).current_image();
                source.set_icon(Some(&picture), 12, 12);
            }
        });
        let weak = Rc::downgrade(self);
        source.connect_drag_end(move |_, _, _| {
            if let Some(pane) = weak.upgrade() {
                pane.dragged.set(false);
            }
        });
        self.header.add_controller(source);
    }

    /// Another pane or a connection can be dropped here. The nearest side decides where.
    fn connect_drop(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::MOVE);
        target.set_types(&[DraggedPane::static_type(), DraggedItems::static_type()]);
        // To know early what is being dragged.
        target.set_preload(true);
        target.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        let over = move |target: &gtk::DropTarget, x: f64, y: f64| {
            let useful = target
                .value()
                .and_then(|value| value.get::<DraggedItems>().ok())
                .is_none_or(|items| !items.connections.is_empty());
            let pane = weak.upgrade();
            let Some(pane) = pane.filter(|pane| useful && !pane.dragged.get()) else {
                return gdk::DragAction::empty();
            };
            pane.mark_drop(Some(pane.side_at(x, y)));
            gdk::DragAction::MOVE
        };
        target.connect_enter(over.clone());
        target.connect_motion(over);
        let weak = Rc::downgrade(self);
        target.connect_leave(move |_| {
            if let Some(pane) = weak.upgrade() {
                pane.mark_drop(None);
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, x, y| {
            let Some(pane) = weak.upgrade() else {
                return false;
            };
            pane.mark_drop(None);
            if let Ok(items) = value.get::<DraggedItems>() {
                if items.connections.is_empty() {
                    return false;
                }
                pane.request(Request::Open(items.connections, pane.side_at(x, y)));
                return true;
            }
            match value.get::<DraggedPane>() {
                Ok(DraggedPane(id)) if id != pane.id => {
                    pane.request(Request::Drop(id, pane.side_at(x, y)));
                    true
                }
                _ => false,
            }
        });
        self.root.add_controller(target);
    }

    fn side_at(&self, x: f64, y: f64) -> Side {
        let (width, height) = (self.root.width(), self.root.height());
        Side::nearest(x, y, width.into(), height.into())
    }

    fn mark_drop(&self, side: Option<Side>) {
        let mark = &self.drop_mark;
        let (width, height) = (self.root.width() / 2, self.root.height() / 2);
        let on = |wanted: Side, size: i32| if side == Some(wanted) { size } else { 0 };
        mark.set_margin_start(on(Side::Right, width));
        mark.set_margin_end(on(Side::Left, width));
        mark.set_margin_top(on(Side::Bottom, height));
        mark.set_margin_bottom(on(Side::Top, height));
        mark.set_visible(side.is_some());
    }

    fn connect_terminal(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.view.on_size(move |size| {
            let Some(pane) = weak.upgrade() else { return };
            pane.size.set(Some(size));
            // Not while the sizes are being given out.
            let weak = Rc::downgrade(&pane);
            glib::idle_add_local_once(move || {
                if let Some(pane) = weak.upgrade() {
                    pane.save_text
                        .set_visible(pane.root.width() >= ROOM_FOR_TEXT);
                }
            });
            if pane.state.get() == State::New {
                pane.start(size);
            } else if let Some(session) = &*pane.session.borrow() {
                session.resize(size);
            }
        });
        let weak = Rc::downgrade(self);
        self.view.on_input(move |bytes| {
            let Some(pane) = weak.upgrade() else { return };
            let refused = match &*pane.session.borrow() {
                Some(session) => {
                    if !is_answer(&bytes) {
                        pane.last_input.set(Some(Instant::now()));
                    }
                    session.send(bytes).err()
                }
                None => None,
            };
            if let Some(error) = refused {
                pane.show_message(&error.to_string(), true);
            }
        });
    }

    /// Connects again in the same terminal, with its current size. A session
    /// that is still connected is closed, without asking.
    pub fn reconnect(self: &Rc<Self>) {
        if !self.state.get().can_reconnect() {
            return;
        }
        self.hide_message();
        let Some(size) = self.size.get() else { return };
        self.attempt.set(self.attempt.get() + 1);
        let old = self.session.take();
        if old.is_some() {
            // Its end is not handled any more, so this is done here.
            drop(old);
            self.view.vte().feed(AFTER_DISCONNECT);
            self.close_dialog();
            self.set_logging(false);
        }
        self.view.vte().feed(BEFORE_RECONNECT);
        let time = glib::DateTime::now_local().and_then(|now| now.format("%Y-%m-%d %H:%M:%S"));
        let mark = session_mark(time.ok().as_deref());
        self.view.vte().feed(mark.as_bytes());
        self.start(size);
    }

    /// Gives the space of the message to the terminal at once and not with the
    /// next frame. Otherwise a new session would start with the old size, and
    /// some devices ignore later changes.
    fn hide_message(&self) {
        if !self.message.is_visible() {
            return;
        }
        self.message.set_visible(false);
        let (width, height) = (self.root.width(), self.root.height());
        if width > 0 && height > 0 {
            // GTK wants to be asked for the size first.
            self.content.measure(gtk::Orientation::Horizontal, -1);
            self.content.measure(gtk::Orientation::Vertical, width);
            self.content.allocate(width, height, -1, None);
        }
    }

    fn start(self: &Rc<Self>, size: TerminalSize) {
        // Set before anything else, so that Enter cannot start a second one.
        // The settings may have changed since the last time.
        if let Some(route) = self.saved().and_then(|id| self.library.route(&id)) {
            self.route.replace(route);
            self.show_name();
        }
        let problem = self.route.borrow().jumps.as_ref().err().cloned();
        if let Some(problem) = problem {
            self.ended(&problem, true);
            return;
        }
        let credential = self.route.borrow().login.credential();
        let Some(credential) = credential else {
            self.connect(size, None);
            return;
        };
        let vault = &self.safe.vault;
        if vault.status() == Status::Open {
            self.connect_with(size, vault.get(credential).ok());
            return;
        }
        self.set_state(State::Waiting);
        let (weak, safe) = (Rc::downgrade(self), self.safe.clone());
        glib::spawn_future_local(async move {
            let found = safe.credential(credential).await;
            // It may have been closed in the meantime.
            let Some(pane) = weak.upgrade().filter(|p| p.state.get() == State::Waiting) else {
                return;
            };
            let size = pane.size.get().unwrap_or(size);
            match found {
                Found::Credential(credential) => pane.connect_with(size, Some(credential)),
                Found::Gone => pane.connect_with(size, None),
                Found::Refused => pane.ended(
                    "The vault is locked, so the saved login cannot be used.",
                    true,
                ),
            }
        });
    }

    /// `None` if the credential does not exist.
    fn connect_with(self: &Rc<Self>, size: TerminalSize, credential: Option<Arc<Credential>>) {
        match credential {
            Some(credential) => {
                self.route.borrow_mut().target.user = Some(credential.user.clone());
                self.show_name();
                self.connect(size, Some(&credential));
            }
            None => {
                let is_own = matches!(self.route.borrow().login, Login::Own { .. });
                self.connect(size, None);
                self.show_message(
                    match self.saved() {
                        Some(_) if is_own => {
                            "The own login for this connection is not in the vault. Enter it again \
                             in the settings where it is set."
                        }
                        Some(ConnectionId::Device(_)) => {
                            "The credential for this device no longer exists. Choose another one \
                             for its group or its inventory server."
                        }
                        Some(ConnectionId::Local(_)) => {
                            "The credential for this connection no longer exists. Edit the \
                             connection to choose another one."
                        }
                        None => "The chosen credential no longer exists.",
                    },
                    false,
                );
            }
        }
    }

    fn connect(self: &Rc<Self>, size: TerminalSize, credential: Option<&Credential>) {
        self.set_state(State::Connecting);
        let Some(path) = KnownHosts::default_path() else {
            self.set_state(State::Disconnected);
            self.show_message(
                "Your home folder was not found, so host keys cannot be checked.",
                true,
            );
            return;
        };
        let Route {
            target,
            login,
            jumps,
            commands,
            algorithms,
            ..
        } = self.route.borrow().clone();
        let mut options = Options::new(target, KnownHosts::new(path), size);
        // Not on the screen, so nobody waits for it.
        options.in_turn = !self.root.is_mapped();
        // Checked before.
        options.jumps = jumps.unwrap_or_default();
        options.commands = commands;
        options.algorithms = algorithms;
        if let Login::Agent { key, .. } = login {
            options.agent = Some(AgentLogin {
                socket: agent_socket(),
                key,
            });
        }
        if let Source::Address { key_file, .. } = &*self.source.borrow() {
            options.key_file.clone_from(key_file);
        }
        if let Some(credential) = credential {
            options.use_credential(credential);
        }
        // As it is now. Later changes do not affect this session.
        options.log = self.saved().and_then(|id| self.library.log(&id));
        options.highlighter = self.look.borrow().highlighter.clone();
        self.log_problem.take();
        self.last_input.take();
        self.started.set(false);
        let (session, events) = Session::start(&self.sessions, options);
        self.session.replace(Some(session));
        glib::spawn_future_local(follow(Rc::downgrade(self), self.attempt.get(), events));
    }

    fn handle(self: &Rc<Self>, event: Event) {
        match event {
            Event::Connecting => self.set_state(State::Connecting),
            Event::WaitingForUser => self.set_state(State::Waiting),
            Event::LoggedIn { user } => {
                self.user.replace(Some(user));
            }
            Event::Connected => {
                self.set_state(State::Connected);
                self.request(Request::Message(format!("{}: connected.", self.name())));
            }
            Event::Started => self.started.set(true),
            Event::Output(bytes) => {
                self.view.vte().feed(&bytes);
                // An answer to some input is news, however early it comes.
                let is_news = self.started.get() || self.last_input.get().is_some();
                // Only once, because output can arrive very often.
                if is_news && self.is_connected() && !self.unseen.get() {
                    self.request(Request::Output);
                }
            }
            Event::Prompt(Prompt::Credential { id, reply }) => {
                let safe = self.safe.clone();
                glib::spawn_future_local(async move {
                    match safe.credential(id).await {
                        Found::Credential(credential) => reply.send(Some(credential)),
                        Found::Gone => reply.send(None),
                        // Without an answer, the session ends.
                        Found::Refused => {}
                    }
                });
            }
            Event::Prompt(prompt) => self.show_dialog(dialogs::for_prompt(prompt)),
            Event::Notice(text) => self.show_message(&text, false),
            Event::LogStarted => self.set_logging(true),
            Event::LogFailed(reason) => {
                self.set_logging(false);
                let text = format!(
                    "This session is no longer logged, because the log could not be written: \
                     {reason}. The session itself goes on."
                );
                self.show_message(&text, true);
                self.log_problem.replace(Some(reason));
            }
            Event::Disconnected(end) => {
                self.session.take();
                self.set_logging(false);
                self.view.vte().feed(AFTER_DISCONNECT);
                self.close_dialog();
                let log_problem = self.log_problem.take();
                let since_input = self.last_input.take().map(|time| time.elapsed());
                let closes = end.closes_pane(since_input, log_problem.is_none());
                let (text, problem) = match end {
                    End::Finished {
                        exit_status: None | Some(0),
                    } => ("The session has ended.".to_owned(), false),
                    End::Finished {
                        exit_status: Some(status),
                    } => (
                        format!("The session has ended with status {status}."),
                        false,
                    ),
                    End::Killed => ("The shell was stopped on the server.".to_owned(), true),
                    End::Failed(error) => (error.to_string(), true),
                };
                // The warning must not disappear with the session.
                match log_problem {
                    Some(reason) => {
                        self.ended(&format!("{text}\nThe log is not complete: {reason}."), true)
                    }
                    None => self.ended(&text, problem),
                }
                if closes {
                    self.request(Request::Left);
                }
            }
        }
    }

    fn ended(self: &Rc<Self>, text: &str, problem: bool) {
        self.set_state(State::Disconnected);
        self.show_message(text, problem);
        self.message
            .set_label(&format!("{text}\nPress Enter to connect again."));
    }

    fn set_state(self: &Rc<Self>, state: State) {
        if self.state.replace(state) != state {
            self.show_state();
            self.request(Request::StateChanged);
        }
    }

    fn set_logging(self: &Rc<Self>, logging: bool) {
        if self.logging.replace(logging) != logging {
            self.show_state();
            self.request(Request::StateChanged);
        }
    }

    fn show_state(&self) {
        let mut parts = Vec::new();
        if self.active.get() {
            parts.push("active");
            self.header.add_css_class("active");
        } else {
            self.header.remove_css_class("active");
        }
        parts.extend(self.state.get().text());
        if self.logging.get() {
            parts.push("logging");
        }
        self.state_label.set_label(&parts.join(", "));
        self.reconnect_button
            .set_sensitive(self.state.get().can_reconnect());
    }

    fn show_message(self: &Rc<Self>, text: &str, problem: bool) {
        self.message.set_label(text);
        if problem {
            self.message.add_css_class("problem");
        } else {
            self.message.remove_css_class("problem");
        }
        self.message.set_visible(true);
        self.request(Request::Message(format!("{}: {text}", self.name())));
    }

    fn show_dialog(self: &Rc<Self>, dialog: adw::AlertDialog) {
        self.close_dialog();
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |closed| {
            let Some(pane) = weak.upgrade() else { return };
            // It may have been replaced by the next one already.
            let current = pane.dialog.borrow().as_ref() == Some(closed);
            if current {
                pane.dialog.take();
            }
        });
        self.dialog.replace(Some(dialog.clone()));
        self.dialogs.show(dialog);
    }

    fn close_dialog(&self) {
        // Taken out first, because closing runs the handler above.
        let dialog = self.dialog.take();
        if let Some(dialog) = dialog {
            self.dialogs.dismiss(&dialog);
        }
    }

    /// Copy, paste, reconnect and going to another pane. All ways to paste come through here, so that text with
    /// a line break is shown first, unless that is switched off.
    fn connect_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |keys, key, _, modifiers| {
            use gdk::ModifierType as M;
            let Some(pane) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            // The window comes first, so its action is not possible right now.
            // The terminal would send the key to the server.
            let event = keys.current_event();
            let event = event
                .as_ref()
                .and_then(|e| e.downcast_ref::<gdk::KeyEvent>());
            if event.is_some_and(shortcuts::is_of_the_window) {
                return glib::Propagation::Stop;
            }
            let shift = modifiers.contains(M::SHIFT_MASK);
            let control = modifiers.contains(M::CONTROL_MASK);
            let alt = modifiers.contains(M::ALT_MASK);
            if alt && !shift && !control {
                let side = match key {
                    gdk::Key::Left => Side::Left,
                    gdk::Key::Right => Side::Right,
                    gdk::Key::Up => Side::Top,
                    gdk::Key::Down => Side::Bottom,
                    _ => return glib::Propagation::Proceed,
                };
                // With a single pane, the keys belong to the program inside.
                if !pane.active.get() {
                    return glib::Propagation::Proceed;
                }
                pane.request(Request::GoTo(side));
                return glib::Propagation::Stop;
            }
            if !alt && !shift && !control {
                let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
                if enter && pane.state.get() == State::Disconnected {
                    pane.reconnect();
                    return glib::Propagation::Stop;
                }
            }
            if alt || !shift {
                return glib::Propagation::Proceed;
            }
            match (key, control) {
                (gdk::Key::C | gdk::Key::c, true) => {
                    pane.view.vte().copy_clipboard_format(vte4::Format::Text);
                }
                (gdk::Key::V | gdk::Key::v | gdk::Key::Insert | gdk::Key::KP_Insert, true) => {
                    pane.paste(pane.root.clipboard());
                }
                (gdk::Key::Insert | gdk::Key::KP_Insert, false) => {
                    pane.paste(pane.root.primary_clipboard());
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.view.add_controller(keys);
    }

    fn connect_middle_click(self: &Rc<Self>) {
        let middle_click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_MIDDLE)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = Rc::downgrade(self);
        middle_click.connect_pressed(move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(pane) = weak.upgrade() {
                pane.focus();
                pane.paste(pane.root.primary_clipboard());
            }
        });
        self.view.add_controller(middle_click);
    }

    fn paste(self: &Rc<Self>, clipboard: gdk::Clipboard) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // An error means that there is no text to paste.
            let Ok(Some(text)) = clipboard.read_text_future().await else {
                return;
            };
            let Some(pane) = weak.upgrade() else { return };
            if pane.session.borrow().is_none() || pane.dialog.borrow().is_some() {
                return;
            }
            let ask = pane.library.terminal().confirm_paste;
            if ask && text.contains(['\n', '\r']) {
                let vte = pane.view.vte().clone();
                pane.show_dialog(dialogs::paste(&text, move |text| vte.paste_text(text)));
            } else {
                pane.view.vte().paste_text(&text);
            }
        });
    }
}

/// Shows what the session reports, until it ends, the pane is gone or it has
/// connected again.
async fn follow(pane: Weak<Pane>, attempt: u64, events: async_channel::Receiver<Event>) {
    let mut fed = 0;
    while let Ok(event) = events.recv().await {
        let pane = pane.upgrade().filter(|p| p.attempt.get() == attempt);
        let Some(pane) = pane else { return };
        if let Event::Output(bytes) = &event {
            fed += bytes.len();
        }
        pane.handle(event);
        if fed >= FEED_BEFORE_PAUSE {
            fed = 0;
            drop(pane);
            glib::timeout_future(Duration::from_millis(1)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{State, session_mark};

    #[test]
    fn a_new_session_is_marked() {
        let mark = session_mark(Some("2026-12-27 19:31:18"));
        assert!(mark.contains("──── New session · 2026-12-27 19:31:18 ────"));
        // Lines of its own, and the colors are normal again afterward.
        assert!(mark.starts_with("\r\n") && mark.ends_with("\x1b[0m\r\n\r\n"));
        assert!(session_mark(None).contains("──── New session ────"));
    }

    #[test]
    fn only_settled_sessions_reconnect() {
        assert!(State::Connected.can_reconnect());
        assert!(State::Disconnected.can_reconnect());
        assert!(!State::New.can_reconnect());
        assert!(!State::Connecting.can_reconnect());
        assert!(!State::Waiting.can_reconnect());
    }
}
