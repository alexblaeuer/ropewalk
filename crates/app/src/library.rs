//! The saved connections as the window sees them. Changes show at once and
//! are written in the background. One that cannot be saved is taken back.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk::glib;
use ropewalk_core::Target;
use ropewalk_core::algorithms::Algorithms;
use ropewalk_core::book::Book;
use ropewalk_core::highlight::{HighlightSet, Highlighter, ReadySet};
use ropewalk_core::inventory::{Inventory, ObjectRef, Remote, Server, Sources};
use ropewalk_core::log::{self, LocalTime};
#[cfg(feature = "update-check")]
use ropewalk_core::releases::Releases;
use ropewalk_core::rows::ConnectionId;
use ropewalk_core::session::{Hop, Sessions};
use ropewalk_core::settings::{Label, Logging, Login, Origin, Scheme, Settings};
use ropewalk_core::storage::{self, AppSettings, Storage, StorageError, TerminalSettings, Theme};
use ropewalk_core::template::Template;
use ropewalk_core::transfer::{
    CommandsPlace, Current, Decisions, Package, Plan, Transfer, TransferError, Undo,
};
use ropewalk_core::tree::{Id, Tree, TreeError};

use crate::style;

pub enum Notice {
    Changed,
    /// The last change was taken back.
    NotSaved(StorageError),
    /// The templates are what the file contains now.
    TemplatesNotSaved(StorageError),
    /// The inventory servers are what the file contains now.
    ServersNotSaved(StorageError),
}

/// How reading an inventory server goes.
#[derive(Debug, Clone, Default)]
pub struct SyncState {
    pub is_reading: bool,
    /// Why the last sync failed, or why there is no last state.
    pub problem: Option<String>,
    /// In seconds since 1970.
    pub last_try: Option<u64>,
}

/// Seconds since 1970.
pub fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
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
    pub algorithms: Algorithms,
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

/// The right to change the servers, also given back if the future is dropped
/// before it is done.
struct Turn<'a>(&'a Cell<bool>);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

pub struct Library {
    pub storage: Storage,
    pub transfer: Transfer,
    /// The last import, if it can be undone.
    last_import: Cell<Option<Undo>>,
    pub sessions: Sessions,
    pub sources: Sources,
    #[cfg(feature = "update-check")]
    pub releases: Releases,
    book: RefCell<Book>,
    /// What the file contains.
    saved: RefCell<Book>,
    saving: Cell<bool>,
    /// Changed again while saving.
    again: Cell<bool>,
    /// Why nothing can be changed.
    problem: RefCell<Option<String>>,
    /// Without those of the vault, which `Safe` has.
    settings: RefCell<AppSettings>,
    saving_theme: Cell<bool>,
    highlights: RefCell<Vec<ReadySet>>,
    /// Why the highlight sets cannot be used or changed.
    highlight_problem: RefCell<Option<String>>,
    templates: RefCell<Vec<Template>>,
    /// Why the templates cannot be used or changed.
    template_problem: RefCell<Option<String>>,
    servers: RefCell<Vec<Server>>,
    changing_servers: Cell<bool>,
    /// The syncs that are running.
    pub syncs: RefCell<HashMap<Id, glib::JoinHandle<()>>>,
    /// The same servers with their groups and devices.
    remotes: RefCell<Vec<Arc<Remote>>>,
    /// The last state of each server that was read before.
    states: RefCell<HashMap<Id, Arc<Inventory>>>,
    sync_states: RefCell<HashMap<Id, SyncState>>,
    /// Why the inventory servers cannot be used or changed.
    server_problem: RefCell<Option<String>>,
    listener: RefCell<Option<Listener>>,
}

