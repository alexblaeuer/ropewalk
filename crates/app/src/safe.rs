//! The vault as the window sees it: asks for the master password when it is
//! needed, and locks after a time without activity.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use adw::prelude::*;
use gtk::{gdk, glib};
use ropewalk_core::storage::VaultSettings;
use ropewalk_core::tree::Id;
use ropewalk_core::vault::{Credential, MIN_PASSWORD, Status, Vault, VaultError};
use secrecy::ExposeSecret;

use crate::credentials;
use crate::dialogs::{self, Ask, CONTINUE, Form, Queue};
use crate::library::Library;
use crate::words;

/// How often to look whether it is time to lock.
const CHECK_EVERY: Duration = Duration::from_secs(5);

/// Returns `false` once it is no longer interested.
type Listener = Box<dyn Fn() -> bool>;

/// Result of looking for the credential of a connection.
pub enum Found {
    Credential(Arc<Credential>),
    /// Deleted, or from the vault of another computer.
    Gone,
    /// The vault stays locked.
    Refused,
}

pub struct Safe {
    pub vault: Vault,
    pub library: Rc<Library>,
    pub dialogs: Rc<Queue>,
    settings: RefCell<VaultSettings>,
    last_used: Cell<SystemTime>,
    /// Those who need the vault. They all share one dialog.
    waiting: RefCell<Vec<async_channel::Sender<bool>>>,
    /// The dialog that asks for the master password.
    asking: RefCell<Option<adw::AlertDialog>>,
    /// Whether to ask on top of another dialog.
    over: Cell<bool>,
    /// Dialogs that show credentials. They close when the vault is locked.
    showing: RefCell<Vec<glib::WeakRef<adw::Dialog>>>,
    listeners: RefCell<Vec<Listener>>,
    /// Logins of single entries that were entered since the start. The entry may
    /// not be saved yet.
    entered: RefCell<BTreeSet<Id>>,
    /// Whether unused ones were removed since the start.
    is_tidy: Cell<bool>,
    say: Box<dyn Fn(&str)>,
}

