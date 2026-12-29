//! A server as a section of the tree: its groups and devices in order, and the
//! settings that apply to them.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Device, Inventory, Node, ObjectRef, Server, Summary};
use crate::settings::{Effective, Field, Origin, Settings, nearest};
use crate::tree::Id;

/// Level and ID of a group.
type Step = (String, String);

/// One place where a group is shown. The same group can appear in several, for
/// example a role in each site.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupPath {
    pub server: Id,
    /// From the outside to the inside.
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Group {
        level: String,
        id: String,
    },
    /// Its place in [`Inventory::devices`].
    Device(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub depth: u32,
    pub content: Content,
    /// The place of the group around it.
    parent: Option<usize>,
}

/// A server and its last state. Items are known by their place in the section.
#[derive(Debug)]
pub struct Remote {
    pub server: Server,
    /// `None` if it was never read.
    pub state: Option<Arc<Inventory>>,
    pub summary: Summary,
    items: Vec<Item>,
    groups: HashMap<Vec<Step>, usize>,
    /// By kind and ID.
    devices: HashMap<Step, usize>,
}

/// Its content in the order of the tree, groups before devices.
fn flatten(node: Node, parent: Option<usize>, depth: u32, items: &mut Vec<Item>) {
    for (level, id, inside) in node.groups {
        let at = items.len();
        items.push(Item {
            depth,
            content: Content::Group { level, id },
            parent,
        });
        // As deep as the levels, which limit the nesting.
        flatten(inside, Some(at), depth + 1, items);
    }
    items.extend(node.devices.into_iter().map(|device| Item {
        depth,
        content: Content::Device(device),
        parent,
    }));
}

