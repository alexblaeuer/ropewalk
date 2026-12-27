//! Changing several folders and connections in one step.

use std::collections::HashSet;

use crate::settings::{Field, Settings};
use crate::tree::{Id, Kind, Place, Tree, TreeError};

/// What to change. Everything else is left as it is in each item.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BulkEdit {
    /// The folder to move to. `Some(None)` is the top level.
    pub folder: Option<Option<Id>>,
    /// For the connections among the items. Folders have none.
    pub port: Option<u16>,
    /// The settings to change.
    pub fields: Vec<Field>,
    /// Their new values. `None` in here means "from the folder".
    pub values: Settings,
}

/// How many items are different afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Outcome {
    pub folder: usize,
    pub port: usize,
    pub fields: Vec<(Field, usize)>,
    /// Items with at least one change.
    pub items: usize,
}

impl BulkEdit {
    pub fn is_empty(&self) -> bool {
        self.folder.is_none() && self.port.is_none() && self.fields.is_empty()
    }

    /// Changes exactly these items, not what is inside them. After an error
    /// the tree may be half changed, so use a copy or [`crate::book::Book`].
    pub fn apply(&self, tree: &mut Tree, ids: &[Id]) -> Result<Outcome, TreeError> {
        let mut outcome = Outcome {
            fields: self.fields.iter().map(|field| (*field, 0)).collect(),
            ..Outcome::default()
        };
        let mut changed = HashSet::new();
        if let Some(parent) = self.folder {
            tree.check_move(ids, parent)?;
            // Items that are there already keep their position.
            let mut moved = tree.outermost(ids);
            moved.retain(|id| tree.get(*id).is_some_and(|item| item.parent != parent));
            let end = Place {
                parent,
                before: None,
            };
            tree.move_items(&moved, end)?;
            outcome.folder = moved.len();
            changed.extend(moved);
        }
        for id in ids {
            let mut item = tree.get(*id).ok_or(TreeError::NoItem)?.clone();
            let mut differs = false;
            if let (Some(new), Kind::Connection { port, .. }) = (self.port, &mut item.kind)
                && *port != new
            {
                *port = new;
                outcome.port += 1;
                differs = true;
            }
            for (field, count) in &mut outcome.fields {
                if field.copy(&self.values, &mut item.settings) {
                    *count += 1;
                    differs = true;
                }
            }
            if differs {
                tree.edit(*id, item)?;
                changed.insert(*id);
            }
        }
        outcome.items = changed.len();
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithms::{Algorithms, Selection};
    use crate::book::Book;
    use crate::settings::{Highlight, Jump, Label, LabelColor, Logging, Login, Scheme};
    use crate::tree::tests::{connection, folder, sample};

    /// Every setting has a value that is different for each number.
    fn settings(number: usize) -> Settings {
        Settings {
            commands: Some(vec![format!("cd /srv/{number}")].into()),
            logging: Some(Logging::Raw),
            colors: Some(Scheme::BlackAndWhite),
            highlight: Some(Highlight::Set(Id::from_u128(number as u128))),
            label: Some(Label::Shown {
                text: format!("L{number}"),
                color: LabelColor::Teal,
            }),
            jump: Some(Jump::None),
            login: Some(Login::Ask {
                user: Some(format!("user{number}")),
            }),
            algorithms: Some(Algorithms::Own(Selection::new(|_| true))),
        }
    }

    fn fifty() -> (Book, Vec<Id>) {
        let mut tree = Tree::default();
        let parent = tree.add(folder("all", None)).unwrap();
        let ids = (0..50)
            .map(|number| {
                let mut item = connection(&format!("host-{number}"), Some(parent));
                item.settings = settings(number);
                item.kind = Kind::Connection {
                    host: format!("10.0.0.{number}"),
                    port: 2000 + number as u16,
                    notes: format!("Note {number}"),
                    origin: None,
                };
                tree.add(item).unwrap()
            })
            .collect();
        (Book::new(tree), ids)
    }

    #[test]
    fn each_field_on_its_own_leaves_all_others_alone() {
        let new = Settings {
            commands: Some(vec![].into()),
            logging: Some(Logging::Plain),
            colors: Some(Scheme::RopewalkLight),
            highlight: Some(Highlight::None),
            label: Some(Label::None),
            jump: None,
            login: None,
            algorithms: Some(Algorithms::default()),
        };
        for field in Field::ALL {
            let (mut book, ids) = fifty();
            let before = book.tree().clone();
            let edit = BulkEdit {
                fields: vec![field],
                values: new.clone(),
                ..BulkEdit::default()
            };
            let outcome = book.change("edit", |tree| edit.apply(tree, &ids)).unwrap();
            assert_eq!(outcome.items, 50, "{field:?}");
            assert_eq!(outcome.fields, [(field, 50)]);
            for id in &ids {
                let mut expected = before.get(*id).unwrap().clone();
                assert!(field.copy(&new, &mut expected.settings));
                assert_eq!(book.tree().get(*id), Some(&expected), "{field:?}");
            }
            assert_eq!(book.undo().as_deref(), Some("edit"));
            assert_eq!(*book.tree(), before);
            assert!(!book.can_undo());
        }
    }

    #[test]
    fn port_alone_and_a_mixed_selection() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        let before = book.tree().clone();
        // A folder, a connection inside it, and one elsewhere.
        let chosen = [ids["b"], ids["x-b"], ids["top"]];
        let edit = BulkEdit {
            port: Some(2222),
            fields: vec![Field::Logging],
            values: Settings {
                logging: Some(Logging::Plain),
                ..Settings::default()
            },
            ..BulkEdit::default()
        };
        let outcome = book
            .change("edit", |tree| edit.apply(tree, &chosen))
            .unwrap();
        assert_eq!((outcome.port, outcome.items), (2, 3));
        assert_eq!(outcome.fields, [(Field::Logging, 3)]);
        let tree = book.tree().clone();
        for (id, _) in tree.walk(None) {
            if !chosen.contains(&id) {
                assert_eq!(tree.get(id), before.get(id));
            }
        }
        // Again, nothing is different, so it is no step either.
        let again = book
            .change("again", |tree| edit.apply(tree, &chosen))
            .unwrap();
        assert_eq!((again.port, again.items), (0, 0));
        assert_eq!(book.undo().as_deref(), Some("edit"));
        assert_eq!(*book.tree(), before);
    }

