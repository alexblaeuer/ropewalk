//! The tree together with the steps that can be undone.

use std::sync::Arc;

use crate::tree::{Tree, TreeError};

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
        if tree != *self.tree {
            if self.undo.len() == MAX_STEPS {
                self.undo.remove(0);
            }
            let before = std::mem::replace(&mut self.tree, Arc::new(tree));
            self.undo.push((what.into(), before));
        }
        Ok(result)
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
