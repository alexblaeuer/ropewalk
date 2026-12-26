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
use ropewalk_core::highlight::{HighlightSet, Highlighter, ReadySet};
use ropewalk_core::inventory::{Server, Sources};
use ropewalk_core::log::{self, LocalTime};
use ropewalk_core::session::{Hop, Sessions};
use ropewalk_core::settings::{Label, Logging, Login, Origin, Scheme};
use ropewalk_core::storage::{self, LogSettings, Storage, StorageError};
use ropewalk_core::template::Template;
use ropewalk_core::tree::{Id, Tree, TreeError};

pub enum Notice {
    Changed,
    /// The last change was taken back.
    NotSaved(StorageError),
    /// The templates are what the file contains now.
    TemplatesNotSaved(StorageError),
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

/// How a session looks. Unlike a [`Route`], it changes while the session is
/// open.
#[derive(Clone, Default)]
pub struct Look {
    pub label: Label,
    pub scheme: Scheme,
    pub highlighter: Option<Arc<Highlighter>>,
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
    pub sources: Sources,
    book: RefCell<Book>,
    /// What the file contains.
    saved: RefCell<Book>,
    saving: Cell<bool>,
    /// Changed again while saving.
    again: Cell<bool>,
    /// Why nothing can be changed.
    problem: RefCell<Option<String>>,
    log_settings: RefCell<LogSettings>,
    /// For sessions where nothing else is set.
    scheme: Cell<Scheme>,
    highlights: RefCell<Vec<ReadySet>>,
    /// Why the highlight sets cannot be used or changed.
    highlight_problem: RefCell<Option<String>>,
    templates: RefCell<Vec<Template>>,
    /// Why the templates cannot be used or changed.
    template_problem: RefCell<Option<String>>,
    servers: RefCell<Vec<Server>>,
    /// Why the inventory servers cannot be used or changed.
    server_problem: RefCell<Option<String>>,
    listener: RefCell<Option<Listener>>,
}

impl Library {
    pub fn new(storage: Storage, sessions: Sessions, sources: Sources) -> Rc<Self> {
        Rc::new(Self {
            storage,
            sessions,
            sources,
            book: RefCell::default(),
            saved: RefCell::default(),
            saving: Cell::default(),
            again: Cell::default(),
            problem: RefCell::new(Some("The connections are being read.".into())),
            log_settings: RefCell::default(),
            scheme: Cell::default(),
            highlights: RefCell::default(),
            highlight_problem: RefCell::default(),
            templates: RefCell::default(),
            template_problem: RefCell::default(),
            servers: RefCell::default(),
            server_problem: RefCell::default(),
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

    /// How a session of this connection looks. For `None`, it belongs to no
    /// connection. Returns `None` if the connection does not exist.
    pub fn look(&self, id: Option<Id>) -> Option<Look> {
        let Some(id) = id else {
            return Some(Look {
                scheme: self.scheme.get(),
                ..Look::default()
            });
        };
        let tree = self.tree();
        tree.get(id)?;
        let colors = tree.effective(id, |s| &s.colors);
        let highlight = tree.effective(id, |s| &s.highlight).value;
        Some(Look {
            label: tree.effective(id, |s| &s.label).value,
            scheme: match colors.origin {
                Origin::Default => self.scheme.get(),
                Origin::Own | Origin::Folder(_) => colors.value,
            },
            highlighter: highlight.set().and_then(|id| self.highlighter(id)),
        })
    }

    /// The scheme for sessions where nothing else is set.
    pub fn default_scheme(&self) -> Scheme {
        self.scheme.get()
    }

    // Highlight sets

    fn highlighter(&self, id: Id) -> Option<Arc<Highlighter>> {
        let sets = self.highlights.borrow();
        let ready = sets.iter().find(|ready| ready.set.id == id)?;
        Some(ready.highlighter.clone())
    }

    pub fn highlight_sets(&self) -> Vec<HighlightSet> {
        let sets = self.highlights.borrow();
        sets.iter().map(|ready| ready.set.clone()).collect()
    }

    pub fn highlight_problem(&self) -> Option<String> {
        self.highlight_problem.borrow().clone()
    }

    pub async fn load_highlights(&self) {
        let (sets, problem) = match self.storage.load_highlights().await {
            Ok(sets) => (sets, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        self.use_highlights(sets);
        self.highlight_problem.replace(problem);
        self.tell(Notice::Changed);
    }

    /// Open sessions use the new sets at once.
    pub async fn save_highlights(&self, sets: Vec<HighlightSet>) -> Result<(), StorageError> {
        let ready = self.storage.save_highlights(sets).await?;
        self.use_highlights(ready);
        self.tell(Notice::Changed);
        Ok(())
    }

    fn use_highlights(&self, mut sets: Vec<ReadySet>) {
        // Sets that are the same stay the same for open sessions.
        for old in &*self.highlights.borrow() {
            if let Some(new) = sets.iter_mut().find(|new| new.set == old.set) {
                *new = old.clone();
            }
        }
        self.highlights.replace(sets);
    }

    // Templates

    pub fn templates(&self) -> Vec<Template> {
        self.templates.borrow().clone()
    }

    pub fn template_problem(&self) -> Option<String> {
        self.template_problem.borrow().clone()
    }

    /// The names of the templates that match.
    pub fn templates_where(&self, matches: impl Fn(&Template) -> bool) -> Vec<String> {
        let templates = self.templates.borrow();
        let found = templates.iter().filter(|template| matches(template));
        found.map(|template| template.name.clone()).collect()
    }

    pub async fn load_templates(&self) {
        let (templates, problem) = match self.storage.load_templates().await {
            Ok(templates) => (templates, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        self.templates.replace(templates);
        self.template_problem.replace(problem);
        self.tell(Notice::Changed);
    }

    /// After a problem, the templates are what the file contains now.
    pub async fn save_templates(&self, templates: Vec<Template>) -> Result<(), StorageError> {
        match self.storage.save_templates(templates.clone()).await {
            Ok(()) => {
                self.templates.replace(templates);
                Ok(())
            }
            Err(error) => {
                self.load_templates().await;
                Err(error)
            }
        }
    }

    /// Returns whether it was saved. Otherwise the user is told why not.
    async fn forget_in_templates(&self, forget: impl Fn(&mut Template)) -> bool {
        let before = self.templates();
        let mut templates = before.clone();
        templates.iter_mut().for_each(forget);
        if templates == before {
            return true;
        }
        let result = self.save_templates(templates).await;
        if let Err(error) = result {
            self.tell(Notice::TemplatesNotSaved(error));
            return false;
        }
        true
    }

    // Inventory servers

    pub fn servers(&self) -> Vec<Server> {
        self.servers.borrow().clone()
    }

    pub fn server_problem(&self) -> Option<String> {
        self.server_problem.borrow().clone()
    }

    pub async fn load_servers(&self) {
        let (servers, problem) = match self.storage.load_servers().await {
            Ok(servers) => (servers, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        self.servers.replace(servers);
        self.server_problem.replace(problem);
    }

    /// After a problem, the servers are what the file contains now.
    pub async fn save_servers(&self, servers: Vec<Server>) -> Result<(), StorageError> {
        match self.storage.save_servers(servers.clone()).await {
            Ok(()) => {
                self.servers.replace(servers);
                Ok(())
            }
            Err(error) => {
                self.load_servers().await;
                Err(error)
            }
        }
    }

    /// Why it is not known where something is used.
    pub fn uses_problem(&self) -> Option<String> {
        self.problem().or_else(|| self.template_problem())
    }

    /// Whatever uses this set has no highlighting from now on, also after
    /// undoing something. Returns whether that was saved.
    pub async fn forget_highlight(self: &Rc<Self>, id: Id) -> bool {
        self.change_for_good(|tree| tree.forget_highlight(id)).await;
        self.tree().uses_of_highlight(id).is_empty()
            && self.forget_in_templates(|t| t.forget_highlight(id)).await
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
        if let Ok(settings) = self.storage.load_terminal_settings().await {
            self.scheme.set(settings.color_scheme);
        }
        self.load_highlights().await;
        self.load_templates().await;
        self.load_servers().await;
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
        self.change_for_good(|tree| tree.forget_credential(id))
            .await;
        self.tree().uses_of_credential(id).is_empty()
            && self.forget_in_templates(|t| t.forget_credential(id)).await
    }

    /// If it cannot be saved, the change is taken back.
    async fn change_for_good(self: &Rc<Self>, change: impl Fn(&mut Tree)) {
        self.saved().await;
        self.book.borrow_mut().change_for_good(change);
        self.save();
        self.tell(Notice::Changed);
        self.saved().await;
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
