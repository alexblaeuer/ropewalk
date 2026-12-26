//! The saved connections as the window sees them. Changes show at once and
//! are written in the background. One that cannot be saved is taken back.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::glib;
use ropewalk_core::Target;
use ropewalk_core::book::Book;
use ropewalk_core::settings::Login;
use ropewalk_core::storage::{Storage, StorageError};
use ropewalk_core::tree::{Id, Tree, TreeError};

pub enum Notice {
    Changed,
    /// The last change was taken back.
    NotSaved(StorageError),
}

type Listener = Box<dyn Fn(Notice)>;

pub struct Library {
    pub storage: Storage,
    book: RefCell<Book>,
    /// What the file contains.
    saved: RefCell<Book>,
    saving: Cell<bool>,
    /// Changed again while saving.
    again: Cell<bool>,
    /// Why nothing can be changed.
    problem: RefCell<Option<String>>,
    listener: RefCell<Option<Listener>>,
}

impl Library {
    pub fn new(storage: Storage) -> Rc<Self> {
        Rc::new(Self {
            storage,
            book: RefCell::default(),
            saved: RefCell::default(),
            saving: Cell::default(),
            again: Cell::default(),
            problem: RefCell::new(Some("The connections are being read.".into())),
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

    /// Name and address of a connection.
    pub fn resolve(&self, id: Id) -> Option<(String, Target)> {
        let tree = self.tree();
        Some((tree.get(id)?.name.clone(), tree.target(id)?))
    }

    /// How a connection logs in.
    pub fn login(&self, id: Id) -> Option<Login> {
        let tree = self.tree();
        tree.get(id)?;
        Some(tree.effective(id, |s| &s.login).value)
    }

    /// Reads the file, also again after a problem. Forgets what could be undone.
    pub async fn load(&self) {
        self.saved().await;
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
