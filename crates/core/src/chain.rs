//! Every place that can set something for an item, to show where its settings
//! come from.

use crate::inventory::Remote;
use crate::rows::RowId;
use crate::settings::{Field, Settings};
use crate::tree::{Id, Tree};

/// A folder, server or group around an item, or the item itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Level {
    pub id: RowId,
    pub name: String,
    /// What is set there, without anything inherited.
    pub own: Settings,
}

/// What a level does for one setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    NotSet,
    /// It has a value, but a nearer level has one too.
    Overridden,
    Applies,
}

/// The levels from the outside to the inside. The last one is the item itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    levels: Vec<Level>,
}

impl Chain {
    /// For a folder or connection of the local tree. `None` if it is gone.
    pub fn local(tree: &Tree, id: Id) -> Option<Self> {
        tree.get(id)?;
        let line = std::iter::once(id).chain(tree.folders_above(id));
        let mut levels: Vec<_> = line
            .filter_map(|id| {
                let item = tree.get(id)?;
                Some(Level {
                    id: RowId::Local(id),
                    name: item.name.clone(),
                    own: item.settings.clone(),
                })
            })
            .collect();
        levels.reverse();
        Some(Self { levels })
    }

    /// For a group or device, or for the server itself with `None`.
    pub fn remote(remote: &Remote, at: Option<usize>) -> Self {
        let mut levels: Vec<_> = at
            .into_iter()
            .flat_map(|at| remote.line(at))
            .map(|at| Level {
                id: RowId::of(remote, at),
                name: remote.name(at),
                own: remote.own_settings(at).cloned().unwrap_or_default(),
            })
            .collect();
        levels.push(Level {
            id: RowId::Section(Some(remote.server.id)),
            name: remote.server.name.clone(),
            own: remote.server.settings.clone(),
        });
        levels.reverse();
        Self { levels }
    }

    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    /// The settings of the item itself.
    pub fn own(&self) -> Option<&Settings> {
        self.levels.last().map(|level| &level.own)
    }

    /// The place of the level whose value applies. `None` if it is set nowhere.
    pub fn origin(&self, field: Field) -> Option<usize> {
        self.levels
            .iter()
            .rposition(|level| field.is_set(&level.own))
    }

    pub fn is_own(&self, field: Field) -> bool {
        self.own().is_some_and(|own| field.is_set(own))
    }

    pub fn role(&self, field: Field, at: usize) -> Role {
        match self.origin(field) {
            Some(origin) if origin == at => Role::Applies,
            Some(origin) if at < origin && field.is_set(&self.levels[at].own) => Role::Overridden,
            _ => Role::NotSet,
        }
    }

    /// The settings that contain the value that applies.
    pub fn applied(&self, field: Field) -> Option<&Settings> {
        self.origin(field).map(|at| &self.levels[at].own)
    }

    /// "Production / DC1" for DC1.
    pub fn path(&self, at: usize) -> String {
        let names: Vec<_> = self.levels.iter().map(|l| l.name.as_str()).collect();
        names[..=at].join(" / ")
    }

    /// The name of a level, or its path if another level has the same name.
    pub fn clear_name(&self, at: usize) -> String {
        let name = &self.levels[at].name;
        if self.levels.iter().filter(|l| l.name == *name).count() > 1 {
            self.path(at)
        } else {
            name.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::view::tests::{sample as inventory, server};
    use crate::settings::{Jump, Logging};
    use crate::tree::Place;
    use crate::tree::tests::sample;

    fn change(tree: &mut Tree, id: Id, change: impl FnOnce(&mut Settings)) {
        let mut item = tree.get(id).unwrap().clone();
        change(&mut item.settings);
        tree.edit(id, item).unwrap();
    }

    fn roles(chain: &Chain, field: Field) -> Vec<Role> {
        let levels = 0..chain.levels().len();
        levels.map(|at| chain.role(field, at)).collect()
    }

    #[test]
    fn shows_every_level_and_the_nearest_value() {
        use Role::*;
        let (mut tree, ids) = sample();
        let deep = ids["x-c"];
        let chain = Chain::local(&tree, deep).unwrap();
        let names: Vec<_> = chain.levels().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "x-c"]);
        assert_eq!(roles(&chain, Field::Logging), [NotSet; 4]);
        assert_eq!(chain.origin(Field::Logging), None);
        assert_eq!(chain.applied(Field::Logging), None);

        change(&mut tree, ids["a"], |s| s.logging = Some(Logging::Plain));
        change(&mut tree, ids["c"], |s| s.logging = Some(Logging::Raw));
        let chain = Chain::local(&tree, deep).unwrap();
        let expected = [Overridden, NotSet, Applies, NotSet];
        assert_eq!(roles(&chain, Field::Logging), expected);
        assert!(!chain.is_own(Field::Logging));
        let applied = chain.applied(Field::Logging).unwrap();
        assert_eq!(applied.logging, Some(Logging::Raw));
        // Each setting on its own
        assert_eq!(roles(&chain, Field::Jump), [NotSet; 4]);
    }

