//! Folders and connections, and the rules for changing them.

use std::collections::{HashMap, HashSet};

use thiserror::Error;

use crate::address::{AddressError, Target, check_host};
use crate::inventory::ObjectRef;
use crate::settings::{
    Effective, Highlight, Jump, Login, MAX_LABEL_CHARS, Origin, Settings, nearest,
};
use crate::text::is_plain;

pub type Id = uuid::Uuid;

const MAX_NAME: usize = 200;
const MAX_NOTES: usize = 100_000;
/// Jump hosts one after the other.
pub const MAX_JUMPS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    /// `None` at the top level.
    pub parent: Option<Id>,
    pub settings: Settings,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Connection {
        host: String,
        port: u16,
        notes: String,
        /// The device on an inventory server that it was copied from.
        origin: Option<ObjectRef>,
    },
}

impl Item {
    pub fn is_folder(&self) -> bool {
        self.kind == Kind::Folder
    }

    pub fn check(&self) -> Result<(), TreeError> {
        check_name(&self.name)?;
        self.settings.check()?;
        if let Kind::Connection {
            host,
            port,
            notes,
            origin,
        } = &self.kind
        {
            check_host(host)?;
            if origin.as_ref().is_some_and(|origin| !origin.is_valid()) {
                return Err(TreeError::BadOrigin);
            }
            if *port == 0 {
                return Err(AddressError::BadPort.into());
            }
            check_notes(notes)?;
        }
        Ok(())
    }
}

pub(crate) fn check_name(name: &str) -> Result<(), TreeError> {
    if name.trim().is_empty() {
        return Err(TreeError::NoName);
    }
    if name.chars().count() > MAX_NAME || !is_plain(name) {
        return Err(TreeError::BadName);
    }
    Ok(())
}

pub(crate) fn check_notes(notes: &str) -> Result<(), TreeError> {
    if notes.len() > MAX_NOTES {
        return Err(TreeError::LongNotes);
    }
    Ok(())
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum TreeError {
    #[error("Enter a name.")]
    NoName,
    #[error("The name is too long or contains characters that are not allowed.")]
    BadName,
    #[error("The notes are too long.")]
    LongNotes,
    #[error("{0}")]
    Address(#[from] AddressError),
    #[error("Choose a credential.")]
    NoCredential,
    #[error("Enter the login.")]
    NoOwnLogin,
    #[error("A template cannot have a login of its own. Choose a saved credential instead.")]
    OwnLoginInTemplate,
    #[error("Choose a jump host.")]
    NoJump,
    #[error("Enter the commands, at most 100 lines without special characters.")]
    BadCommands,
    #[error("Enter a text for the label, at most {MAX_LABEL_CHARS} characters.")]
    BadLabel,
    #[error("Allow at least one {0}.")]
    NoMethod(&'static str),
    /// The names of the connections, in the order of the jumps.
    #[error("The jump hosts form a loop: {}.", .0.join(" → "))]
    JumpLoop(Vec<String>),
    #[error("“{0}” would need more than {MAX_JUMPS} jump hosts one after the other.")]
    ManyJumps(String),
    #[error("The jump host of “{0}” no longer exists. Edit the connection to choose another one.")]
    LostJump(String),
    #[error(
        "The jump host for “{0}” no longer exists. Choose another one for the device, its \
         group or its inventory server."
    )]
    LostInventoryJump(String),
    #[error("The device that a connection was copied from is not given correctly.")]
    BadOrigin,
    #[error("A folder cannot be moved into itself.")]
    IntoItself,
    #[error("This folder no longer exists.")]
    NoFolder,
    #[error("This entry no longer exists.")]
    NoItem,
    #[error("The ID {0} is used twice.")]
    SameId(Id),
    #[error("Some folders contain each other.")]
    Circle,
}

/// Where to put moved items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub parent: Option<Id>,
    /// In front of this item, otherwise at the end.
    pub before: Option<Id>,
}

/// All folders and connections. The order of the children is the sort order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tree {
    items: HashMap<Id, Item>,
    /// An entry for each folder that has children, and `None` for the top.
    children: HashMap<Option<Id>, Vec<Id>>,
}

impl Tree {
    /// Builds a tree from items in any order; siblings in the given order.
    pub fn from_items(list: impl IntoIterator<Item = (Id, Item)>) -> Result<Self, TreeError> {
        let mut tree = Self::default();
        for (id, item) in list {
            item.check()?;
            tree.children.entry(item.parent).or_default().push(id);
            if tree.items.insert(id, item).is_some() {
                return Err(TreeError::SameId(id));
            }
        }
        for parent in tree.children.keys() {
            tree.check_parent(*parent)?;
        }
        // What cannot be reached from the top is in a circle.
        if tree.walk(None).len() != tree.items.len() {
            return Err(TreeError::Circle);
        }
        Ok(tree)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: Id) -> Option<&Item> {
        self.items.get(&id)
    }

