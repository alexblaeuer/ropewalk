//! The saved connections as the window sees them. Changes show at once and
//! are written in the background. One that cannot be saved is taken back.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::glib;
use ropewalk_core::Target;
use ropewalk_core::book::Book;
use ropewalk_core::log::{self, LocalTime};
use ropewalk_core::session::{Hop, Sessions};
use ropewalk_core::settings::{Logging, Login};
use ropewalk_core::storage::{self, LogSettings, Storage, StorageError};
use ropewalk_core::tree::{Id, Tree, TreeError};

pub enum Notice {
    Changed,
    /// The last change was taken back.
    NotSaved(StorageError),
}

/// Everything a session needs to know to connect.
#[derive(Clone)]
pub struct Route {
    pub name: String,
    pub target: Target,
    pub login: Login,
    /// The jump hosts, or why they cannot be used.
    pub jumps: Result<Vec<Hop>, String>,
    pub commands: Vec<String>,
}

/// Where the SSH agent listens.
pub fn agent_socket() -> Option<PathBuf> {
    std::env::var_os("SSH_AUTH_SOCK")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

type Listener = Box<dyn Fn(Notice)>;

pub struct Library {
    pub storage: Storage,
    pub sessions: Sessions,
    book: RefCell<Book>,
    /// What the file contains.
    saved: RefCell<Book>,
    saving: Cell<bool>,
    /// Changed again while saving.
    again: Cell<bool>,
    /// Why nothing can be changed.
    problem: RefCell<Option<String>>,
    log_settings: RefCell<LogSettings>,
    listener: RefCell<Option<Listener>>,
}

impl Library {
    pub fn new(storage: Storage, sessions: Sessions) -> Rc<Self> {
        Rc::new(Self {
            storage,
            sessions,
            book: RefCell::default(),
            saved: RefCell::default(),
            saving: Cell::default(),
            again: Cell::default(),
            problem: RefCell::new(Some("The connections are being read.".into())),
            log_settings: RefCell::default(),
            listener: RefCell::default(),
        })
    }

    pub fn on_notice(&self, listener: impl Fn(Notice) + 'static) {
        self.listener.replace(Some(Box::new(listener)));
    }

    fn tell(&self, notice: Notice) {
        if let Some(listener) = &*self.listener.borrow() {
            listener(notice);
        }
    }

    pub fn tree(&self) -> Arc<Tree> {
        self.book.borrow().tree().clone()
    }

    pub fn problem(&self) -> Option<String> {
        self.problem.borrow().clone()
    }

    pub fn can_undo(&self) -> bool {
        self.problem.borrow().is_none() && self.book.borrow().can_undo()
    }

    /// How to connect, as it is set now.
    pub fn route(&self, id: Id) -> Option<Route> {
        let tree = self.tree();
        Some(Route {
            name: tree.get(id)?.name.clone(),
            target: tree.target(id)?,
            login: tree.effective(id, |s| &s.login).value,
            jumps: Hop::chain(&tree, id, agent_socket()).map_err(|error| error.to_string()),
            commands: tree.effective(id, |s| &s.commands).value,
        })
    }

    /// How to log a new session. `None` if it is off.
    pub fn log(&self, id: Id) -> Option<log::Options> {
        let tree = self.tree();
        let name = tree.get(id)?.name.clone();
        let logging = tree.effective(id, |s| &s.logging).value;
        if logging == Logging::Off {
            return None;
        }
        Some(log::Options {
            logging,
            // Without a home folder, no session can start at all.
            root: storage::data_folder()?.join("logs"),
            settings: self.log_settings.borrow().clone(),
            folders: tree.path(id).into_iter().map(str::to_owned).collect(),
            name,
            now: local_time,
        })
    }

    /// Reads the file, also again after a problem. Forgets what could be undone.
    pub async fn load(&self) {
        self.saved().await;
        // A problem with this file is reported by those who read it first.
        if let Ok(settings) = self.storage.load_log_settings().await {
            self.log_settings.replace(settings);
        }
        let result = self.storage.load_tree().await;
        let (book, problem) = match result {
            Ok(tree) => (Book::new(tree), None),
            Err(error) => (Book::default(), Some(error.to_string())),
        };
        self.saved.replace(book.clone());
        self.book.replace(book);
        self.problem.replace(problem);
        self.tell(Notice::Changed);
    }

    pub fn change<T>(
        self: &Rc<Self>,
        what: impl Into<String>,
        change: impl FnOnce(&mut Tree) -> Result<T, TreeError>,
    ) -> Result<T, TreeError> {
        let result = self.book.borrow_mut().change(what, change)?;
        self.save();
        self.tell(Notice::Changed);
        Ok(result)
    }

    /// Whatever uses this credential asks for the login from now on, also after
    /// undoing something. Returns whether that was saved.
    pub async fn forget_credential(self: &Rc<Self>, id: Id) -> bool {
        self.saved().await;
        self.book
            .borrow_mut()
            .change_for_good(|tree| tree.forget_credential(id));
        self.save();
        self.tell(Notice::Changed);
        self.saved().await;
        // Otherwise the change was taken back.
        self.tree().uses_of_credential(id).is_empty()
    }

    /// Returns what was undone.
    pub fn undo(self: &Rc<Self>) -> Option<String> {
        let what = self.book.borrow_mut().undo()?;
        self.save();
        self.tell(Notice::Changed);
        Some(what)
    }

    fn save(self: &Rc<Self>) {
        if self.saving.replace(true) {
            self.again.set(true);
            return;
        }
        let library = self.clone();
        glib::spawn_future_local(async move {
            loop {
                library.again.set(false);
                let book = library.book.borrow().clone();
                let result = library.storage.save_tree(book.tree().clone()).await;
                match result {
                    Ok(()) => {
                        library.saved.replace(book);
                    }
                    // A newer change gets its own attempt.
                    Err(_) if library.again.get() => {}
                    Err(error) => {
                        let saved = library.saved.borrow().clone();
                        library.book.replace(saved);
                        library.tell(Notice::NotSaved(error));
                    }
                }
                if !library.again.get() {
                    break;
                }
            }
            library.saving.set(false);
        });
    }

    /// Waits until nothing is being written.
    pub async fn saved(&self) {
        while self.saving.get() {
            glib::timeout_future(Duration::from_millis(10)).await;
        }
    }
}

fn local_time() -> LocalTime {
    // Fails only if the clock of the computer is far outside of any calendar.
    let Ok(now) = glib::DateTime::now_local().or_else(|_| glib::DateTime::now_utc()) else {
        return LocalTime {
            year: 0,
            month: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
        };
    };
    LocalTime {
        year: now.year(),
        month: now.month() as u32,
        day: now.day_of_month() as u32,
        hour: now.hour() as u32,
        minute: now.minute() as u32,
        second: now.second() as u32,
    }
}