impl Library {
    pub fn new(
        storage: Storage,
        transfer: Transfer,
        sessions: Sessions,
        sources: Sources,
        #[cfg(feature = "update-check")] releases: Releases,
    ) -> Rc<Self> {
        Rc::new(Self {
            storage,
            transfer,
            last_import: Cell::default(),
            sessions,
            sources,
            #[cfg(feature = "update-check")]
            releases,
            book: RefCell::default(),
            saved: RefCell::default(),
            saving: Cell::default(),
            again: Cell::default(),
            problem: RefCell::new(Some("The connections are being read.".into())),
            settings: RefCell::default(),
            saving_theme: Cell::default(),
            highlights: RefCell::default(),
            highlight_problem: RefCell::default(),
            templates: RefCell::default(),
            template_problem: RefCell::default(),
            servers: RefCell::default(),
            changing_servers: Cell::default(),
            syncs: RefCell::default(),
            remotes: RefCell::default(),
            states: RefCell::default(),
            sync_states: RefCell::default(),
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

    pub fn can_redo(&self) -> bool {
        self.problem.borrow().is_none() && self.book.borrow().can_redo()
    }

    /// How to connect, as it is set now. `None` if it does not exist or has no
    /// address.
    pub fn route(&self, id: &ConnectionId) -> Option<Route> {
        match id {
            ConnectionId::Local(id) => self.local_route(*id),
            ConnectionId::Device(device) => self.device_route(device),
        }
    }

    fn device_route(&self, device: &ObjectRef) -> Option<Route> {
        let (remote, at) = self.device(device)?;
        let (tree, name) = (self.tree(), remote.name(at));
        let login = remote.effective(Some(at), |s| &s.login).value;
        let jump = remote.effective(Some(at), |s| &s.jump).value;
        let jumps = tree.jumps_for_device(&name, jump);
        let jumps = jumps.and_then(|ids| Hop::through(&tree, ids, agent_socket()));
        Some(Route {
            target: Target {
                user: login.user().map(str::to_owned),
                host: remote.host(at)?,
                port: remote.server.port,
            },
            name,
            login,
            jumps: jumps.map_err(|error| error.to_string()),
            commands: remote.effective(Some(at), |s| &s.commands).value.to_send(),
            algorithms: remote.effective(Some(at), |s| &s.algorithms).value,
        })
    }

    fn local_route(&self, id: Id) -> Option<Route> {
        let tree = self.tree();
        Some(Route {
            name: tree.get(id)?.name.clone(),
            target: tree.target(id)?,
            login: tree.effective(id, |s| &s.login).value,
            jumps: Hop::chain(&tree, id, agent_socket()).map_err(|error| error.to_string()),
            commands: tree.effective(id, |s| &s.commands).value.to_send(),
            algorithms: tree.effective(id, |s| &s.algorithms).value,
        })
    }

    /// How a session of this connection looks. For `None`, it belongs to no
    /// connection. Returns `None` if the connection does not exist.
    pub fn look(&self, id: Option<&ConnectionId>) -> Option<Look> {
        let (label, colors, highlight) = match id {
            None => {
                return Some(Look {
                    scheme: self.default_scheme(),
                    ..Look::default()
                });
            }
            Some(ConnectionId::Local(id)) => {
                let tree = self.tree();
                tree.get(*id)?;
                (
                    tree.effective(*id, |s| &s.label),
                    tree.effective(*id, |s| &s.colors),
                    tree.effective(*id, |s| &s.highlight),
                )
            }
            Some(ConnectionId::Device(device)) => {
                let (remote, at) = self.device(device)?;
                (
                    remote.effective(Some(at), |s| &s.label),
                    remote.effective(Some(at), |s| &s.colors),
                    remote.effective(Some(at), |s| &s.highlight),
                )
            }
        };
        let highlight = highlight.value;
        Some(Look {
            label: label.value,
            scheme: match colors.origin {
                Origin::Default => self.default_scheme(),
                _ => colors.value,
            },
            highlighter: highlight.set().and_then(|id| self.highlighter(id)),
        })
    }

    /// The scheme for sessions where nothing else is set.
    pub fn default_scheme(&self) -> Scheme {
        self.settings.borrow().terminal.color_scheme
    }

    // Settings of the app

    pub fn terminal(&self) -> TerminalSettings {
        self.settings.borrow().terminal.clone()
    }

    fn use_settings(&self, settings: AppSettings) {
        style::set_theme(settings.appearance.theme);
        style::set_audio_bell(settings.appearance.audio_bell);
        self.settings.replace(settings);
    }

    /// Reads the file, also again after a problem.
    pub async fn load_settings(&self) -> Result<AppSettings, StorageError> {
        let settings = self.storage.load_app_settings().await?;
        self.use_settings(settings.clone());
        Ok(settings)
    }

    /// Saves everything but the settings of the vault. Open sessions use the
    /// new ones at once.
    pub async fn save_settings(&self, new: AppSettings) -> Result<(), StorageError> {
        let change = move |settings: &mut AppSettings| {
            settings.appearance = new.appearance;
            settings.terminal = new.terminal;
            settings.log = new.log;
        };
        self.use_settings(self.storage.edit_app_settings(change).await?);
        self.tell(Notice::Changed);
        Ok(())
    }

    /// Changes the theme at once and remembers it.
    pub async fn set_theme(&self, theme: Theme) -> Result<(), StorageError> {
        self.settings.borrow_mut().appearance.theme = theme;
        style::set_theme(theme);
        if self.saving_theme.replace(true) {
            return Ok(());
        }
        let result = loop {
            let theme = self.settings.borrow().appearance.theme;
            let change = move |settings: &mut AppSettings| settings.appearance.theme = theme;
            let result = self.storage.edit_app_settings(change).await;
            // It may have been changed again meanwhile.
            if result.is_err() || self.settings.borrow().appearance.theme == theme {
                break result;
            }
        };
        self.saving_theme.set(false);
        result.map(|_| ())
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

    pub fn server(&self, id: Id) -> Option<Server> {
        let servers = self.servers.borrow();
        servers.iter().find(|server| server.id == id).cloned()
    }

    pub fn server_problem(&self) -> Option<String> {
        self.server_problem.borrow().clone()
    }

    pub async fn load_servers(&self) {
        let (servers, problem) = match self.storage.load_servers().await {
            Ok(servers) => (servers, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        for server in &servers {
            self.load_state(server.id).await;
        }
        self.server_problem.replace(problem);
        self.use_servers(servers);
        self.tell(Notice::Changed);
    }

    /// Reads the last state of a server, unless it is known.
    async fn load_state(&self, id: Id) {
        if self.states.borrow().contains_key(&id) {
            return;
        }
        match self.storage.load_inventory(id).await {
            Ok(Some(state)) => {
                // A sync may have been faster.
                self.states.borrow_mut().entry(id).or_insert(state.into());
            }
            Ok(None) => {}
            Err(error) => self.set_sync(id, |sync| sync.problem = Some(error.to_string())),
        }
    }

    async fn turn(&self) -> Turn<'_> {
        while self.changing_servers.get() {
            glib::timeout_future(Duration::from_millis(10)).await;
        }
        self.changing_servers.set(true);
        Turn(&self.changing_servers)
    }

    /// Changes the servers and saves them, one change after the other. After a
    /// problem, they are what the file contains now.
    pub async fn change_servers(
        &self,
        change: impl FnOnce(&mut Vec<Server>),
    ) -> Result<(), StorageError> {
        let _turn = self.turn().await;
        let before = self.servers();
        let mut servers = before.clone();
        change(&mut servers);
        if servers == before {
            return Ok(());
        }
        self.save_servers(servers).await
    }

    async fn save_servers(&self, servers: Vec<Server>) -> Result<(), StorageError> {
        match self.storage.save_servers(servers.clone()).await {
            Ok(()) => {
                self.use_servers(servers);
                self.tell(Notice::Changed);
                Ok(())
            }
            Err(error) => {
                self.load_servers().await;
                Err(error)
            }
        }
    }

    async fn forget_in_servers(&self, forget: impl Fn(&mut Server)) -> bool {
        let forget_all = |servers: &mut Vec<Server>| servers.iter_mut().for_each(forget);
        let result = self.change_servers(forget_all).await;
        if let Err(error) = result {
            self.tell(Notice::ServersNotSaved(error));
            return false;
        }
        true
    }

    /// The servers, groups and devices whose own settings match, in words.
    pub fn servers_where(&self, matches: impl Fn(&Settings) -> bool) -> Vec<String> {
        let servers = self.servers.borrow();
        servers
            .iter()
            .flat_map(|server| server.uses(&matches))
            .collect()
    }

    /// The servers with their groups and devices, in the order of the tree.
    pub fn remotes(&self) -> Vec<Arc<Remote>> {
        self.remotes.borrow().clone()
    }

    pub fn remote(&self, id: Id) -> Option<Arc<Remote>> {
        let remotes = self.remotes.borrow();
        remotes.iter().find(|r| r.server.id == id).cloned()
    }

    /// The server of a device, and the place of the device there.
    pub fn device(&self, device: &ObjectRef) -> Option<(Arc<Remote>, usize)> {
        let remote = self.remote(device.server)?;
        let at = remote.find_device(device)?;
        Some((remote, at))
    }

    /// Takes over a list of servers. Those that are the same stay as they are.
    fn use_servers(&self, servers: Vec<Server>) {
        let states = self.states.borrow();
        let old = self.remotes();
        let remotes = servers.iter().map(|server| {
            let state = states.get(&server.id);
            let same = old.iter().find(|old| {
                old.server == *server
                    && match (&old.state, state) {
                        (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                        (None, None) => true,
                        _ => false,
                    }
            });
            let make = || Arc::new(Remote::new(server.clone(), state.cloned()));
            same.cloned().unwrap_or_else(make)
        });
        let remotes = remotes.collect();
        drop(states);
        let is_there = |id: &Id| servers.iter().any(|server| server.id == *id);
        self.states.borrow_mut().retain(|id, _| is_there(id));
        self.sync_states.borrow_mut().retain(|id, _| is_there(id));
        self.remotes.replace(remotes);
        self.servers.replace(servers);
    }

    /// Shows a new state of a server.
    pub fn set_state(&self, id: Id, state: Arc<Inventory>) {
        self.states.borrow_mut().insert(id, state);
        self.use_servers(self.servers());
        self.tell(Notice::Changed);
    }

    pub fn sync_state(&self, id: Id) -> SyncState {
        let states = self.sync_states.borrow();
        states.get(&id).cloned().unwrap_or_default()
    }

    pub fn set_sync(&self, id: Id, change: impl FnOnce(&mut SyncState)) {
        change(self.sync_states.borrow_mut().entry(id).or_default());
        self.tell(Notice::Changed);
    }

    /// Why it is not known where something is used.
    pub fn uses_problem(&self) -> Option<String> {
        let problem = self.problem().or_else(|| self.template_problem());
        problem.or_else(|| self.server_problem())
    }

    // Import and export

    /// Why something cannot be read, so that nothing can be exported or
    /// imported.
    pub fn any_problem(&self) -> Option<String> {
        self.uses_problem().or_else(|| self.highlight_problem())
    }

    /// Everything as it is now.
    pub async fn current(&self) -> Result<Current, StorageError> {
        let settings = self.storage.load_app_settings().await?;
        Ok(Current {
            package: Package {
                tree: Some(Tree::clone(&self.tree())),
                templates: Some(self.templates()),
                sets: Some(self.highlight_sets()),
                servers: Some(self.servers()),
                settings: Some(settings),
            },
            secrets: self.transfer.secrets(),
        })
    }

    /// Imports with these decisions. Only the commands in the given places are
    /// switched on.
    pub async fn import(
        &self,
        plan: &Plan,
        decisions: &Decisions,
        confirmed: &[CommandsPlace],
    ) -> Result<(), TransferError> {
        self.replace_files(async || {
            let mut merged = plan.merge(decisions, &self.current().await?)?;
            merged.switch_on(confirmed);
            self.transfer.import(merged).await
        })
        .await
    }

    pub async fn undo_import(&self) -> Result<(), TransferError> {
        self.replace_files(async || self.transfer.undo().await)
            .await
    }

    /// Lets nothing else change the files meanwhile, and loads all of them
    /// again.
    async fn replace_files(
        &self,
        replace: impl AsyncFnOnce() -> Result<(), TransferError>,
    ) -> Result<(), TransferError> {
        self.saved().await;
        let turn = self.turn().await;
        // Checked here, because waiting may have taken a while.
        if let Some(problem) = self.any_problem() {
            return Err(TransferError::DoesNotFit(problem));
        }
        for (id, sync) in self.syncs.take() {
            sync.abort();
            self.sync_states.borrow_mut().remove(&id);
        }
        let before = self.servers();
        for problem in [
            &self.problem,
            &self.highlight_problem,
            &self.template_problem,
            &self.server_problem,
        ] {
            problem.replace(Some("The files are being replaced.".into()));
        }
        self.tell(Notice::Changed);
        let result = replace().await;
        self.load().await;
        drop(turn);
        // Those that were changed are read again soon.
        for server in self.servers() {
            let old = before.iter().find(|old| old.id == server.id);
            if !old.is_some_and(|old| old.is_enough_for(&server)) {
                self.sync_states.borrow_mut().remove(&server.id);
            }
        }
        result
    }

    pub fn last_import(&self) -> Option<Undo> {
        self.last_import.get()
    }

    /// Finds out whether an import can be undone.
    pub async fn look_for_import(&self) {
        self.last_import.set(self.transfer.can_undo().await);
    }

    /// Whatever uses this set has no highlighting from now on, also after
    /// undoing or redoing something. Returns whether that was saved.
    pub async fn forget_highlight(self: &Rc<Self>, id: Id) -> bool {
        self.change_for_good(|tree| tree.forget_highlight(id)).await;
        self.tree().uses_of_highlight(id).is_empty()
            && self.forget_in_templates(|t| t.forget_highlight(id)).await
            && self.forget_in_servers(|s| s.forget_highlight(id)).await
    }

    /// How to log a new session. `None` if it is off.
    pub fn log(&self, id: &ConnectionId) -> Option<log::Options> {
        let (name, folders, logging) = match id {
            ConnectionId::Local(id) => {
                let tree = self.tree();
                let folders = tree.path(*id).into_iter().map(str::to_owned).collect();
                let logging = tree.effective(*id, |s| &s.logging).value;
                (tree.get(*id)?.name.clone(), folders, logging)
            }
            // With the name of the server as the first folder.
            ConnectionId::Device(device) => {
                let (remote, at) = self.device(device)?;
                let logging = remote.effective(Some(at), |s| &s.logging).value;
                (remote.name(at), remote.path(at), logging)
            }
        };
        if logging == Logging::Off {
            return None;
        }
        Some(log::Options {
            logging,
            // Without a home folder, no session can start at all.
            root: storage::data_folder()?.join("logs"),
            settings: self.settings.borrow().log.clone(),
            folders,
            name,
            now: local_time,
        })
    }

    /// Reads the file, also again after a problem. Forgets what could be undone
    /// or redone.
    pub async fn load(&self) {
        self.saved().await;
        // A problem with this file is reported by those who read it first.
        let _ = self.load_settings().await;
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
    /// undoing or redoing something. Returns whether that was saved.
    pub async fn forget_credential(self: &Rc<Self>, id: Id) -> bool {
        self.change_for_good(|tree| tree.forget_credential(id))
            .await;
        self.tree().uses_of_credential(id).is_empty()
            && self.forget_in_templates(|t| t.forget_credential(id)).await
            && self.forget_in_servers(|s| s.forget_credential(id)).await
    }

    /// Removes logins from the vault that belonged to an entry which is gone.
    /// Nothing that can still come back with "Undo" or "Redo" is touched,
    /// nor `entered`.
    /// Returns `false` if it could not be found out what is in use.
    pub async fn forget_unused_logins(&self, entered: &BTreeSet<Id>) -> bool {
        if self.uses_problem().is_some() {
            return false;
        }
        let mut in_use = entered.clone();
        in_use.extend(self.book.borrow().credentials());
        in_use.extend(self.saved.borrow().credentials());
        let servers = Package {
            servers: Some(self.servers()),
            ..Package::default()
        };
        in_use.extend(servers.used_credentials());
        self.transfer.forget_unused_logins(in_use).await.is_ok()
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
        self.step(Book::undo)
    }

    /// Returns what was redone.
    pub fn redo(self: &Rc<Self>) -> Option<String> {
        self.step(Book::redo)
    }

    fn step(self: &Rc<Self>, step: fn(&mut Book) -> Option<String>) -> Option<String> {
        let what = step(&mut self.book.borrow_mut())?;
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

pub fn local_time() -> LocalTime {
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