    pub fn is_folder(&self, id: Id) -> bool {
        self.get(id).is_some_and(Item::is_folder)
    }

    pub fn children(&self, parent: Option<Id>) -> &[Id] {
        self.children.get(&parent).map_or(&[], Vec::as_slice)
    }

    /// The folders around an item, nearest first.
    pub fn folders_above(&self, id: Id) -> impl Iterator<Item = Id> {
        let parent = |id: Id| self.get(id).and_then(|item| item.parent);
        std::iter::successors(parent(id), move |id| parent(*id))
    }

    /// Names of the folders around an item, outermost first.
    pub fn path(&self, id: Id) -> Vec<&str> {
        let mut names: Vec<_> = self
            .folders_above(id)
            .filter_map(|id| self.get(id))
            .map(|item| item.name.as_str())
            .collect();
        names.reverse();
        names
    }

    /// Everything below, in the order of the tree, with the depth. Without
    /// recursion, because folders can be nested to any depth.
    pub fn walk(&self, parent: Option<Id>) -> Vec<(Id, u32)> {
        let mut found = Vec::new();
        let mut open: Vec<_> = self
            .children(parent)
            .iter()
            .rev()
            .map(|c| (*c, 0))
            .collect();
        while let Some((id, depth)) = open.pop() {
            found.push((id, depth));
            open.extend(
                self.children(Some(id))
                    .iter()
                    .rev()
                    .map(|c| (*c, depth + 1)),
            );
        }
        found
    }