    #[test]
    fn moves_together_with_other_changes() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        let before = book.tree().clone();
        let edit = BulkEdit {
            folder: Some(Some(ids["a"])),
            port: Some(2222),
            ..BulkEdit::default()
        };
        // "x-a" is there already, and "x-c" goes along with its folder.
        let chosen = [ids["x-a"], ids["c"], ids["x-c"], ids["top"]];
        let outcome = book
            .change("edit", |tree| edit.apply(tree, &chosen))
            .unwrap();
        assert_eq!((outcome.folder, outcome.port, outcome.items), (2, 3, 4));
        let tree = book.tree().clone();
        assert_eq!(
            tree.children(Some(ids["a"])),
            [ids["x-a"], ids["b"], ids["c"], ids["top"]]
        );
        assert_eq!(tree.get(ids["x-c"]).unwrap().parent, Some(ids["c"]));
        book.undo();
        assert_eq!(*book.tree(), before);
    }

    #[test]
    fn a_refused_change_changes_nothing() {
        let (tree, ids) = sample();
        let mut book = Book::new(tree);
        let before = book.tree().clone();
        let chosen = [ids["x-a"], ids["b"], ids["top"]];
        let into_itself = BulkEdit {
            folder: Some(Some(ids["c"])),
            port: Some(1),
            ..BulkEdit::default()
        };
        let loop_of_one = BulkEdit {
            fields: vec![Field::Jump],
            values: Settings {
                jump: Some(Jump::Via(ids["top"])),
                ..Settings::default()
            },
            ..BulkEdit::default()
        };
        let bad_port = BulkEdit {
            port: Some(0),
            ..BulkEdit::default()
        };
        for edit in [into_itself, loop_of_one, bad_port] {
            let result = book.change("edit", |tree| edit.apply(tree, &chosen));
            assert!(result.is_err(), "{edit:?}");
            assert_eq!(*book.tree(), before);
            assert!(!book.can_undo());
        }
    }
}
