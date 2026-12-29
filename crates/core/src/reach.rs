//! What a setting of a folder, group or server reaches: the connections below
//! that use it, and those that have a nearer value.

use crate::inventory::{Content, Remote};
use crate::rows::RowId;
use crate::settings::{Field, Settings};
use crate::tree::{Id, Tree};

/// Something below with settings of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub id: RowId,
    pub name: String,
    /// The names of what is around it, outermost first.
    pub path: Vec<String>,
    pub own: Settings,
}

#[derive(Debug)]
struct Below {
    depth: u32,
    is_connection: bool,
    owner: Option<Owner>,
}

/// Everything below a folder, group or server.
#[derive(Debug, Default)]
pub struct Reach {
    /// In the order of the tree. A group can appear in several places, and its
    /// settings apply in each of them.
    places: Vec<Vec<Below>>,
}

/// Who uses one setting.
#[derive(Debug, PartialEq, Eq)]
pub struct Affected<'a> {
    /// Connections or devices without a nearer value.
    pub connections: usize,
    /// The outermost entries with a nearer value, each with the number of
    /// connections that use it or a value even nearer. Without empty folders.
    pub nearer: Vec<(&'a Owner, usize)>,
}

impl Affected<'_> {
    /// How many connections have a nearer value.
    pub fn others(&self) -> usize {
        self.nearer.iter().map(|(_, count)| count).sum()
    }
}

impl Reach {
    /// Below a folder of the local tree.
    pub fn local(tree: &Tree, folder: Id) -> Self {
        let below = tree.walk(Some(folder)).into_iter();
        let below = below.filter_map(|(id, depth)| {
            let item = tree.get(id)?;
            let owner = (!item.settings.is_empty()).then(|| Owner {
                id: RowId::Local(id),
                name: item.name.clone(),
                path: tree.path(id).into_iter().map(str::to_owned).collect(),
                own: item.settings.clone(),
            });
            Some(Below {
                depth,
                is_connection: !item.is_folder(),
                owner,
            })
        });
        Self {
            places: vec![below.collect()],
        }
    }

    /// Below the group at this place and everywhere else where it appears, or
    /// below the server itself for `None`.
    pub fn remote(remote: &Remote, at: Option<usize>) -> Self {
        let items = remote.items();
        let places = match at.map(|at| &items[at].content) {
            None => std::iter::once(0..items.len()).collect(),
            Some(Content::Device(_)) => Vec::new(),
            Some(group) => {
                let same = (0..items.len()).filter(|at| items[*at].content == *group);
                same.map(|at| remote.inside(at)).collect()
            }
        };
        let below = |at: usize| {
            let own = remote.own_settings(at).filter(|own| !own.is_empty());
            Below {
                depth: items[at].depth,
                is_connection: matches!(items[at].content, Content::Device(_)),
                owner: own.map(|own| Owner {
                    id: RowId::of(remote, at),
                    name: remote.name(at),
                    path: remote.path(at),
                    own: own.clone(),
                }),
            }
        };
        Self {
            places: places
                .into_iter()
                .map(|place| place.map(below).collect())
                .collect(),
        }
    }

    /// Whether there is no connection below.
    pub fn is_empty(&self) -> bool {
        !self
            .places
            .iter()
            .flatten()
            .any(|below| below.is_connection)
    }

