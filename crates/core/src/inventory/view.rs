//! What was read from a server, and how it becomes a tree.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use super::{Choice, Filters, Level, Server, Shape};
use crate::address::check_host;

/// Deeper nesting is not shown. It also ends loops in what a server sends.
const MAX_DEPTH: usize = 32;

/// The group for each level, by the keys of the levels.
type Places = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Device {
    pub kind: String,
    /// Unique for this kind on this server only.
    pub id: String,
    pub name: String,
    pub address: Option<IpAddr>,
    /// Nested levels have the innermost group.
    pub places: Places,
    /// Values for the filters without a level, for example tags.
    pub labels: BTreeMap<String, Vec<String>>,
}

impl Device {
    /// Where to connect to. `None` if the server does not say, or if it cannot
    /// be used as a host.
    pub fn host(&self, server: &Server) -> Option<String> {
        let host = if server.connect_by_name {
            self.name.clone()
        } else {
            self.address?.to_string()
        };
        check_host(&host).ok().map(|()| host)
    }
}

/// A region, a site, a role and so on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    /// The group of the same level around it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Groups of other levels that it belongs to.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inside: Places,
}

/// All groups that are known, by level and ID.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Groups(pub BTreeMap<String, BTreeMap<String, Group>>);

impl Groups {
    pub fn get(&self, level: &str, id: &str) -> Option<&Group> {
        self.0.get(level)?.get(id)
    }

    pub fn of(&self, level: &str) -> impl Iterator<Item = (&str, &Group)> {
        let groups = self.0.get(level).into_iter().flatten();
        groups.map(|(id, group)| (id.as_str(), group))
    }

    /// The group and those around it, from the outside to the inside.
    fn line<'a>(&'a self, level: &str, id: &'a str) -> Vec<&'a str> {
        let mut line = vec![id];
        let mut now = id;
        while let Some(parent) = self.get(level, now).and_then(|g| g.parent.as_deref()) {
            if line.contains(&parent) || line.len() == MAX_DEPTH {
                break;
            }
            line.push(parent);
            now = parent;
        }
        line.reverse();
        line
    }

    /// The names from the outside to the inside, to tell groups apart.
    pub fn path(&self, level: &Level, id: &str) -> String {
        let name = |level: &str, id: &str| self.get(level, id).map_or("?", |g| g.name.as_str());
        let line = self.line(&level.key, id).into_iter();
        let mut names: Vec<_> = line.map(|id| name(&level.key, id)).collect();
        if let Some(around) = &level.named_in
            && let Some(outer) = self
                .get(&level.key, id)
                .and_then(|group| group.inside.get(around))
        {
            names.insert(0, name(around, outer));
        }
        names.join(" / ")
    }

    /// Adds what a group says about other levels: a location is in a site,
    /// and that site is in a region.
    pub fn complete(&self, places: &mut Places) {
        let mut open: Vec<_> = places.clone().into_iter().collect();
        while let Some((level, id)) = open.pop() {
            let group = self.get(&level, &id);
            for (other, id) in group.into_iter().flat_map(|group| &group.inside) {
                if !places.contains_key(other) {
                    places.insert(other.clone(), id.clone());
                    open.push((other.clone(), id.clone()));
                }
            }
        }
    }

    /// Where a group is, as far as that is known without a device.
    fn places(&self, level: &str, id: &str) -> Places {
        let mut places = Places::from([(level.to_owned(), id.to_owned())]);
        self.complete(&mut places);
        places
    }

    fn matches(&self, level: &str, chosen: &[Choice], places: &Places) -> bool {
        places.get(level).is_some_and(|id| {
            let line = self.line(level, id);
            chosen.iter().any(|choice| line.contains(&&*choice.id))
        })
    }
}

/// The last complete state of a server. It holds the values for all levels, so
/// that other levels can be chosen without reading again. It also holds what
/// they mean, so it can be shown without connecting.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Inventory {
    /// The version of the server.
    pub version: String,
    /// Seconds since 1970.
    pub read_at: u64,
    pub shape: Shape,
    pub groups: Groups,
    pub devices: Vec<Device>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Summary {
    /// How many devices there are of each kind that was asked for, in words
    /// that fit the number.
    pub devices: Vec<(usize, String)>,
    pub groups: usize,
}