    /// The given items without those inside another given one, in the order of
    /// the tree.
    pub fn outermost(&self, ids: &[Id]) -> Vec<Id> {
        let wanted: HashSet<Id> = ids.iter().copied().collect();
        self.walk(None)
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| wanted.contains(id))
            .filter(|id| !self.folders_above(*id).any(|above| wanted.contains(&above)))
            .collect()
    }

    /// The connections among the given items and in the given folders.
    pub fn connections(&self, ids: &[Id]) -> Vec<Id> {
        self.outermost(ids)
            .into_iter()
            .flat_map(|id| {
                let below = self.walk(Some(id)).into_iter().map(|(id, _)| id);
                std::iter::once(id).chain(below)
            })
            .filter(|id| !self.is_folder(*id))
            .collect()
    }

    /// Whether `id` is `folder` itself or somewhere inside it.
    pub fn is_within(&self, id: Id, folder: Id) -> bool {
        id == folder || self.folders_above(id).any(|above| above == folder)
    }

    // Settings

    /// The value that applies to an item, and where it comes from.
    pub fn effective<T: Clone + Default>(
        &self,
        id: Id,
        setting: impl Fn(&Settings) -> &Option<T>,
    ) -> Effective<T> {
        let own = self.get(id).and_then(|i| setting(&i.settings).clone());
        let above = self
            .folders_above(id)
            .map(|folder| self.of_folder(folder, &setting));
        nearest(std::iter::once((Origin::Own, own)).chain(above))
    }

    /// The value that something in this folder inherits.
    pub fn inherited<T: Clone + Default>(
        &self,
        folder: Option<Id>,
        setting: impl Fn(&Settings) -> &Option<T>,
    ) -> Effective<T> {
        let chain = folder
            .into_iter()
            .flat_map(|id| std::iter::once(id).chain(self.folders_above(id)));
        nearest(chain.map(|folder| self.of_folder(folder, &setting)))
    }

    fn of_folder<T: Clone>(
        &self,
        folder: Id,
        setting: impl Fn(&Settings) -> &Option<T>,
    ) -> (Origin, Option<T>) {
        let value = self.get(folder).and_then(|i| setting(&i.settings).clone());
        (Origin::Folder(folder), value)
    }

    /// Where a connection leads, with the user name that applies.
    pub fn target(&self, id: Id) -> Option<Target> {
        let Kind::Connection { host, port, .. } = &self.get(id)?.kind else {
            return None;
        };
        let login = self.effective(id, |s| &s.login).value;
        Some(Target {
            user: login.user().map(str::to_owned),
            host: host.clone(),
            port: *port,
        })
    }

    /// Folders and connections that have this credential set themselves, in
    /// the order of the tree.
    pub fn uses_of_credential(&self, credential: Id) -> Vec<Id> {
        let uses = |id: &Id| {
            let login = self.get(*id).and_then(|item| item.settings.login.as_ref());
            login.and_then(Login::credential) == Some(credential)
        };
        self.walk(None)
            .into_iter()
            .map(|(id, _)| id)
            .filter(uses)
            .collect()
    }

    /// Folders and connections that have this highlight set chosen themselves,
    /// in the order of the tree.
    pub fn uses_of_highlight(&self, set: Id) -> Vec<Id> {
        let uses = |id: &Id| {
            let highlight = self.get(*id).and_then(|item| item.settings.highlight);
            highlight.and_then(Highlight::set) == Some(set)
        };
        self.walk(None)
            .into_iter()
            .map(|(id, _)| id)
            .filter(uses)
            .collect()
    }

    // Jump hosts

    /// The connections to go through, starting with the first one to connect
    /// to. The settings of each jump host count as well.
    pub fn jumps(&self, id: Id) -> Result<Vec<Id>, TreeError> {
        let name = |id: Id| self.get(id).map(|i| i.name.clone()).unwrap_or_default();
        let mut way = vec![id];
        loop {
            let last = way[way.len() - 1];
            let jump = self.effective(last, |s| &s.jump);
            let Some(next) = jump.value.host() else { break };
            // A jump host in the folder that it is set for.
            if next == last && jump.origin != Origin::Own {
                break;
            }
            if !self.get(next).is_some_and(|item| !item.is_folder()) {
                return Err(TreeError::LostJump(name(last)));
            }
            if let Some(start) = way.iter().position(|id| *id == next) {
                way.push(next);
                return Err(TreeError::JumpLoop(
                    way[start..].iter().map(|id| name(*id)).collect(),
                ));
            }
            if way.len() > MAX_JUMPS {
                return Err(TreeError::ManyJumps(name(id)));
            }
            way.push(next);
        }
        way.remove(0);
        way.reverse();
        Ok(way)
    }

    /// The connections to go through for a device of an inventory server, which
    /// has this jump host. It is in no tree, so it cannot be part of a loop.
    pub fn jumps_for_device(&self, name: &str, jump: Jump) -> Result<Vec<Id>, TreeError> {
        let Some(host) = jump.host() else {
            return Ok(Vec::new());
        };
        if !self.get(host).is_some_and(|item| !item.is_folder()) {
            return Err(TreeError::LostInventoryJump(name.to_owned()));
        }
        let mut way = self.jumps(host)?;
        if way.len() >= MAX_JUMPS {
            return Err(TreeError::ManyJumps(name.to_owned()));
        }
        way.push(host);
        Ok(way)
    }

    /// The devices that local connections were copied from.
    pub fn origins(&self) -> HashSet<&ObjectRef> {
        let origins = self.items.values().filter_map(|item| match &item.kind {
            Kind::Connection { origin, .. } => origin.as_ref(),
            Kind::Folder => None,
        });
        origins.collect()
    }

    /// Refuses jump hosts that do not work and did before. What was wrong
    /// already must not get in the way of other changes.
    pub fn check_jumps(&self, before: &Self) -> Result<(), TreeError> {
        let mut jumps = self.items.values().filter_map(|item| item.settings.jump);
        if jumps.all(|jump| jump == Jump::None) {
            return Ok(());
        }
        for (id, _) in self.walk(None) {
            if self.is_folder(id) {
                continue;
            }
            if let Err(error) = self.jumps(id)
                && (before.get(id).is_none() || before.jumps(id).is_ok())
            {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Folders and connections that have one of these set as jump host
    /// themselves, except those that are among or inside them.
    pub fn uses_as_jump(&self, ids: &[Id]) -> Vec<Id> {
        let hosts: HashSet<Id> = self.connections(ids).into_iter().collect();
        self.walk(None)
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| {
                let jump = self.get(*id).and_then(|item| item.settings.jump);
                jump.and_then(Jump::host)
                    .is_some_and(|h| hosts.contains(&h))
            })
            .filter(|id| !ids.iter().any(|gone| self.is_within(*id, *gone)))
            .collect()
    }

    // Changes

    pub(crate) fn settings_mut(&mut self, id: Id) -> Option<&mut Settings> {
        self.items.get_mut(&id).map(|item| &mut item.settings)
    }

    /// Everything that uses this credential asks for the login instead.
    pub fn forget_credential(&mut self, credential: Id) {
        for id in self.uses_of_credential(credential) {
            if let Some(item) = self.items.get_mut(&id) {
                item.settings.login = Some(Login::default());
            }
        }
    }

    /// Whatever uses this highlight set has none from now on.
    pub fn forget_highlight(&mut self, set: Id) {
        for id in self.uses_of_highlight(set) {
            if let Some(item) = self.items.get_mut(&id) {
                item.settings.highlight = Some(Highlight::None);
            }
        }
    }

    fn check_parent(&self, parent: Option<Id>) -> Result<(), TreeError> {
        match parent {
            Some(id) if !self.is_folder(id) => Err(TreeError::NoFolder),
            _ => Ok(()),
        }
    }

    /// Adds an item at the end of its folder.
    pub fn add(&mut self, item: Item) -> Result<Id, TreeError> {
        item.check()?;
        self.check_parent(item.parent)?;
        let id = Id::new_v4();
        self.children.entry(item.parent).or_default().push(id);
        self.items.insert(id, item);
        Ok(id)
    }

    /// Replaces the content of an item. With another folder, it moves to the
    /// end of that one.
    pub fn edit(&mut self, id: Id, item: Item) -> Result<(), TreeError> {
        item.check()?;
        let old = self.get(id).ok_or(TreeError::NoItem)?;
        // Turning a folder into a connection would lose what is inside.
        if old.is_folder() != item.is_folder() {
            return Err(TreeError::NoItem);
        }
        if old.parent != item.parent {
            let end = Place {
                parent: item.parent,
                before: None,
            };
            self.move_items(&[id], end)?;
        }
        self.items.insert(id, item);
        Ok(())
    }

    /// Whether `move_items` would accept this.
    pub fn check_move(&self, ids: &[Id], parent: Option<Id>) -> Result<(), TreeError> {
        self.check_parent(parent)?;
        if parent.is_some_and(|folder| ids.iter().any(|id| self.is_within(folder, *id))) {
            return Err(TreeError::IntoItself);
        }
        Ok(())
    }

    /// Moves items together. They keep their order; what is inside a moved
    /// folder stays there.
    pub fn move_items(&mut self, ids: &[Id], to: Place) -> Result<(), TreeError> {
        self.check_move(ids, to.parent)?;
        let moved = self.outermost(ids);
        // The item to put them in front of may itself be moved.
        let siblings = self.children(to.parent);
        let before = to.before.and_then(|before| {
            let start = siblings.iter().position(|id| *id == before)?;
            siblings[start..]
                .iter()
                .find(|id| !moved.contains(id))
                .copied()
        });
        for id in &moved {
            self.unlink(*id);
        }
        let siblings = self.children.entry(to.parent).or_default();
        let at = before
            .and_then(|before| siblings.iter().position(|id| *id == before))
            .unwrap_or(siblings.len());
        siblings.splice(at..at, moved.iter().copied());
        for id in &moved {
            if let Some(item) = self.items.get_mut(id) {
                item.parent = to.parent;
            }
        }
        self.tidy(to.parent);
        Ok(())
    }

    /// Deletes items with everything inside. What used one of them as jump
    /// host has none afterwards.
    pub fn remove(&mut self, ids: &[Id]) {
        for id in self.uses_as_jump(ids) {
            if let Some(item) = self.items.get_mut(&id) {
                item.settings.jump = Some(Jump::None);
            }
        }
        for id in self.outermost(ids) {
            self.unlink(id);
            for (below, _) in self.walk(Some(id)) {
                self.items.remove(&below);
                self.children.remove(&Some(below));
            }
            self.items.remove(&id);
            self.children.remove(&Some(id));
        }
    }

    /// Copies items with everything inside. Each copy follows its original.
    /// Returns the copies.
    pub fn duplicate(&mut self, ids: &[Id]) -> Vec<Id> {
        let mut copies = Vec::new();
        for id in self.outermost(ids) {
            let below = self.walk(Some(id));
            let Some(mut item) = self.get(id).cloned() else {
                continue;
            };
            let copy = Id::new_v4();
            item.name = self.copy_name(&item);
            let siblings = self.children.entry(item.parent).or_default();
            let at = siblings
                .iter()
                .position(|s| *s == id)
                .map_or(0, |at| at + 1);
            siblings.insert(at, copy);
            self.items.insert(copy, item);
            let mut new_ids = HashMap::from([(id, copy)]);
            // Folders come before what is inside them.
            for (old, _) in below {
                let Some(mut item) = self.get(old).cloned() else {
                    continue;
                };
                let new = Id::new_v4();
                item.parent = item.parent.and_then(|p| new_ids.get(&p).copied());
                self.children.entry(item.parent).or_default().push(new);
                self.items.insert(new, item);
                new_ids.insert(old, new);
            }
            copies.push(copy);
        }
        copies
    }

    fn copy_name(&self, item: &Item) -> String {
        let taken: HashSet<&str> = self
            .children(item.parent)
            .iter()
            .filter_map(|id| self.get(*id))
            .map(|sibling| sibling.name.as_str())
            .collect();
        let short: String = item.name.chars().take(MAX_NAME - 20).collect();
        (1u32..)
            .map(|n| match n {
                1 => format!("{short} (copy)"),
                n => format!("{short} (copy {n})"),
            })
            .find(|name| !taken.contains(name.as_str()))
            .unwrap_or(short)
    }

    fn unlink(&mut self, id: Id) {
        let Some(parent) = self.get(id).map(|item| item.parent) else {
            return;
        };
        if let Some(siblings) = self.children.get_mut(&parent) {
            siblings.retain(|sibling| *sibling != id);
        }
        self.tidy(parent);
    }

    /// No empty lists, so that equal trees compare as equal.
    fn tidy(&mut self, parent: Option<Id>) {
        if self.children(parent).is_empty() {
            self.children.remove(&parent);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::settings::{Label, LabelColor, Logging, Login, Scheme};

    pub(crate) fn folder(name: &str, parent: Option<Id>) -> Item {
        Item {
            name: name.into(),
            parent,
            settings: Settings::default(),
            kind: Kind::Folder,
        }
    }

    pub(crate) fn connection(name: &str, parent: Option<Id>) -> Item {
        Item {
            kind: Kind::Connection {
                host: format!("{name}.example.net"),
                port: 22,
                notes: String::new(),
                origin: None,
            },
            ..folder(name, parent)
        }
    }

    /// a / b / c / d, each with a connection x-<folder>, and "top" at the top.
    pub(crate) fn sample() -> (Tree, HashMap<String, Id>) {
        let (mut tree, mut ids) = (Tree::default(), HashMap::new());
        let mut parent = None;
        for name in ["a", "b", "c", "d"] {
            let id = tree.add(folder(name, parent)).unwrap();
            ids.insert(name.to_owned(), id);
            let inside = format!("x-{name}");
            let inner = tree.add(connection(&inside, Some(id))).unwrap();
            ids.insert(inside, inner);
            parent = Some(id);
        }
        ids.insert("top".into(), tree.add(connection("top", None)).unwrap());
        (tree, ids)
    }

    fn names(tree: &Tree, parent: Option<Id>) -> Vec<&str> {
        let children = tree.children(parent).iter();
        children
            .map(|id| tree.get(*id).unwrap().name.as_str())
            .collect()
    }

    fn set_logging(tree: &mut Tree, id: Id, logging: Option<Logging>) {
        let mut item = tree.get(id).unwrap().clone();
        item.settings.logging = logging;
        tree.edit(id, item).unwrap();
    }

    fn logging(tree: &Tree, id: Id) -> (Logging, Origin) {
        let found = tree.effective(id, |s| &s.logging);
        (found.value, found.origin)
    }

    #[test]
    fn settings_come_from_the_nearest_folder() {
        let (mut tree, ids) = sample();
        let deep = ids["x-d"];
        assert_eq!(logging(&tree, deep), (Logging::Off, Origin::Default));
        set_logging(&mut tree, ids["a"], Some(Logging::Plain));
        assert_eq!(
            logging(&tree, deep),
            (Logging::Plain, Origin::Folder(ids["a"]))
        );
        // Override further down
        set_logging(&mut tree, ids["c"], Some(Logging::Raw));
        assert_eq!(
            logging(&tree, deep),
            (Logging::Raw, Origin::Folder(ids["c"]))
        );
        assert_eq!(
            logging(&tree, ids["x-b"]),
            (Logging::Plain, Origin::Folder(ids["a"]))
        );
        // "Off" below a value stops inheritance.
        set_logging(&mut tree, ids["d"], Some(Logging::Off));
        assert_eq!(
            logging(&tree, deep),
            (Logging::Off, Origin::Folder(ids["d"]))
        );
        set_logging(&mut tree, deep, Some(Logging::Plain));
        assert_eq!(logging(&tree, deep), (Logging::Plain, Origin::Own));
    }

    #[test]
    fn labels_colours_and_highlighting_are_inherited() {
        let (mut tree, ids) = sample();
        let set = Id::new_v4();
        let red = Label::Shown {
            text: "PRODUCTION".into(),
            color: LabelColor::Red,
        };
        let mut change = |name: &str, change: &dyn Fn(&mut Settings)| {
            let mut item = tree.get(ids[name]).unwrap().clone();
            change(&mut item.settings);
            tree.edit(ids[name], item).unwrap();
        };
        change("a", &|s| {
            s.label = Some(red.clone());
            s.colors = Some(Scheme::BlackAndWhite);
            s.highlight = Some(Highlight::Set(set));
        });
        // "None" stops the inheritance, each setting on its own
        change("c", &|s| s.label = Some(Label::None));
        change("x-c", &|s| s.highlight = Some(Highlight::None));
        let label = |name: &str| tree.effective(ids[name], |s| &s.label).value;
        assert_eq!(label("x-b"), red);
        assert_eq!(label("x-c"), Label::None);
        assert_eq!(label("top"), Label::None);
        let highlight = |name: &str| tree.effective(ids[name], |s| &s.highlight).value;
        assert_eq!(highlight("x-b"), Highlight::Set(set));
        assert_eq!(highlight("x-c"), Highlight::None);
        let colors = tree.effective(ids["x-c"], |s| &s.colors);
        assert_eq!(colors.value, Scheme::BlackAndWhite);
        assert_eq!(colors.origin, Origin::Folder(ids["a"]));
    }

    #[test]
    fn a_label_needs_a_text() {
        let mut item = connection("x", None);
        for (text, valid) in [
            ("TEST", true),
            (" ", false),
            ("a\nb", false),
            (&*"x".repeat(31), false),
        ] {
            item.settings.label = Some(Label::Shown {
                text: text.into(),
                color: LabelColor::Grey,
            });
            assert_eq!(item.check().is_ok(), valid, "{text:?}");
        }
    }

    #[test]
    fn settings_of_top_level_items() {
        let (mut tree, ids) = sample();
        set_logging(&mut tree, ids["a"], Some(Logging::Raw));
        assert_eq!(logging(&tree, ids["top"]), (Logging::Off, Origin::Default));
        set_logging(&mut tree, ids["top"], Some(Logging::Plain));
        assert_eq!(logging(&tree, ids["top"]), (Logging::Plain, Origin::Own));
    }

    #[test]
    fn settings_follow_a_move() {
        let (mut tree, ids) = sample();
        set_logging(&mut tree, ids["b"], Some(Logging::Raw));
        let top = Place {
            parent: None,
            before: None,
        };
        tree.move_items(&[ids["c"]], top).unwrap();
        assert_eq!(logging(&tree, ids["x-d"]), (Logging::Off, Origin::Default));
        let into = Place {
            parent: Some(ids["b"]),
            before: None,
        };
        tree.move_items(&[ids["top"]], into).unwrap();
        assert_eq!(
            logging(&tree, ids["top"]),
            (Logging::Raw, Origin::Folder(ids["b"]))
        );
    }

    #[test]
    fn logins_are_inherited_but_not_merged() {
        let (mut tree, ids) = sample();
        for (name, user) in [("a", Some("deploy")), ("c", None)] {
            let mut item = tree.get(ids[name]).unwrap().clone();
            let user = user.map(str::to_owned);
            item.settings.login = Some(Login::Ask { user });
            tree.edit(ids[name], item).unwrap();
        }
        let shown = |name: &str| tree.target(ids[name]).unwrap().to_string();
        assert_eq!(shown("x-b"), "deploy@x-b.example.net");
        // "Ask" without a user name is a value and hides the one above.
        assert_eq!(shown("x-d"), "x-d.example.net");
        assert_eq!(shown("top"), "top.example.net");
        assert_eq!(tree.target(ids["a"]), None);
    }

    #[test]
    fn what_a_new_item_would_inherit() {
        let (mut tree, ids) = sample();
        set_logging(&mut tree, ids["b"], Some(Logging::Raw));
        let found = tree.inherited(Some(ids["c"]), |s| &s.logging);
        assert_eq!(found.origin, Origin::Folder(ids["b"]));
        let found = tree.inherited(Some(ids["b"]), |s| &s.logging);
        assert_eq!(found.origin, Origin::Folder(ids["b"]));
        assert_eq!(tree.inherited(None, |s| &s.logging).origin, Origin::Default);
    }

    fn set_jump(tree: &mut Tree, id: Id, jump: Option<Jump>) {
        tree.items.get_mut(&id).unwrap().settings.jump = jump;
    }

    #[test]
    fn jump_hosts_form_chains() {
        let (mut tree, ids) = sample();
        let (a, xa, xb, xd, top) = (ids["a"], ids["x-a"], ids["x-b"], ids["x-d"], ids["top"]);
        assert_eq!(tree.jumps(xd), Ok(vec![]));
        set_jump(&mut tree, a, Some(Jump::Via(xa)));
        assert_eq!(tree.jumps(xd), Ok(vec![xa]));
        // It inherits itself, so it connects directly.
        assert_eq!(tree.jumps(xa), Ok(vec![]));
        set_jump(&mut tree, xa, Some(Jump::Via(top)));
        assert_eq!(tree.jumps(xd), Ok(vec![top, xa]));
        // "None" stops the inheritance.
        set_jump(&mut tree, xb, Some(Jump::None));
        assert_eq!(tree.jumps(xb), Ok(vec![]));
    }

    #[test]
    fn jump_hosts_in_a_loop_are_named() {
        let (mut tree, ids) = sample();
        let before = tree.clone();
        let (a, xa, xb, top) = (ids["a"], ids["x-a"], ids["x-b"], ids["top"]);
        let names = |names: &[&str]| {
            let names = names.iter().map(|n| (*n).to_owned()).collect();
            Err::<Vec<Id>, _>(TreeError::JumpLoop(names))
        };
        // Through the folder: x-b inherits x-a, which goes through x-b.
        set_jump(&mut tree, a, Some(Jump::Via(xa)));
        set_jump(&mut tree, xa, Some(Jump::Via(xb)));
        assert_eq!(tree.jumps(xa), names(&["x-a", "x-b", "x-a"]));
        assert!(tree.check_jumps(&before).is_err());
        // It was wrong before, so it does not get in the way.
        assert_eq!(tree.check_jumps(&tree.clone()), Ok(()));
        set_jump(&mut tree, top, Some(Jump::Via(top)));
        assert_eq!(tree.jumps(top), names(&["top", "top"]));
    }

    #[test]
    fn at_most_five_jump_hosts() {
        let mut tree = Tree::default();
        let mut last = None;
        let mut before = tree.clone();
        for number in 0..7 {
            let mut item = connection(&format!("h{number}"), None);
            item.settings.jump = last.map(Jump::Via);
            before = tree.clone();
            let id = tree.add(item).unwrap();
            if number < 6 {
                assert_eq!(tree.jumps(id).unwrap().len(), number);
            }
            last = Some(id);
        }
        let expected = Err(TreeError::ManyJumps("h6".into()));
        assert_eq!(tree.check_jumps(&before), expected);
    }

    #[test]
    fn devices_go_through_local_connections() {
        let (mut tree, ids) = sample();
        let (xa, top) = (ids["x-a"], ids["top"]);
        assert_eq!(tree.jumps_for_device("sw", Jump::None), Ok(vec![]));
        set_jump(&mut tree, xa, Some(Jump::Via(top)));
        let way = tree.jumps_for_device("sw", Jump::Via(xa));
        assert_eq!(way, Ok(vec![top, xa]));
        // It must not silently connect directly, and undo helps.
        let before = tree.clone();
        tree.remove(&[xa]);
        let lost = Err(TreeError::LostInventoryJump("sw".into()));
        assert_eq!(tree.jumps_for_device("sw", Jump::Via(xa)), lost);
        assert_eq!(tree.jumps_for_device("sw", Jump::Via(ids["a"])), lost);
        assert!(before.jumps_for_device("sw", Jump::Via(xa)).is_ok());
        let mut last = top;
        for number in 0..5 {
            let mut item = connection(&format!("h{number}"), None);
            item.settings.jump = Some(Jump::Via(last));
            last = tree.add(item).unwrap();
        }
        let many = Err(TreeError::ManyJumps("sw".into()));
        assert_eq!(tree.jumps_for_device("sw", Jump::Via(last)), many);
    }

    #[test]
    fn deleting_a_jump_host_leaves_none() {
        let (mut tree, ids) = sample();
        let (a, b, xa, xb, top) = (ids["a"], ids["b"], ids["x-a"], ids["x-b"], ids["top"]);
        set_jump(&mut tree, top, Some(Jump::Via(xb)));
        set_jump(&mut tree, xa, Some(Jump::Via(xb)));
        set_jump(&mut tree, ids["c"], Some(Jump::Via(xb)));
        // "c" is inside "b" and goes with it.
        assert_eq!(tree.uses_as_jump(&[b]), [xa, top]);
        assert_eq!(tree.uses_as_jump(&[a]), [top]);
        tree.remove(&[b]);
        assert_eq!(tree.get(top).unwrap().settings.jump, Some(Jump::None));
        assert_eq!(tree.jumps(xa), Ok(vec![]));
        // Only a file that was changed by hand can do this.
        set_jump(&mut tree, top, Some(Jump::Via(xb)));
        assert_eq!(tree.jumps(top), Err(TreeError::LostJump("top".into())));
    }

    #[test]
    fn checks_agent_and_commands() {
        let with = |settings| Item {
            settings,
            ..connection("x", None)
        };
        let agent = |user: &str, key: Option<&str>| {
            let login = Login::Agent {
                user: user.into(),
                key: key.map(str::to_owned),
            };
            with(Settings {
                login: Some(login),
                ..Settings::default()
            })
            .check()
        };
        let key = "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU";
        assert_eq!(agent("me", None), Ok(()));
        assert_eq!(agent("me", Some(key)), Ok(()));
        assert!(agent("", None).is_err());
        assert!(agent("me", Some("SHA256:short")).is_err());
        let commands = |lines: &[&str]| {
            with(Settings {
                commands: Some(
                    lines
                        .iter()
                        .map(|l| (*l).to_owned())
                        .collect::<Vec<_>>()
                        .into(),
                ),
                ..Settings::default()
            })
            .check()
        };
        assert_eq!(commands(&[]), Ok(()));
        assert_eq!(commands(&["cd /srv", "ls"]), Ok(()));
        assert_eq!(commands(&["a\nb"]), Err(TreeError::BadCommands));
        assert_eq!(commands(&["\u{3}"]), Err(TreeError::BadCommands));
    }

    #[test]
    fn a_folder_cannot_go_into_itself() {
        let (mut tree, ids) = sample();
        let before = tree.clone();
        for inside in ["a", "b", "d"] {
            let to = Place {
                parent: Some(ids[inside]),
                before: None,
            };
            // Also when it is moved together with something harmless.
            let moved = [ids["top"], ids["a"]];
            assert_eq!(tree.move_items(&moved, to), Err(TreeError::IntoItself));
            let mut item = tree.get(ids["a"]).unwrap().clone();
            item.parent = to.parent;
            assert_eq!(tree.edit(ids["a"], item), Err(TreeError::IntoItself));
        }
        let to = Place {
            parent: Some(ids["top"]),
            before: None,
        };
        assert_eq!(tree.move_items(&[ids["a"]], to), Err(TreeError::NoFolder));
        assert_eq!(tree, before);
    }

    #[test]
    fn reorders_siblings() {
        let mut tree = Tree::default();
        let ids: Vec<_> = ["1", "2", "3", "4", "5"]
            .map(|name| tree.add(connection(name, None)).unwrap())
            .into();
        let order = |moved: &[usize], before: Option<usize>| {
            let mut tree = tree.clone();
            let moved: Vec<_> = moved.iter().map(|i| ids[*i]).collect();
            let before = before.map(|i| ids[i]);
            tree.move_items(
                &moved,
                Place {
                    parent: None,
                    before,
                },
            )
            .unwrap();
            names(&tree, None).concat()
        };
        assert_eq!(order(&[4], Some(0)), "51234");
        assert_eq!(order(&[0], None), "23451");
        assert_eq!(order(&[3, 0], Some(2)), "21435");
        // In front of one that is moved as well
        assert_eq!(order(&[1, 2], Some(1)), "12345");
        assert_eq!(order(&[0, 1], Some(1)), "12345");
    }

    #[test]
    fn moves_a_folder_with_its_content_only_once() {
        let (mut tree, ids) = sample();
        let all = [ids["x-c"], ids["c"], ids["top"], ids["d"]];
        let to = Place {
            parent: Some(ids["a"]),
            before: Some(ids["x-a"]),
        };
        tree.move_items(&all, to).unwrap();
        assert_eq!(names(&tree, Some(ids["a"])), ["c", "top", "x-a", "b"]);
        assert_eq!(names(&tree, Some(ids["c"])), ["x-c", "d"]);
        assert_eq!(tree.path(ids["x-d"]), ["a", "c", "d"]);
    }

    #[test]
    fn deletes_with_content() {
        let (mut tree, ids) = sample();
        assert_eq!(tree.connections(&[ids["b"], ids["x-d"]]).len(), 3);
        tree.remove(&[ids["b"], ids["x-d"], ids["top"]]);
        assert_eq!(tree.walk(None).len(), 2);
        assert_eq!(tree.items.len(), 2);
        tree.remove(&[ids["a"]]);
        assert_eq!(tree, Tree::default());
    }

    #[test]
    fn duplicates_with_content() {
        let (mut tree, ids) = sample();
        let copy = tree.duplicate(&[ids["b"]])[0];
        tree.duplicate(&[ids["b"]]);
        assert_eq!(
            names(&tree, Some(ids["a"])),
            ["x-a", "b", "b (copy 2)", "b (copy)"]
        );
        assert_eq!(tree.connections(&[copy]).len(), 3);
        assert_eq!(names(&tree, Some(copy)), ["x-b", "c"]);
        assert!(!tree.connections(&[copy]).contains(&ids["x-d"]));
    }

    #[test]
    fn refuses_bad_content() {
        let mut tree = Tree::default();
        assert_eq!(tree.add(folder("  ", None)), Err(TreeError::NoName));
        assert_eq!(tree.add(folder("a\nb", None)), Err(TreeError::BadName));
        assert_eq!(
            tree.add(folder(&"x".repeat(201), None)),
            Err(TreeError::BadName)
        );
        assert_eq!(
            tree.add(folder("a", Some(Id::new_v4()))),
            Err(TreeError::NoFolder)
        );
        assert!(tree.add(connection("a b", None)).is_err());
        let mut item = folder("a", None);
        item.settings.login = Some(Login::Ask {
            user: Some("a b".into()),
        });
        assert!(tree.add(item).is_err());
        assert!(tree.is_empty());
    }

    #[test]
    fn refuses_folders_in_a_circle() {
        let (a, b) = (Id::new_v4(), Id::new_v4());
        let list = [(a, folder("a", Some(b))), (b, folder("b", Some(a)))];
        assert_eq!(Tree::from_items(list), Err(TreeError::Circle));
        let list = [(a, folder("a", None)), (a, folder("b", None))];
        assert_eq!(Tree::from_items(list), Err(TreeError::SameId(a)));
    }
}