    pub fn of(&self, field: Field) -> Affected<'_> {
        let (mut connections, mut nearer) = (0, Vec::new());
        for place in &self.places {
            // The entry with a nearer value that the current one is in.
            let mut inside: Option<(u32, &Owner, usize)> = None;
            for below in place {
                if inside.is_some_and(|(depth, ..)| below.depth <= depth) {
                    nearer.extend(inside.take().map(|(_, owner, count)| (owner, count)));
                }
                if inside.is_none()
                    && let Some(owner) = &below.owner
                    && field.is_set(&owner.own)
                {
                    inside = Some((below.depth, owner, 0));
                }
                if below.is_connection {
                    match &mut inside {
                        Some((_, _, count)) => *count += 1,
                        None => connections += 1,
                    }
                }
            }
            nearer.extend(inside.map(|(_, owner, count)| (owner, count)));
        }
        nearer.retain(|(_, count)| *count > 0);
        Affected {
            connections,
            nearer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::view::tests::{sample as inventory, server};
    use crate::settings::{Jump, Logging};
    use crate::tree::tests::{folder, sample};
    use crate::tree::{Kind, Place};

    fn set(tree: &mut Tree, id: Id, logging: Logging) {
        let mut item = tree.get(id).unwrap().clone();
        item.settings.logging = Some(logging);
        tree.edit(id, item).unwrap();
    }

    fn logging(logging: Logging) -> Settings {
        Settings {
            logging: Some(logging),
            ..Settings::default()
        }
    }

    /// The number of affected connections, and who has a nearer value.
    fn affected(reach: &Reach, field: Field) -> (usize, Vec<(&str, usize)>) {
        let found = reach.of(field);
        let nearer = found.nearer.iter().map(|(o, n)| (o.name.as_str(), *n));
        (found.connections, nearer.collect())
    }

    #[test]
    fn counts_connections_without_a_nearer_value() {
        let (mut tree, ids) = sample();
        let of = |tree: &Tree, name: &str| Reach::local(tree, ids[name]);
        assert_eq!(affected(&of(&tree, "a"), Field::Logging), (4, vec![]));
        // Its own value does not change what it reaches.
        set(&mut tree, ids["a"], Logging::Plain);
        assert_eq!(affected(&of(&tree, "a"), Field::Logging), (4, vec![]));

        set(&mut tree, ids["x-a"], Logging::Off);
        set(&mut tree, ids["c"], Logging::Raw);
        // Already covered by the folder around it
        set(&mut tree, ids["x-d"], Logging::Plain);
        let reach = of(&tree, "a");
        let mut found = affected(&reach, Field::Logging);
        found.1.sort_unstable();
        assert_eq!(found, (1, vec![("c", 2), ("x-a", 1)]));
        assert_eq!(reach.of(Field::Logging).others(), 3);
        // Each setting on its own
        assert_eq!(affected(&reach, Field::Login), (4, vec![]));
        let below_c = of(&tree, "c");
        assert_eq!(affected(&below_c, Field::Logging), (1, vec![("x-d", 1)]));
    }

    #[test]
    fn none_is_a_nearer_value() {
        let (mut tree, ids) = sample();
        let mut item = tree.get(ids["x-b"]).unwrap().clone();
        item.settings.jump = Some(Jump::None);
        tree.edit(ids["x-b"], item).unwrap();
        let reach = Reach::local(&tree, ids["a"]);
        assert_eq!(affected(&reach, Field::Jump), (3, vec![("x-b", 1)]));
        let found = reach.of(Field::Jump);
        assert_eq!(found.nearer[0].0.path, ["a", "b"]);
    }

    #[test]
    fn follows_a_move() {
        let (mut tree, ids) = sample();
        set(&mut tree, ids["top"], Logging::Raw);
        let place = Place {
            parent: Some(ids["b"]),
            before: None,
        };
        tree.move_items(&[ids["top"], ids["d"]], place).unwrap();
        let reach = Reach::local(&tree, ids["b"]);
        assert_eq!(affected(&reach, Field::Logging), (3, vec![("top", 1)]));
        let reach = Reach::local(&tree, ids["c"]);
        assert_eq!(affected(&reach, Field::Logging), (1, vec![]));
    }

    #[test]
    fn folders_without_connections_do_not_count() {
        let (mut tree, ids) = sample();
        let empty = tree.add(folder("empty", Some(ids["d"]))).unwrap();
        set(&mut tree, empty, Logging::Raw);
        let reach = Reach::local(&tree, ids["d"]);
        assert_eq!(affected(&reach, Field::Logging), (1, vec![]));
        assert!(!reach.is_empty());
        assert!(Reach::local(&tree, empty).is_empty());
    }

    #[test]
    fn agrees_with_what_sessions_use() {
        let (mut tree, ids) = sample();
        set(&mut tree, ids["b"], Logging::Plain);
        set(&mut tree, ids["x-c"], Logging::Raw);
        let before = tree.clone();
        // Changes the folder and looks who notices it.
        set(&mut tree, ids["b"], Logging::Off);
        let value = |tree: &Tree, id: Id| tree.effective(id, |s| &s.logging).value;
        let changed = tree.walk(None).into_iter().filter(|(id, _)| {
            let is_connection = matches!(tree.get(*id).unwrap().kind, Kind::Connection { .. });
            is_connection && value(&tree, *id) != value(&before, *id)
        });
        let reach = Reach::local(&tree, ids["b"]);
        assert_eq!(reach.of(Field::Logging).connections, changed.count());
    }

    #[test]
    fn works_for_servers_and_groups() {
        let mut server = server(&["region", "site"]);
        server.set_group("site", "1", "Zurich", logging(Logging::Raw));
        let remote = Remote::new(server, Some(inventory().into()));
        let all = remote.devices(&(0..remote.items().len()).collect::<Vec<_>>());
        let mut places = 0..remote.items().len();
        let zurich = places.find(|at| remote.name(*at) == "Zurich").unwrap();
        let in_zurich = remote.devices(&[zurich]).len();
        assert!(in_zurich > 0);

        let reach = Reach::remote(&remote, None);
        let rest = all.len() - in_zurich;
        let expected = (rest, vec![("Zurich", in_zurich)]);
        assert_eq!(affected(&reach, Field::Logging), expected);
        assert_eq!(affected(&reach, Field::Login), (all.len(), vec![]));
        let reach = Reach::remote(&remote, Some(zurich));
        assert_eq!(affected(&reach, Field::Logging), (in_zurich, vec![]));
        let device = remote.devices(&[zurich])[0];
        assert!(Reach::remote(&remote, Some(device)).is_empty());
    }

    #[test]
    fn counts_a_group_in_all_of_its_places() {
        // Each role appears in every site that has devices with it.
        let remote = Remote::new(server(&["site", "role"]), Some(inventory().into()));
        let mut found = 0;
        for (at, item) in remote.items().iter().enumerate() {
            let Content::Group { level, id } = &item.content else {
                continue;
            };
            let mut server = remote.server.clone();
            server.set_group(level, id, "x", logging(Logging::Raw));
            let changed = Remote::new(server, remote.state.clone());
            let uses =
                |at: &usize| changed.effective(Some(*at), |s| &s.logging).value == Logging::Raw;
            let users = (0..changed.items().len()).filter(|at| changed.device(*at).is_some());
            let users = users.filter(uses).count();
            let reach = Reach::remote(&remote, Some(at));
            assert_eq!(reach.of(Field::Logging).connections, users, "{level} {id}");
            found += users;
        }
        assert!(found > 0);
    }
}
