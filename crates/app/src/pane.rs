//! One session on screen: header, terminal and a line for messages.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};
use ropewalk_core::Target;
use ropewalk_core::known_hosts::KnownHosts;
use ropewalk_core::session::{End, Event, Options, Session, TerminalSize};
use vte4::prelude::*;

use crate::dialogs;
use crate::term_view::TermView;

/// After this much output the window gets time to draw and react.
const FEED_BEFORE_PAUSE: usize = 256 * 1024;

pub struct Pane {
    pub root: gtk::Box,
    view: TermView,
    state: gtk::Label,
    message: gtk::Label,
    target: Target,
    key_file: Option<PathBuf>,
    runtime: tokio::runtime::Handle,
    session: RefCell<Option<Session>>,
    started: Cell<bool>,
    dialog: RefCell<Option<adw::AlertDialog>>,
}

impl Pane {
    /// The session starts once the terminal knows its size.
    pub fn new(
        runtime: &tokio::runtime::Handle,
        target: Target,
        key_file: Option<PathBuf>,
    ) -> Rc<Self> {
        let name = gtk::Label::builder()
            .label(target.to_string())
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let state = gtk::Label::builder().css_classes(["state"]).build();
        let header = gtk::Box::builder()
            .spacing(10)
            .css_classes(["pane-header"])
            .build();
        header.append(&name);
        header.append(&state);

        let view = TermView::new();
        let message = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .can_focus(false)
            .visible(false)
            .css_classes(["pane-message"])
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["pane"])
            .build();
        root.append(&header);
        root.append(&view);
        root.append(&message);

        let pane = Rc::new(Self {
            root,
            view,
            state,
            message,
            target,
            key_file,
            runtime: runtime.clone(),
            session: RefCell::default(),
            started: Cell::default(),
            dialog: RefCell::default(),
        });
        pane.connect_terminal();
        pane.connect_clipboard();
        pane
    }

    pub fn focus(&self) {
        self.view.vte().grab_focus();
    }

    /// Ends the session and the connection.
    pub fn close(&self) {
        self.session.take();
        self.close_dialog();
    }

    fn connect_terminal(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.view.on_size(move |size| {
            let Some(pane) = weak.upgrade() else { return };
            if !pane.started.replace(true) {
                pane.start(size);
            } else if let Some(session) = &*pane.session.borrow() {
                session.resize(size);
            }
        });
        let weak = Rc::downgrade(self);
        self.view.on_input(move |bytes| {
            let Some(pane) = weak.upgrade() else { return };
            let refused = match &*pane.session.borrow() {
                Some(session) => session.send(bytes).err(),
                None => None,
            };
            if let Some(error) = refused {
                pane.show_message(&error.to_string(), true);
            }
        });
    }

    fn start(self: &Rc<Self>, size: TerminalSize) {
        let Some(path) = KnownHosts::default_path() else {
            self.set_state("disconnected");
            self.show_message(
                "Your home folder was not found, so host keys cannot be checked.",
                true,
            );
            return;
        };
        let mut options = Options::new(self.target.clone(), KnownHosts::new(path), size);
        options.key_file.clone_from(&self.key_file);
        let (session, events) = Session::start(&self.runtime, options);
        self.session.replace(Some(session));
        glib::spawn_future_local(follow(Rc::downgrade(self), events));
    }

    fn handle(self: &Rc<Self>, event: Event) {
        match event {
            Event::Connecting => self.set_state("connecting"),
            Event::WaitingForUser => self.set_state("waiting for you"),
            Event::Connected => {
                self.set_state("connected");
                self.focus();
            }
            Event::Output(bytes) => self.view.vte().feed(&bytes),
            Event::Prompt(prompt) => self.show_dialog(dialogs::for_prompt(prompt)),
            Event::Notice(text) => self.show_message(&text, false),
            Event::Disconnected(end) => {
                self.session.take();
                self.close_dialog();
                self.set_state("disconnected");
                match end {
                    End::Finished {
                        exit_status: None | Some(0),
                    } => {
                        self.show_message("The session has ended.", false);
                    }
                    End::Finished {
                        exit_status: Some(status),
                    } => {
                        self.show_message(
                            &format!("The session has ended with status {status}."),
                            false,
                        );
                    }
                    End::Failed(error) => self.show_message(&error.to_string(), true),
                }
            }
        }
    }

    fn set_state(&self, text: &str) {
        self.state.set_label(text);
    }

    fn show_message(&self, text: &str, problem: bool) {
        self.message.set_label(text);
        if problem {
            self.message.add_css_class("problem");
        } else {
            self.message.remove_css_class("problem");
        }
        self.message.set_visible(true);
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
                pane.focus();
            }
        });
        dialog.present(Some(&self.root));
        self.dialog.replace(Some(dialog));
    }

    fn close_dialog(&self) {
        // Taken out first, because closing runs the handler above.
        let dialog = self.dialog.take();
        if let Some(dialog) = dialog {
            dialog.force_close();
        }
    }

    /// Copy and paste. All ways to paste come through here, so that text with
    /// a line break is always shown first.
    fn connect_clipboard(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            use gdk::ModifierType as M;
            let Some(pane) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let shift = modifiers.contains(M::SHIFT_MASK);
            let control = modifiers.contains(M::CONTROL_MASK);
            if modifiers.contains(M::ALT_MASK) || !shift {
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
            if text.contains(['\n', '\r']) {
                let vte = pane.view.vte().clone();
                let pasted = text.clone();
                pane.show_dialog(dialogs::paste(&text, move || vte.paste_text(&pasted)));
            } else {
                pane.view.vte().paste_text(&text);
            }
        });
    }
}

/// Shows what the session reports, until it ends or the pane is gone.
async fn follow(pane: Weak<Pane>, events: async_channel::Receiver<Event>) {
    let mut fed = 0;
    while let Ok(event) = events.recv().await {
        let Some(pane) = pane.upgrade() else { return };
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