    #[test]
    fn none_is_a_value() {
        let (mut tree, ids) = sample();
        let host = Jump::Via(ids["top"]);
        change(&mut tree, ids["a"], |s| s.jump = Some(host));
        change(&mut tree, ids["x-a"], |s| s.jump = Some(Jump::None));
        let chain = Chain::local(&tree, ids["x-a"]).unwrap();
        let expected = [Role::Overridden, Role::Applies];
        assert_eq!(roles(&chain, Field::Jump), expected);
        assert!(chain.is_own(Field::Jump));
        assert_eq!(chain.own().unwrap().own_fields(), [Field::Jump]);
    }

    #[test]
    fn follows_a_move() {
        let (mut tree, ids) = sample();
        change(&mut tree, ids["a"], |s| s.logging = Some(Logging::Plain));
        let top = Chain::local(&tree, ids["top"]).unwrap();
        assert_eq!(top.origin(Field::Logging), None);
        let place = Place {
            parent: Some(ids["b"]),
            before: None,
        };
        tree.move_items(&[ids["top"]], place).unwrap();
        let top = Chain::local(&tree, ids["top"]).unwrap();
        assert_eq!(top.origin(Field::Logging), Some(0));
        assert_eq!(top.levels().len(), 3);
    }

    #[test]
    fn agrees_with_what_sessions_use() {
        let (mut tree, ids) = sample();
        change(&mut tree, ids["b"], |s| s.logging = Some(Logging::Plain));
        change(&mut tree, ids["d"], |s| s.logging = Some(Logging::Off));
        for (id, _) in tree.walk(None) {
            let chain = Chain::local(&tree, id).unwrap();
            let value = chain.applied(Field::Logging).and_then(|s| s.logging);
            let effective = tree.effective(id, |s| &s.logging).value;
            assert_eq!(value.unwrap_or_default(), effective);
        }
    }

    #[test]
    fn the_path_tells_equal_names_apart() {
        let (mut tree, ids) = sample();
        let mut item = tree.get(ids["c"]).unwrap().clone();
        item.name = "a".into();
        tree.edit(ids["c"], item).unwrap();
        let chain = Chain::local(&tree, ids["x-c"]).unwrap();
        assert_eq!(chain.clear_name(0), "a");
        assert_eq!(chain.clear_name(1), "b");
        assert_eq!(chain.clear_name(2), "a / b / a");
    }

    #[test]
    fn works_for_servers_groups_and_devices() {
        let mut server = server(&["region", "site"]);
        server.name = "HQ".into();
        server.settings.logging = Some(Logging::Plain);
        let own = Settings {
            logging: Some(Logging::Raw),
            ..Settings::default()
        };
        server.set_group("site", "1", "Zurich", own);
        let remote = Remote::new(server, Some(inventory().into()));
        let mut all = 0..remote.items().len();
        let sw = all.find(|at| remote.name(*at) == "sw").unwrap();

        let chain = Chain::remote(&remote, Some(sw));
        assert_eq!(chain.path(4), "HQ / Europe / Switzerland / Zurich / sw");
        assert_eq!(chain.role(Field::Logging, 0), Role::Overridden);
        assert_eq!(chain.origin(Field::Logging), Some(3));
        assert_eq!(chain.levels()[4].id, RowId::of(&remote, sw));

        let chain = Chain::remote(&remote, None);
        assert_eq!(chain.levels().len(), 1);
        assert!(chain.is_own(Field::Logging));
    }

    #[test]
    fn nothing_for_an_item_that_is_gone() {
        assert_eq!(Chain::local(&Tree::default(), Id::new_v4()), None);
    }
}
