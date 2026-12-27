//! The tree together with the steps that can be undone and redone.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::settings::Login;
use crate::tree::{Id, Tree, TreeError};

const MAX_STEPS: usize = 100;

/// Cheap to copy, because the trees in it are shared.
#[derive(Debug, Clone, Default)]
pub struct Book {
    tree: Arc<Tree>,
    /// What was done, and the tree before that.
    undo: Vec<(String, Arc<Tree>)>,
    /// What was undone, and the tree after that. The next one to redo is last.
    /// Never more than `MAX_STEPS`, because each one was in `undo` before.
    redo: Vec<(String, Arc<Tree>)>,
}

impl Book {
    pub fn new(tree: Tree) -> Self {
        Self {
            tree: Arc::new(tree),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn tree(&self) -> &Arc<Tree> {
        &self.tree
    }

    /// Changes the tree in one step, after which nothing can be redone. After an
    /// error nothing has changed.
    pub fn change<T>(
        &mut self,
        what: impl Into<String>,
        change: impl FnOnce(&mut Tree) -> Result<T, TreeError>,
    ) -> Result<T, TreeError> {
        let mut tree = Tree::clone(&self.tree);
        let result = change(&mut tree)?;
        tree.check_jumps(&self.tree)?;
        if tree != *self.tree {
            if self.undo.len() == MAX_STEPS {
                self.undo.remove(0);
            }
            let before = std::mem::replace(&mut self.tree, Arc::new(tree));
            self.undo.push((what.into(), before));
            self.redo.clear();
        }
        Ok(result)
    }

    /// Changes the tree and all others that can come back, so that undoing or
    /// redoing something else does not bring the old state back. This is not a
    /// step itself.
    pub fn change_for_good(&mut self, change: impl Fn(&mut Tree)) {
        change(Arc::make_mut(&mut self.tree));
        for (_, tree) in self.undo.iter_mut().chain(&mut self.redo) {
            change(Arc::make_mut(tree));
        }
    }

    /// What the logins need from the vault, now or after undoing or
    /// redoing something.
    pub fn credentials(&self) -> BTreeSet<Id> {
        let trees = self.undo.iter().chain(&self.redo).map(|(_, tree)| tree);
        let trees = trees.chain([&self.tree]);
        let items = trees.flat_map(|tree| {
            let ids = tree.walk(None).into_iter();
            ids.filter_map(|(id, _)| tree.get(id))
        });
        let logins = items.filter_map(|item| item.settings.login.as_ref());
        logins.filter_map(Login::credential).collect()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Takes the last step back and says what it was.
    pub fn undo(&mut self) -> Option<String> {
        let (what, before) = self.undo.pop()?;
        let after = std::mem::replace(&mut self.tree, before);
        self.redo.push((what.clone(), after));
        Some(what)
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Does the step again that was undone last and says what it was.
    pub fn redo(&mut self) -> Option<String> {
        let (what, after) = self.redo.pop()?;
        let before = std::mem::replace(&mut self.tree, after);
        self.undo.push((what.clone(), before));
        Some(what)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Highlight, Jump, Login};
    use crate::tree::Place;
    use crate::tree::tests::{folder, sample};

    #[test]
    fn undoes_steps_in_reverse_order() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree.clone());
        let (a, b, top) = (ids["a"], ids["b"], ids["top"]);
        let end = Place {
            parent: None,
            before: None,
        };
        book.change("move", |tree| tree.move_items(&[b, top], end))
            .unwrap();
        let moved = book.tree().clone();
        book.change("new", |tree| tree.add(folder("new", None)))
            .unwrap();
        book.change("delete", |tree| {
            tree.remove(&[a, b]);
            Ok(())
        })
        .unwrap();
        assert_eq!(book.undo().as_deref(), Some("delete"));
        assert_eq!(book.undo().as_deref(), Some("new"));
        assert_eq!(*book.tree(), moved);
        assert_eq!(book.undo().as_deref(), Some("move"));
        assert_eq!(**book.tree(), tree);
        assert_eq!(book.undo(), None);
    }

    fn add(book: &mut Book, name: &str) {
        book.change(name, |tree| tree.add(folder(name, None)))
            .unwrap();
    }

    #[test]
    fn redoes_steps_in_their_order() {
        let mut book = Book::new(sample().0);
        assert_eq!(book.redo(), None);
        let mut states = vec![book.tree().clone()];
        for name in ["one", "two", "three"] {
            add(&mut book, name);
            states.push(book.tree().clone());
        }
        assert!(!book.can_redo());
        // Twice, because redone steps can be undone again.
        for _ in 0..2 {
            for (name, state) in ["three", "two", "one"]
                .iter()
                .zip(states.iter().rev().skip(1))
            {
                assert_eq!(book.undo().as_deref(), Some(*name));
                assert_eq!(book.tree(), state);
            }
            assert!(!book.can_undo());
            for (name, state) in ["one", "two", "three"].iter().zip(&states[1..]) {
                assert!(book.can_redo());
                assert_eq!(book.redo().as_deref(), Some(*name));
                assert_eq!(book.tree(), state);
            }
            assert!(!book.can_redo());
        }
    }

    #[test]
    fn a_new_change_clears_what_can_be_redone() {
        let mut book = Book::new(sample().0);
        add(&mut book, "one");
        add(&mut book, "two");
        book.undo();
        // Neither a change without effect nor a refused one counts.
        book.change("nothing", |_| Ok(())).unwrap();
        let refused = book.change("refused", |tree| {
            tree.move_items(
                &[Id::new_v4()],
                Place {
                    parent: Some(Id::new_v4()),
                    before: None,
                },
            )
        });
        assert!(refused.is_err());
        assert!(book.can_redo());
        add(&mut book, "three");
        assert!(!book.can_redo());
        assert_eq!(book.redo(), None);
        assert_eq!(book.undo().as_deref(), Some("three"));
        assert_eq!(book.undo().as_deref(), Some("one"));
    }

    #[test]
    fn the_number_of_steps_is_limited() {
        let mut book = Book::new(sample().0);
        for _ in 0..MAX_STEPS + 5 {
            add(&mut book, "new");
        }
        let newest = book.tree().clone();
        assert_eq!(std::iter::from_fn(|| book.undo()).count(), MAX_STEPS);
        assert_eq!(std::iter::from_fn(|| book.redo()).count(), MAX_STEPS);
        assert_eq!(*book.tree(), newest);
    }

    #[test]
    fn redo_does_not_bring_back_what_was_forgotten() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        let (credential, set) = (Id::new_v4(), Id::new_v4());
        let mut item = book.tree().get(ids["a"]).unwrap().clone();
        item.settings.login = Some(Login::Credential { id: credential });
        item.settings.highlight = Some(Highlight::Set(set));
        book.change("edit", |tree| tree.edit(ids["a"], item))
            .unwrap();
        add(&mut book, "new");
        book.undo();
        book.undo();
        // Still needed, because redo can bring it back.
        assert_eq!(book.credentials(), [credential].into());
        book.change_for_good(|tree| {
            tree.forget_credential(credential);
            tree.forget_highlight(set);
        });
        assert!(book.credentials().is_empty());
        for step in ["edit", "new"] {
            assert_eq!(book.redo().as_deref(), Some(step));
            assert!(book.tree().uses_of_credential(credential).is_empty());
            assert!(book.tree().uses_of_highlight(set).is_empty());
            let settings = &book.tree().get(ids["a"]).unwrap().settings;
            assert_eq!(settings.login, Some(Login::Ask { user: None }));
            assert_eq!(settings.highlight, Some(Highlight::None));
        }
    }

    #[test]
    fn deleted_entries_still_need_their_login() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        assert!(book.credentials().is_empty());
        let id = Id::new_v4();
        let mut item = book.tree().get(ids["x-a"]).unwrap().clone();
        item.settings.login = Some(Login::Own { id });
        book.change("edit", |tree| tree.edit(ids["x-a"], item))
            .unwrap();
        book.change("delete", |tree| {
            tree.remove(&[ids["a"]]);
            Ok(())
        })
        .unwrap();
        assert_eq!(book.credentials(), [id].into());
        book.undo();
        let login = book.tree().get(ids["x-a"]).unwrap().settings.login.clone();
        assert_eq!(login, Some(Login::Own { id }));
        // A copy uses the same one until it gets another login.
        let mut copy = Id::new_v4();
        book.change("copy", |tree| {
            copy = tree.duplicate(&[ids["x-a"]])[0];
            Ok(())
        })
        .unwrap();
        assert_eq!(book.tree().get(copy).unwrap().settings.login, login);
    }

