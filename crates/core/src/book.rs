//! The tree together with the steps that can be undone.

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
}

impl Book {
    pub fn new(tree: Tree) -> Self {
        Self {
            tree: Arc::new(tree),
            undo: Vec::new(),
        }
    }

    pub fn tree(&self) -> &Arc<Tree> {
        &self.tree
    }

    /// Changes the tree in one step. After an error nothing has changed.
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
        }
        Ok(result)
    }

    /// Changes the tree and all earlier ones, so that undoing something else
    /// does not bring the old state back. This is not a step itself.
    pub fn change_for_good(&mut self, change: impl Fn(&mut Tree)) {
        change(Arc::make_mut(&mut self.tree));
        for (_, tree) in &mut self.undo {
            change(Arc::make_mut(tree));
        }
    }

    /// What the logins need from the vault, now or after undoing something.
    pub fn credentials(&self) -> BTreeSet<Id> {
        let trees = self.undo.iter().map(|(_, tree)| tree);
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
        self.tree = before;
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