/// The devices of a server in their groups.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    pub root: Node,
    pub summary: Summary,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Node {
    /// Level, ID and what is inside.
    pub groups: Vec<(String, String, Node)>,
    /// Places in [`Inventory::devices`].
    pub devices: Vec<usize>,
}

/// How many devices differ between two states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Changes {
    pub new: usize,
    pub removed: usize,
    pub changed: usize,
}

type Path = Vec<(String, String)>;

/// While it is being built.
#[derive(Default)]
struct Branch {
    groups: BTreeMap<(String, String), Branch>,
    devices: Vec<usize>,
}

impl Branch {
    fn at(&mut self, path: Path) -> &mut Self {
        path.into_iter()
            .fold(self, |branch, step| branch.groups.entry(step).or_default())
    }

    fn finish(self, inventory: &Inventory, count: &mut usize) -> Node {
        *count += self.groups.len();
        let groups = self.groups.into_iter();
        let mut groups: Vec<_> = groups
            .map(|((level, id), branch)| (level, id, branch.finish(inventory, count)))
            .collect();
        groups.sort_by_cached_key(|(level, id, _)| {
            let order = inventory.shape.levels.iter().position(|l| l.key == *level);
            let group = inventory.groups.get(level, id);
            (order, group.map(|g| g.name.to_lowercase()), id.clone())
        });
        let mut devices = self.devices;
        devices.sort_by_cached_key(|at| {
            let device = &inventory.devices[*at];
            let id = device.id.clone();
            (device.name.to_lowercase(), device.kind.clone(), id)
        });
        Node { groups, devices }
    }
}

impl Filters {
    /// The same as in the request, in case the server has ignored something.
    pub(super) fn accept(&self, device: &Device, shape: &Shape, groups: &Groups) -> bool {
        self.has_kind(&device.kind)
            && (!self.only_with_address || device.address.is_some())
            && self.chosen.iter().all(|(key, chosen)| {
                let Some(filter) = shape.filter(key) else {
                    return false;
                };
                chosen.is_empty()
                    || filter.not_for.contains(&device.kind)
                    || match &filter.level {
                        Some(level) => groups.matches(level, chosen, &device.places),
                        None => {
                            let labels = device.labels.get(key);
                            labels.is_some_and(|l| chosen.iter().any(|c| l.contains(&c.id)))
                        }
                    }
            })
    }
}

impl Inventory {
    /// Puts the devices into the levels that are chosen for this server.
    pub fn view(&self, server: &Server) -> View {
        let levels = self.shape.levels.iter();
        let levels: Vec<_> = levels.filter(|l| server.levels.contains(&l.key)).collect();
        let mut root = Branch::default();
        let mut counts = BTreeMap::<&str, usize>::new();
        for (at, device) in self.devices.iter().enumerate() {
            if server.filters.accept(device, &self.shape, &self.groups) {
                let path = self.path(&device.places, &levels);
                root.at(path).devices.push(at);
                *counts.entry(&device.kind).or_default() += 1;
            }
        }
        if !server.hide_empty {
            self.add_empty(&server.filters, &levels, &mut root);
        }
        let mut groups = 0;
        let root = root.finish(self, &mut groups);
        let kinds = self.shape.kinds.iter();
        let kinds = kinds.filter(|kind| server.filters.has_kind(&kind.key));
        let devices = kinds.map(|kind| {
            let count = counts.get(&*kind.key).copied().unwrap_or(0);
            let word = if count == 1 { &kind.one } else { &kind.many };
            (count, word.clone())
        });
        let summary = Summary {
            devices: devices.collect(),
            groups,
        };
        View { root, summary }
    }

    /// Levels without a value are left out, so that a device appears one level
    /// higher.
    fn path(&self, places: &Places, levels: &[&Level]) -> Path {
        let mut path = Path::new();
        for level in levels {
            let Some(id) = places.get(&level.key) else {
                continue;
            };
            let line = if level.nested {
                self.groups.line(&level.key, id)
            } else {
                vec![id.as_str()]
            };
            path.extend(line.into_iter().map(|id| (level.key.clone(), id.into())));
        }
        path
    }