impl Remote {
    pub fn new(server: Server, state: Option<Arc<Inventory>>) -> Self {
        let mut remote = Self {
            server,
            state,
            summary: Summary::default(),
            items: Vec::new(),
            groups: HashMap::new(),
            devices: HashMap::new(),
        };
        let Some(state) = remote.state.clone() else {
            return remote;
        };
        let view = state.view(&remote.server);
        remote.summary = view.summary;
        flatten(view.root, None, 0, &mut remote.items);
        for at in 0..remote.items.len() {
            match remote.items[at].content {
                Content::Group { .. } => {
                    remote.groups.insert(remote.steps(at), at);
                }
                Content::Device(device) => {
                    let device = &state.devices[device];
                    let key = (device.kind.clone(), device.id.clone());
                    remote.devices.insert(key, at);
                }
            }
        }
        remote
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// An item and those around it, from the inside to the outside.
    pub(crate) fn line(&self, at: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(Some(at), |at| self.items[*at].parent)
    }

    fn steps(&self, at: usize) -> Vec<Step> {
        let groups = self
            .line(at)
            .filter_map(|at| match &self.items[at].content {
                Content::Group { level, id } => Some((level.clone(), id.clone())),
                Content::Device(_) => None,
            });
        let mut steps: Vec<_> = groups.collect();
        steps.reverse();
        steps
    }

    /// Of a group.
    pub fn group_path(&self, at: usize) -> GroupPath {
        GroupPath {
            server: self.server.id,
            steps: self.steps(at),
        }
    }

    pub fn find_group(&self, path: &GroupPath) -> Option<usize> {
        let is_here = path.server == self.server.id;
        self.groups.get(&path.steps).copied().filter(|_| is_here)
    }

    pub fn find_device(&self, device: &ObjectRef) -> Option<usize> {
        let key = (device.kind.clone(), device.id.clone());
        let is_here = device.server == self.server.id;
        self.devices.get(&key).copied().filter(|_| is_here)
    }

    /// `None` for a group.
    pub fn device(&self, at: usize) -> Option<&Device> {
        match self.items[at].content {
            Content::Device(device) => self.state.as_ref()?.devices.get(device),
            Content::Group { .. } => None,
        }
    }

    pub fn device_ref(&self, at: usize) -> Option<ObjectRef> {
        self.device(at).map(|device| ObjectRef {
            server: self.server.id,
            kind: device.kind.clone(),
            id: device.id.clone(),
        })
    }

    /// Where to connect to. `None` for a group, and for a device without an
    /// address that can be used.
    pub fn host(&self, at: usize) -> Option<String> {
        self.device(at)?.host(&self.server)
    }

    pub fn name(&self, at: usize) -> String {
        let (name, id) = match &self.items[at].content {
            Content::Group { level, id } => {
                let group = self.state.as_ref().and_then(|s| s.groups.get(level, id));
                (group.map(|group| &group.name), id)
            }
            Content::Device(_) => match self.device(at) {
                Some(device) => (Some(&device.name), &device.id),
                None => return String::new(),
            },
        };
        // A source may leave names empty.
        let name = name.filter(|name| !name.trim().is_empty());
        name.cloned().unwrap_or_else(|| format!("#{id}"))
    }

    /// The names of the server and the groups around an item, outermost first.
    pub fn path(&self, at: usize) -> Vec<String> {
        let above = self.line(at).skip(1).map(|at| self.name(at));
        let mut names: Vec<_> = above.chain([self.server.name.clone()]).collect();
        names.reverse();
        names
    }

    /// The items inside a group, at any depth.
    pub fn inside(&self, at: usize) -> std::ops::Range<usize> {
        let depth = self.items[at].depth;
        let after = &self.items[at + 1..];
        let count = after.iter().take_while(|item| item.depth > depth).count();
        at + 1..at + 1 + count
    }

    /// The given items without those inside another given one, in order.
    pub fn outermost(&self, items: &[usize]) -> Vec<usize> {
        let mut items = items.to_vec();
        items.sort_unstable();
        items.dedup();
        let mut end = 0;
        items.retain(|at| {
            let is_outside = *at >= end;
            if is_outside {
                end = self.inside(*at).end;
            }
            is_outside
        });
        items
    }

    /// The devices among the given items and in the given groups.
    pub fn devices(&self, items: &[usize]) -> Vec<usize> {
        let items = self.outermost(items).into_iter();
        let all = items.flat_map(|at| at..self.inside(at).end);
        all.filter(|at| matches!(self.items[*at].content, Content::Device(_)))
            .collect()
    }

    // Settings

    /// What is set on a group or device itself.
    pub fn own_settings(&self, at: usize) -> Option<&Settings> {
        match &self.items[at].content {
            Content::Group { level, id } => self.server.group_settings(level, id),
            Content::Device(_) => {
                let device = self.device(at)?;
                self.server.device_settings(&device.kind, &device.id)
            }
        }
    }

    /// The value that applies to an item, or to the server for `None`, and
    /// where it comes from.
    pub fn effective<T: Clone + Default>(
        &self,
        at: Option<usize>,
        setting: impl Fn(&Settings) -> &Option<T>,
    ) -> Effective<T> {
        let line = at.into_iter().flat_map(|at| self.line(at));
        let groups = line.map(|above| {
            let value = self.own_settings(above);
            let value = value.and_then(|own| setting(own).clone());
            let origin = if Some(above) == at {
                Origin::Own
            } else if value.is_some() {
                Origin::Inventory(self.name(above))
            } else {
                Origin::Default
            };
            (origin, value)
        });
        let origin = match at {
            Some(_) => Origin::Inventory(self.server.name.clone()),
            None => Origin::Own,
        };
        let server = (origin, setting(&self.server.settings).clone());
        nearest(groups.chain([server]))
    }

    /// What an item inherits, with everything that is set nowhere left out.
    pub fn inherited(&self, at: usize) -> Settings {
        fn get<T: Clone + Default>(
            remote: &Remote,
            at: Option<usize>,
            setting: impl Fn(&Settings) -> &Option<T>,
        ) -> Option<T> {
            let found = remote.effective(at, setting);
            (found.origin != Origin::Default).then_some(found.value)
        }
        let above = self.items[at].parent;
        Settings {
            commands: get(self, above, |s| &s.commands),
            logging: get(self, above, |s| &s.logging),
            colors: get(self, above, |s| &s.colors),
            highlight: get(self, above, |s| &s.highlight),
            label: get(self, above, |s| &s.label),
            jump: get(self, above, |s| &s.jump),
            login: get(self, above, |s| &s.login),
            algorithms: get(self, above, |s| &s.algorithms),
        }
    }

    /// The name of the group or server that an item inherits this setting from.
    /// `None` if it is set nowhere above.
    pub fn inherited_from(&self, at: usize, field: Field) -> Option<String> {
        let is_set = |at: &usize| self.own_settings(*at).is_some_and(|s| field.is_set(s));
        let group = self.line(at).skip(1).find(is_set).map(|at| self.name(at));
        let server = || field.is_set(&self.server.settings);
        group.or_else(|| server().then(|| self.server.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::view::tests::{sample, server};
    use super::*;
    use crate::settings::{Jump, Logging};

    fn remote(server: Server) -> Remote {
        Remote::new(server, Some(sample().into()))
    }

    fn at(remote: &Remote, name: &str) -> usize {
        let mut all = 0..remote.items.len();
        all.find(|at| remote.name(*at) == name).unwrap()
    }

    fn logging(value: Logging) -> Settings {
        Settings {
            logging: Some(value),
            ..Settings::default()
        }
    }

    fn found(remote: &Remote, name: &str) -> (Logging, Origin) {
        let found = remote.effective(Some(at(remote, name)), |s| &s.logging);
        (found.value, found.origin)
    }

    #[test]
    fn items_know_their_place() {
        let remote = remote(server(&["region", "site", "location"]));
        let sw = at(&remote, "sw");
        assert_eq!(
            remote.path(sw).join("/"),
            "/Europe/Switzerland/Zurich/Floor/Room"
        );
        assert_eq!(
            remote.find_device(&remote.device_ref(sw).unwrap()),
            Some(sw)
        );
        let zurich = at(&remote, "Zurich");
        let path = remote.group_path(zurich);
        assert_eq!(path.steps.last(), Some(&("site".into(), "1".into())));
        assert_eq!(remote.find_group(&path), Some(zurich));
        assert_eq!(remote.inside(zurich).len(), 4);
        let vm = at(&remote, "vm");
        assert_eq!(remote.outermost(&[vm, zurich, sw]), [zurich]);
        assert_eq!(remote.devices(&[vm, zurich]), [sw, vm]);
        // The same IDs on another server are something else.
        let other = GroupPath {
            server: Id::new_v4(),
            ..path
        };
        assert_eq!(remote.find_group(&other), None);
        assert!(Remote::new(server(&[]), None).items().is_empty());
    }

    #[test]
    fn settings_come_from_the_nearest_group() {
        let mut server = server(&["region", "site", "location"]);
        server.name = "HQ".into();
        let from = |name: &str| Origin::Inventory(name.into());
        let default = (Logging::Off, Origin::Default);
        assert_eq!(found(&remote(server.clone()), "sw"), default);
        server.settings = logging(Logging::Plain);
        let all = remote(server.clone());
        assert_eq!(found(&all, "sw"), (Logging::Plain, from("HQ")));
        assert_eq!(all.effective(None, |s| &s.logging).origin, Origin::Own);
        server.set_group("region", "1", "Europe", logging(Logging::Raw));
        let all = remote(server.clone());
        assert_eq!(found(&all, "sw"), (Logging::Raw, from("Europe")));
        assert_eq!(found(&all, "Europe"), (Logging::Raw, Origin::Own));
        assert_eq!(found(&all, "lost"), (Logging::Plain, from("HQ")));
        // "Off" is a value and hides the ones above.
        server.set_group("site", "1", "Zurich", logging(Logging::Off));
        let all = remote(server.clone());
        assert_eq!(found(&all, "sw"), (Logging::Off, from("Zurich")));
        let zurich = at(&all, "Zurich");
        assert_eq!(all.inherited(zurich), logging(Logging::Raw));
        assert_eq!(all.inherited(at(&all, "Europe")), logging(Logging::Plain));
        // Another level: its settings do not apply, but are still there.
        server.levels = ["location".into()].into();
        let flat = remote(server.clone());
        assert_eq!(found(&flat, "sw"), (Logging::Plain, from("HQ")));
        server.levels = ["site".into()].into();
        assert_eq!(found(&remote(server.clone()), "sw").1, from("Zurich"));
        // Nothing of its own left
        server.set_group("site", "1", "Zurich", Settings::default());
        assert_eq!(server.groups.len(), 1);
    }

    #[test]
    fn settings_of_a_device_win() {
        let mut server = server(&["region", "site", "location"]);
        server.name = "HQ".into();
        server.settings = logging(Logging::Plain);
        server.set_group("site", "1", "Zurich", logging(Logging::Raw));
        // The device "sw" and the virtual machine "vm" may share an ID.
        let kind_and_id = |remote: &Remote, name: &str| {
            let device = remote.device_ref(at(remote, name)).unwrap();
            (device.kind, device.id)
        };
        let before = remote(server.clone());
        let (kind, id) = kind_and_id(&before, "sw");
        let own = Settings {
            jump: Some(Jump::None),
            ..logging(Logging::Off)
        };
        server.set_device(&kind, &id, "sw", own.clone());
        // The same ID, but of a kind that is not there.
        server.set_device("other", &id, "other", logging(Logging::Raw));
        let all = remote(server.clone());
        assert_eq!(found(&all, "sw"), (Logging::Off, Origin::Own));
        let from_zurich = Origin::Inventory("Zurich".into());
        assert_eq!(found(&all, "vm"), (Logging::Raw, from_zurich));
        let sw = at(&all, "sw");
        assert_eq!(all.own_settings(sw), Some(&own));
        // What it would have without its own ones, and from where.
        assert_eq!(all.inherited(sw), logging(Logging::Raw));
        let from = |name: &str, field| all.inherited_from(at(&all, name), field);
        assert_eq!(from("sw", Field::Logging).as_deref(), Some("Zurich"));
        assert_eq!(from("Zurich", Field::Logging).as_deref(), Some("HQ"));
        assert_eq!(from("sw", Field::Jump), None);
        // In another place they stay.
        server.levels.clear();
        assert_eq!(found(&remote(server.clone()), "sw").1, Origin::Own);
        server.set_device(&kind, &id, "sw", Settings::default());
        assert_eq!(server.devices.len(), 1);
    }

    #[test]
    fn settings_follow_a_device() {
        const DAY: u64 = 24 * 60 * 60;
        let mut server = server(&["site"]);
        let mut state = sample();
        let device = state.devices[0].clone();
        let (kind, id) = (&*device.kind, &*device.id);
        server.set_device(kind, id, "old name", logging(Logging::Raw));
        server.set_device("other", id, "Gone", logging(Logging::Raw));
        // A new name and another place.
        state.devices[0].name = "renamed".into();
        state.devices[0].places.clear();
        server.follow_devices(&state.devices, 1000);
        assert_eq!(server.devices[0].name, "renamed");
        assert_eq!(server.devices[0].gone_since, None);
        assert_eq!(server.devices[1].gone_since, Some(1000));
        let moved = Remote::new(server.clone(), Some(state.clone().into()));
        assert_eq!(found(&moved, "renamed"), (Logging::Raw, Origin::Own));
        server.follow_devices(&state.devices, 1000 + 89 * DAY);
        assert_eq!(server.devices.len(), 2);
        server.follow_devices(&state.devices, 1000 + 90 * DAY);
        assert_eq!(server.devices.len(), 1);
    }

    #[test]
    fn settings_apply_wherever_the_group_appears() {
        let mut server = server(&["site", "role"]);
        server.set_group("role", "1", "Switch", logging(Logging::Raw));
        let mut state = sample();
        let mut second = state.devices[1].clone();
        second.id = "9".into();
        second.name = "second".into();
        second.places.insert("site".into(), "1".into());
        state.devices.push(second);
        let remote = Remote::new(server, Some(state.into()));
        for name in ["lost", "second"] {
            assert_eq!(found(&remote, name).0, Logging::Raw, "{name}");
        }
        assert_eq!(found(&remote, "sw").0, Logging::Off);
    }

    #[test]
    fn settings_of_lost_groups_are_kept_for_a_while() {
        const DAY: u64 = 24 * 60 * 60;
        let mut server = server(&["site"]);
        server.set_group("site", "1", "old name", logging(Logging::Raw));
        server.set_group("site", "99", "Gone", logging(Logging::Raw));
        let groups = sample().groups;
        server.follow_groups(&groups, 1000);
        assert_eq!(server.groups[0].name, "Zurich");
        assert_eq!(server.groups[1].gone_since, Some(1000));
        server.follow_groups(&groups, 1000 + 89 * DAY);
        assert_eq!(server.groups.len(), 2);
        // It returned, so the time starts again.
        let mut back = groups.clone();
        let sites = back.0.get_mut("site").unwrap();
        sites.insert("99".into(), sites["1"].clone());
        server.follow_groups(&back, 1000 + 89 * DAY);
        assert_eq!(server.groups[1].gone_since, None);
        server.follow_groups(&groups, 1000 + 95 * DAY);
        assert_eq!(server.groups.len(), 2);
        server.follow_groups(&groups, 1000 + 185 * DAY);
        assert_eq!(server.groups.len(), 1);
    }
}