    #[test]
    fn a_forgotten_credential_does_not_come_back() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        let credential = Id::new_v4();
        let mut item = book.tree().get(ids["a"]).unwrap().clone();
        item.settings.login = Some(Login::Credential { id: credential });
        book.change("edit", |tree| tree.edit(ids["a"], item))
            .unwrap();
        assert_eq!(book.tree().uses_of_credential(credential), [ids["a"]]);
        book.change("delete", |tree| {
            tree.remove(&[ids["a"]]);
            Ok(())
        })
        .unwrap();
        book.change_for_good(|tree| tree.forget_credential(credential));
        assert_eq!(book.undo().as_deref(), Some("delete"));
        assert!(book.tree().uses_of_credential(credential).is_empty());
        let login = &book.tree().get(ids["a"]).unwrap().settings.login;
        assert_eq!(*login, Some(Login::Ask { user: None }));
        // The steps themselves are still there.
        assert_eq!(book.undo().as_deref(), Some("edit"));
    }

    #[test]
    fn a_forgotten_highlight_set_does_not_come_back() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        let set = Id::new_v4();
        let mut item = book.tree().get(ids["a"]).unwrap().clone();
        item.settings.highlight = Some(Highlight::Set(set));
        book.change("edit", |tree| tree.edit(ids["a"], item))
            .unwrap();
        book.change("delete", |tree| {
            tree.remove(&[ids["a"]]);
            Ok(())
        })
        .unwrap();
        book.change_for_good(|tree| tree.forget_highlight(set));
        assert_eq!(book.undo().as_deref(), Some("delete"));
        assert!(book.tree().uses_of_highlight(set).is_empty());
        let highlight = book.tree().get(ids["a"]).unwrap().settings.highlight;
        assert_eq!(highlight, Some(Highlight::None));
    }

    #[test]
    fn a_deleted_jump_host_comes_back_with_its_uses() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        let (host, user) = (ids["top"], ids["x-a"]);
        let mut item = book.tree().get(user).unwrap().clone();
        item.settings.jump = Some(Jump::Via(host));
        book.change("edit", |tree| tree.edit(user, item)).unwrap();
        let before = book.tree().clone();
        book.change("delete", |tree| {
            tree.remove(&[host]);
            Ok(())
        })
        .unwrap();
        assert_eq!(book.tree().jumps(user), Ok(vec![]));
        assert_eq!(book.undo().as_deref(), Some("delete"));
        assert_eq!(*book.tree(), before);
        assert_eq!(book.tree().jumps(user), Ok(vec![host]));
    }

    #[test]
    fn moving_into_a_loop_is_refused() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        let (folder, host, top) = (ids["b"], ids["x-a"], ids["top"]);
        for (id, jump) in [(folder, host), (host, top)] {
            let mut item = book.tree().get(id).unwrap().clone();
            item.settings.jump = Some(Jump::Via(jump));
            book.change("edit", |tree| tree.edit(id, item)).unwrap();
        }
        let before = book.tree().clone();
        let inside = Place {
            parent: Some(folder),
            before: None,
        };
        let result = book.change("move", |tree| tree.move_items(&[top], inside));
        assert!(matches!(result, Err(TreeError::JumpLoop(_))));
        assert_eq!(*book.tree(), before);
    }

    #[test]
    fn a_refused_or_empty_change_is_no_step() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree.clone());
        let inside = Place {
            parent: Some(ids["b"]),
            before: None,
        };
        assert!(
            book.change("move", |tree| tree.move_items(&[ids["a"]], inside))
                .is_err()
        );
        let same = Place {
            parent: Some(ids["a"]),
            before: None,
        };
        book.change("move", |tree| tree.move_items(&[ids["b"]], same))
            .unwrap();
        assert!(!book.can_undo());
        assert_eq!(**book.tree(), tree);
    }
}