    /// A group without devices is only added where the server says where it is.
    /// A role in NetBox, for example, does not belong to any site.
    fn add_empty(&self, filters: &Filters, levels: &[&Level], root: &mut Branch) {
        for (at, level) in levels.iter().enumerate() {
            let knows = |key: &String| level.key == *key || level.within.contains(key);
            if !levels[..at].iter().all(|other| knows(&other.key)) {
                continue;
            }
            for (id, _) in self.groups.of(&level.key) {
                let places = self.groups.places(&level.key, id);
                let is_wanted = filters.chosen.iter().all(|(key, chosen)| {
                    let about = self.shape.filter(key).and_then(|f| f.level.as_ref());
                    about.is_none_or(|about| {
                        !knows(about)
                            || chosen.is_empty()
                            || self.groups.matches(about, chosen, &places)
                    })
                });
                if is_wanted {
                    root.at(self.path(&places, &levels[..=at]));
                }
            }
        }
    }

    fn by_id(&self) -> HashMap<(&str, &str), &Device> {
        let devices = self.devices.iter();
        devices.map(|d| ((&*d.kind, &*d.id), d)).collect()
    }

    /// What is different from an older state of the same server.
    pub fn changes_since(&self, old: &Self) -> Changes {
        let (old, now) = (old.by_id(), self.by_id());
        Changes {
            new: now.keys().filter(|key| !old.contains_key(*key)).count(),
            removed: old.keys().filter(|key| !now.contains_key(*key)).count(),
            changed: now
                .iter()
                .filter(|(key, device)| old.get(*key).is_some_and(|old| old != *device))
                .count(),
        }
    }