impl Safe {
    pub fn new(
        vault: Vault,
        library: &Rc<Library>,
        dialogs: &Rc<Queue>,
        say: impl Fn(&str) + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            vault,
            library: library.clone(),
            dialogs: dialogs.clone(),
            settings: RefCell::default(),
            last_used: Cell::new(SystemTime::now()),
            waiting: RefCell::default(),
            asking: RefCell::default(),
            over: Cell::default(),
            showing: RefCell::default(),
            listeners: RefCell::default(),
            entered: RefCell::default(),
            is_tidy: Cell::default(),
            say: Box::new(say),
        })
    }

    /// Called whenever the vault is opened, locked or changed.
    pub fn on_change(&self, listener: impl Fn() -> bool + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }

    pub fn changed(&self) {
        // Taken out, because a listener may add another one.
        let mut listeners = self.listeners.take();
        listeners.retain(|listener| listener());
        self.listeners.borrow_mut().splice(0..0, listeners);
    }

    pub fn say(&self, text: &str) {
        (self.say)(text);
    }

    pub async fn load(&self) {
        match self.library.storage.load_vault_settings().await {
            Ok(settings) => {
                self.settings.replace(settings);
            }
            Err(error) => self.say(&error.to_string()),
        }
        if let Err(error) = self.vault.look().await {
            self.say(&error.to_string());
        }
        self.library.look_for_import().await;
        self.changed();
    }

    // Opening

    /// Asks for the master password if needed, or for a new one if there is
    /// no vault yet. `over` is for use from inside another dialog.
    pub async fn open(self: &Rc<Self>, over: bool) -> bool {
        if self.vault.status() == Status::Open {
            return true;
        }
        let (sender, receiver) = async_channel::bounded(1);
        let first = self.waiting.borrow().is_empty();
        self.waiting.borrow_mut().push(sender);
        if first {
            self.over.set(over);
            let safe = self.clone();
            glib::spawn_future_local(async move {
                let open = safe.ask_until_open().await;
                if open {
                    safe.tidy().await;
                }
                safe.last_used.set(SystemTime::now());
                for waiting in safe.waiting.take() {
                    let _ = waiting.try_send(open);
                }
                safe.changed();
            });
        } else if over && !self.over.replace(true) {
            // It may be waiting behind the dialog that needs it now.
            let asking = self.asking.borrow().clone();
            if let Some(asking) = asking {
                self.dialogs.raise(&asking);
            }
        }
        receiver.recv().await.unwrap_or(false)
    }

    async fn ask_until_open(self: &Rc<Self>) -> bool {
        if self.vault.status() == Status::Missing {
            // Another Ropewalk may have created it. A problem shows below.
            let _ = self.vault.look().await;
        }
        let mut note: Option<String> = None;
        loop {
            let create = self.vault.status() == Status::Missing;
            let form = if create {
                Form::new(
                    "Create the vault",
                    &format!(
                        "The vault keeps your credentials encrypted. Choose a master password with \
                         at least {MIN_PASSWORD} characters. It cannot be recovered: if you forget \
                         it, the saved credentials are lost."
                    ),
                    note.as_deref(),
                    "Create",
                )
            } else {
                Form::new(
                    "Unlock the vault",
                    "Enter your master password.",
                    note.as_deref(),
                    "Unlock",
                )
            };
            let password = form.add("Master password", false);
            let repeated = create.then(|| form.add("Repeat the master password", false));
            self.asking.replace(Some(form.dialog.clone()));
            let answer = self.ask(form.dialog, self.over.get()).await;
            self.asking.take();
            let password = dialogs::take_text(&password);
            let repeated = repeated.map(|entry| dialogs::take_text(&entry));
            if answer != CONTINUE {
                return false;
            }
            let result = match repeated {
                None => self.vault.unlock(password).await,
                Some(repeated) if repeated.expose_secret() != password.expose_secret() => {
                    note = Some("The two entries are not the same.".into());
                    continue;
                }
                Some(_) => self.vault.create(password).await,
            };
            note = match result {
                Ok(()) => return true,
                Err(error @ VaultError::NotOpened { .. }) => Some(format!(
                    "{error}\n\nIf you have forgotten the password, the credentials cannot be \
                     recovered. To start with an empty vault, move this file away."
                )),
                Err(
                    error @ (VaultError::ShortPassword | VaultError::Exists | VaultError::Missing),
                ) => Some(error.to_string()),
                Err(error) => {
                    self.problem(&error.to_string());
                    return false;
                }
            };
        }
    }

    /// Keeps a login of a single entry at least until the next start.
    pub fn keep_login(&self, id: Id) {
        self.entered.borrow_mut().insert(id);
    }

    /// Once after each start, removes logins of entries that were deleted. Until
    /// then, undoing needs them. If it fails, the next start tries again.
    async fn tidy(&self) {
        if !self.is_tidy.get() {
            let entered = self.entered.borrow().clone();
            let done = self.library.forget_unused_logins(&entered).await;
            self.is_tidy.set(done);
        }
    }

    pub async fn credential(self: &Rc<Self>, id: Id) -> Found {
        if self.vault.status() == Status::Missing {
            return Found::Gone;
        }
        if !self.open(false).await {
            // It may have turned out that there is no vault any more.
            return match self.vault.status() {
                Status::Missing => Found::Gone,
                _ => Found::Refused,
            };
        }
        match self.vault.get(id) {
            Ok(credential) => Found::Credential(credential),
            Err(VaultError::NoCredential) => Found::Gone,
            Err(_) => Found::Refused,
        }
    }

    // Dialogs

    /// Shows a dialog and returns the answer.
    pub async fn ask(&self, question: impl Ask, over: bool) -> String {
        let (sender, receiver) = async_channel::bounded(1);
        question.on_answer(move |response| {
            let _ = sender.try_send(response.to_owned());
        });
        let dialog = question.dialog();
        if over {
            self.dialogs.show_over(dialog);
        } else {
            self.dialogs.show(dialog);
        }
        let answer = receiver.recv().await;
        answer.unwrap_or_else(|_| dialogs::CANCEL.to_owned())
    }

    /// For dialogs that show credentials.
    pub async fn ask_while_open(&self, question: impl Ask, over: bool) -> String {
        {
            let mut showing = self.showing.borrow_mut();
            showing.retain(|dialog| dialog.upgrade().is_some());
            showing.push(question.dialog().downgrade());
        }
        self.ask(question, over).await
    }

    pub fn problem(&self, text: &str) {
        self.dialogs
            .show_over(dialogs::problem("The vault could not be used", text));
    }

    // Commands

    pub fn show_credentials(self: &Rc<Self>) {
        let safe = self.clone();
        glib::spawn_future_local(async move {
            if safe.open(false).await {
                credentials::manage(&safe).await;
            }
        });
    }

    pub fn unlock(self: &Rc<Self>) {
        let safe = self.clone();
        glib::spawn_future_local(async move {
            if safe.open(false).await {
                safe.say("The vault is open.");
            }
        });
    }

    pub fn lock_now(self: &Rc<Self>) {
        self.lock("The vault is locked.");
    }

    pub fn switch(self: &Rc<Self>) {
        if self.vault.status() == Status::Open {
            self.lock_now();
        } else {
            self.unlock();
        }
    }

    fn lock(&self, text: &str) {
        self.vault.lock();
        for dialog in self.showing.take() {
            if let Some(dialog) = dialog.upgrade() {
                self.dialogs.dismiss(&dialog);
            }
        }
        self.changed();
        self.say(text);
    }

    // Automatic lock

    pub fn lock_after(&self) -> u32 {
        self.settings.borrow().lock_after_minutes
    }

    pub fn set_lock_after(self: &Rc<Self>, minutes: u32) {
        self.settings.borrow_mut().lock_after_minutes = minutes;
        let (safe, settings) = (self.clone(), self.settings.borrow().clone());
        glib::spawn_future_local(async move {
            let saved = safe.library.storage.save_vault_settings(settings).await;
            if let Err(error) = saved {
                safe.say(&error.to_string());
            }
        });
    }

    /// Keys, clicks and scrolling count as activity. Output of servers does not.
    pub fn watch(self: &Rc<Self>, window: &adw::ApplicationWindow) {
        let events = gtk::EventControllerLegacy::new();
        events.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        events.connect_event(move |_, event| {
            use gdk::EventType as E;
            let active = matches!(
                event.event_type(),
                E::KeyPress | E::ButtonPress | E::Scroll | E::TouchBegin
            );
            if let (true, Some(safe)) = (active, weak.upgrade()) {
                // First, because this may be the first key after a long sleep.
                safe.lock_if_idle();
                safe.last_used.set(SystemTime::now());
            }
            glib::Propagation::Proceed
        });
        window.add_controller(events);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(CHECK_EVERY, move || match weak.upgrade() {
            Some(safe) => {
                safe.lock_if_idle();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }

    fn lock_if_idle(&self) {
        let minutes = self.lock_after();
        if minutes == 0 || self.vault.status() != Status::Open {
            return;
        }
        // The time of day also runs while the computer sleeps. If it was set
        // back, start again from now.
        match self.last_used.get().elapsed() {
            Ok(idle) if idle >= Duration::from_secs(u64::from(minutes) * 60) => {
                let time = words::count(minutes as usize, "minute");
                self.lock(&format!(
                    "The vault was locked after {time} without activity."
                ));
            }
            Ok(_) => {}
            Err(_) => self.last_used.set(SystemTime::now()),
        }
    }
}