    /// Whether it can be shown as it is, or was damaged.
    pub(crate) fn is_valid(&self) -> bool {
        let mut seen = HashSet::new();
        self.devices.iter().all(|d| seen.insert((&d.kind, &d.id)))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::inventory::Source;
    use crate::netbox::NetBox;

    fn places(places: &[(&str, u64)]) -> Places {
        let places = places.iter();
        places
            .map(|(level, id)| ((*level).to_owned(), id.to_string()))
            .collect()
    }

    fn group(name: &str, parent: Option<u64>, inside: &[(&str, u64)]) -> Group {
        Group {
            name: name.into(),
            parent: parent.map(|id| id.to_string()),
            inside: places(inside),
        }
    }

    fn device(id: u64, name: &str, inside: &[(&str, u64)]) -> Device {
        Device {
            kind: "device".into(),
            id: id.to_string(),
            name: name.into(),
            address: Some("10.0.0.1".parse().unwrap()),
            places: places(inside),
            labels: [("status".into(), vec!["active".into()])].into(),
        }
    }

    fn choices(ids: &[u64]) -> Vec<Choice> {
        let ids = ids.iter();
        ids.map(|id| Choice::new(id.to_string(), "x")).collect()
    }

    pub fn sample() -> Inventory {
        let groups = [
            (
                "region",
                vec![
                    (1, group("Europe", None, &[])),
                    (2, group("Switzerland", Some(1), &[])),
                    (3, group("Asia", None, &[])),
                ],
            ),
            ("site-group", vec![(1, group("Offices", None, &[]))]),
            (
                "site",
                vec![
                    (
                        1,
                        group("Zurich", None, &[("region", 2), ("site-group", 1)]),
                    ),
                    (2, group("Basel", None, &[("region", 2)])),
                    (3, group("Nowhere", None, &[])),
                ],
            ),
            (
                "location",
                vec![
                    (1, group("Floor", None, &[("site", 1)])),
                    (2, group("Room", Some(1), &[("site", 1)])),
                ],
            ),
            (
                "rack",
                vec![(1, group("R1", None, &[("site", 1), ("location", 2)]))],
            ),
            (
                "role",
                vec![
                    (1, group("Switch", None, &[])),
                    (2, group("Core", Some(1), &[])),
                    (3, group("Unused", None, &[])),
                ],
            ),
            ("manufacturer", vec![(1, group("Acme", None, &[]))]),
            (
                "device-type",
                vec![(1, group("X1", None, &[("manufacturer", 1)]))],
            ),
            ("platform", vec![(1, group("Linux", None, &[]))]),
            ("tenant", vec![(1, group("Shop", None, &[]))]),
        ];
        let groups = groups.map(|(level, groups)| {
            let groups = groups.into_iter();
            let groups = groups.map(|(id, group)| (id.to_string(), group));
            (level.to_owned(), groups.collect())
        });
        let everywhere = [
            ("region", 2),
            ("site-group", 1),
            ("site", 1),
            ("location", 2),
            ("rack", 1),
            ("role", 2),
            ("manufacturer", 1),
            ("device-type", 1),
            ("platform", 1),
            ("tenant", 1),
        ];
        let mut vm = device(1, "vm", &[("region", 2), ("site", 1), ("site-group", 1)]);
        vm.kind = "virtual-machine".into();
        Inventory {
            version: "4.7.8".into(),
            read_at: 0,
            shape: NetBox.shape(),
            groups: Groups(groups.into()),
            devices: vec![
                device(1, "sw", &everywhere),
                device(2, "lost", &[("site", 3), ("role", 1)]),
                vm,
            ],
        }
    }

    pub fn server(levels: &[&str]) -> Server {
        Server {
            levels: levels.iter().map(|level| (*level).into()).collect(),
            ..NetBox.new_server()
        }
    }

    /// One line for each device, and for each group without anything inside.
    fn lines(inventory: &Inventory, server: &Server) -> Vec<String> {
        fn walk(inventory: &Inventory, node: &Node, path: &str, lines: &mut Vec<String>) {
            for (level, id, node) in &node.groups {
                let name = &inventory.groups.get(level, id).unwrap().name;
                let path = format!("{path}{name}/");
                if node.groups.is_empty() && node.devices.is_empty() {
                    lines.push(path.clone());
                }
                walk(inventory, node, &path, lines);
            }
            for at in &node.devices {
                lines.push(format!("{path}{}", inventory.devices[*at].name));
            }
        }
        let view = inventory.view(server);
        let mut result = Vec::new();
        walk(inventory, &view.root, "", &mut result);
        result
    }

    #[test]
    fn every_single_level() {
        let inventory = sample();
        for (level, path) in [
            ("region", "Europe/Switzerland/sw"),
            ("site-group", "Offices/sw"),
            ("site", "Zurich/sw"),
            ("location", "Floor/Room/sw"),
            ("rack", "R1/sw"),
            ("role", "Core/sw"),
            ("manufacturer", "Acme/sw"),
            ("device-type", "X1/sw"),
            ("platform", "Linux/sw"),
            ("tenant", "Shop/sw"),
        ] {
            let lines = lines(&inventory, &server(&[level]));
            assert!(lines.contains(&path.to_owned()), "{level:?}: {lines:?}");
            assert_eq!(lines.len(), 3, "{level:?}: {lines:?}");
        }
    }

    #[test]
    fn combinations_and_no_level() {
        let inventory = sample();
        assert_eq!(
            lines(&inventory, &server(&["region", "site", "location"])),
            [
                "Europe/Switzerland/Zurich/Floor/Room/sw",
                "Europe/Switzerland/Zurich/vm",
                // Without a region, one level higher.
                "Nowhere/lost",
            ]
        );
        // The order of the levels is always the same.
        assert_eq!(
            lines(&inventory, &server(&["tenant", "role", "region"])),
            [
                "Europe/Switzerland/Core/Shop/sw",
                "Europe/Switzerland/vm",
                "Switch/lost"
            ]
        );
        assert_eq!(lines(&inventory, &server(&[])), ["lost", "sw", "vm"]);
        let shape = NetBox.shape();
        let levels: Vec<_> = shape.levels.iter().map(|level| &*level.key).collect();
        let all = inventory.view(&server(&levels));
        let counts = [(2, "devices".into()), (1, "virtual machine".into())];
        assert_eq!(all.summary.devices, counts);
        // 12 for the first device, and a site and a role for the second one.
        assert_eq!(all.summary.groups, 14);
        assert_eq!(inventory.view(&server(&[])).summary.groups, 0);
    }

    #[test]
    fn empty_groups() {
        let inventory = sample();
        let mut server = server(&["region", "site"]);
        let hidden = lines(&inventory, &server);
        assert!(!hidden.iter().any(|line| line.ends_with('/')), "{hidden:?}");
        server.hide_empty = false;
        let empty = |server: &Server| {
            let mut all = lines(&inventory, server);
            all.retain(|line| line.ends_with('/'));
            all
        };
        assert_eq!(empty(&server), ["Asia/", "Europe/Switzerland/Basel/"]);
        // Only where the filters allow it.
        let regions = choices(&[2]);
        server.filters.chosen.insert("region".into(), regions);
        assert_eq!(empty(&server), ["Europe/Switzerland/Basel/"]);
        server.filters.chosen.clear();
        // Roles belong to no site, so an empty one is only shown on its own.
        server.levels = ["role".into()].into();
        assert_eq!(empty(&server), ["Unused/"]);
        server.levels = ["site".into(), "role".into()].into();
        assert_eq!(empty(&server), ["Basel/"]);
    }

    #[test]
    fn filters_apply_again() {
        let mut inventory = sample();
        inventory.devices[1].address = None;
        let labels = &mut inventory.devices[1].labels;
        labels.insert("tag".into(), vec!["7".into()]);
        let names = |filters: Filters| {
            let server = Server {
                filters,
                ..server(&[])
            };
            lines(&inventory, &server)
        };
        assert_eq!(names(Filters::default()), ["sw", "vm"]);
        let all = || Filters {
            only_with_address: false,
            ..Filters::default()
        };
        let with = |filter: &str, ids: &[u64]| Filters {
            chosen: [(filter.into(), choices(ids))].into(),
            ..all()
        };
        assert_eq!(names(all()), ["lost", "sw", "vm"]);
        // Everything below a nested value belongs to it.
        assert_eq!(names(with("region", &[1])), ["sw", "vm"]);
        assert_eq!(names(with("role", &[1])), ["lost", "sw"]);
        assert_eq!(names(with("role", &[2, 3])), ["sw"]);
        assert_eq!(names(with("tag", &[7, 8])), ["lost"]);
        // Does not exist for virtual machines.
        assert_eq!(names(with("device-type", &[1])), ["sw", "vm"]);
        assert_eq!(names(with("site", &[])), ["lost", "sw", "vm"]);
        let planned = Filters {
            chosen: [("status".into(), vec![Choice::new("planned", "Planned")])].into(),
            ..all()
        };
        assert!(names(planned).is_empty());
        let only = Filters {
            kinds: ["virtual-machine".into()].into(),
            ..all()
        };
        assert_eq!(names(only), ["vm"]);
        // Never more than what was asked for.
        assert!(names(with("unknown", &[1])).is_empty());
    }

    #[test]
    fn changes_are_counted() {
        let old = sample();
        let mut new = sample();
        assert_eq!(new.changes_since(&old), Changes::default());
        new.devices.remove(0);
        new.devices[0].name = "found".into();
        // The same ID, but of another kind
        let mut other = device(2, "vm-2", &[]);
        other.kind = "virtual-machine".into();
        new.devices.push(other);
        let expected = Changes {
            new: 1,
            removed: 1,
            changed: 1,
        };
        assert_eq!(new.changes_since(&old), expected);
    }

    #[test]
    fn loops_end() {
        let mut inventory = sample();
        let regions = inventory.groups.0.get_mut("region").unwrap();
        regions.get_mut("1").unwrap().parent = Some("2".into());
        let lines = lines(&inventory, &server(&["region"]));
        assert!(
            lines.contains(&"Europe/Switzerland/sw".to_owned()),
            "{lines:?}"
        );
    }

    #[test]
    fn host_of_a_device() {
        let mut device = device(1, "web-01", &[]);
        let mut server = server(&[]);
        assert_eq!(device.host(&server).as_deref(), Some("10.0.0.1"));
        server.connect_by_name = true;
        assert_eq!(device.host(&server).as_deref(), Some("web-01"));
        device.name = "-oProxyCommand=x".into();
        assert_eq!(device.host(&server), None);
        server.connect_by_name = false;
        device.address = None;
        assert_eq!(device.host(&server), None);
    }
}
