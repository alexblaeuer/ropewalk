//! Copying devices to the local tree.

use std::sync::Arc;

use super::{Content, Remote};
use crate::rows::RowId;
use crate::tree::{Id, Item, Kind, Place, Tree, TreeError};

/// What was chosen to be copied.
pub struct CopyPlan {
    /// The outermost chosen items of each server.
    chosen: Vec<(Arc<Remote>, Vec<usize>)>,
    pub groups: usize,
    /// Devices that can be copied.
    pub devices: usize,
    /// Those that have no address to connect to are left out.
    pub without_address: usize,
    /// Those that have a copy in the local tree already.
    pub in_local: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Copied {
    /// The new items that are not inside another new one.
    pub items: Vec<Id>,
    pub connections: usize,
}

impl CopyPlan {
    pub fn new(remotes: &[Arc<Remote>], ids: &[RowId], tree: &Tree) -> Self {
        let mut plan = Self {
            chosen: Vec::new(),
            groups: 0,
            devices: 0,
            without_address: 0,
            in_local: 0,
        };
        let origins = tree.origins();
        for remote in remotes {
            let items: Vec<_> = ids.iter().filter_map(|id| id.find_in(remote)).collect();
            let items = remote.outermost(&items);
            let is_group = |at: &&usize| remote.device(**at).is_none();
            plan.groups += items.iter().filter(is_group).count();
            for at in remote.devices(&items) {
                if remote.host(at).is_none() {
                    plan.without_address += 1;
                    continue;
                }
                plan.devices += 1;
                let device = remote.device_ref(at);
                plan.in_local += usize::from(device.is_some_and(|d| origins.contains(&d)));
            }
            plan.chosen.push((remote.clone(), items));
        }
        plan
    }

    /// Adds the copies. They keep the settings of the device itself, and all
    /// others are "from folder". Groups become folders if that is wanted, except those without anything to copy.
    pub fn apply(
        &self,
        tree: &mut Tree,
        to: Place,
        with_folders: bool,
    ) -> Result<Copied, TreeError> {
        let mut copied = Copied::default();
        for (remote, items) in &self.chosen {
            for chosen in items {
                // The new folders around the current item, with their depth.
                let mut around: Vec<(u32, Id)> = Vec::new();
                for at in *chosen..remote.inside(*chosen).end {
                    let item = &remote.items()[at];
                    let kind = match item.content {
                        Content::Group { .. } => {
                            let has_devices = || {
                                let devices = remote.devices(&[at]);
                                devices.into_iter().any(|at| remote.host(at).is_some())
                            };
                            if !with_folders || !has_devices() {
                                continue;
                            }
                            Kind::Folder
                        }
                        Content::Device(_) => match remote.host(at) {
                            Some(host) => Kind::Connection {
                                host,
                                port: remote.server.port,
                                notes: String::new(),
                                origin: remote.device_ref(at),
                            },
                            None => continue,
                        },
                    };
                    around.retain(|(depth, _)| *depth < item.depth);
                    let inside = around.last().map(|(_, id)| *id);
                    let is_folder = kind == Kind::Folder;
                    let own = remote.own_settings(at).filter(|_| !is_folder);
                    let settings = own.cloned().unwrap_or_default();
                    // Names the device if its jump host is gone.
                    tree.jumps_for_device(&remote.name(at), settings.jump.unwrap_or_default())?;
                    let id = tree.add(Item {
                        name: remote.name(at),
                        parent: inside.or(to.parent),
                        settings,
                        kind,
                    })?;
                    if is_folder {
                        around.push((item.depth, id));
                    } else {
                        copied.connections += 1;
                    }
                    if inside.is_none() {
                        copied.items.push(id);
                    }
                }
            }
        }
        tree.move_items(&copied.items, to)?;
        Ok(copied)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Server;
    use super::super::view::tests::{sample, server};
    use super::*;
    use crate::settings::{Commands, Jump, Logging, Settings};
    use crate::tree::tests::sample as local;

    fn remote(server: Server) -> Arc<Remote> {
        let mut state = sample();
        state.devices[1].address = None;
        let mut server = server;
        server.filters.only_with_address = false;
        server.port = 2222;
        server.settings.logging = Some(Logging::Raw);
        Remote::new(server, Some(state.into())).into()
    }

    fn row(remote: &Remote, name: &str) -> RowId {
        let mut all = 0..remote.items().len();
        let at = all.find(|at| remote.name(*at) == name).unwrap();
        RowId::of(remote, at)
    }

    fn lines(tree: &Tree, parent: Id) -> Vec<String> {
        let below = tree.walk(Some(parent)).into_iter();
        below
            .map(|(id, depth)| {
                let dots = ".".repeat(depth as usize);
                format!("{dots}{}", tree.get(id).unwrap().name)
            })
            .collect()
    }

    #[test]
    fn a_group_with_and_without_its_folders() {
        let remote = remote(server(&["region", "site", "location"]));
        let (mut tree, ids) = local();
        let to = Place {
            parent: Some(ids["d"]),
            before: Some(ids["x-d"]),
        };
        let chosen = [row(&remote, "Switzerland"), row(&remote, "sw")];
        let plan = CopyPlan::new(std::slice::from_ref(&remote), &chosen, &tree);
        assert_eq!((plan.groups, plan.devices, plan.in_local), (1, 2, 0));
        let mut with = tree.clone();
        let copied = plan.apply(&mut with, to, true).unwrap();
        assert_eq!((copied.items.len(), copied.connections), (1, 2));
        assert_eq!(
            lines(&with, ids["d"]),
            [
                "Switzerland",
                ".Zurich",
                "..Floor",
                "...Room",
                "....sw",
                "..vm",
                "x-d"
            ]
        );
        let copied = plan.apply(&mut tree, to, false).unwrap();
        assert_eq!((copied.items.len(), copied.connections), (2, 2));
        assert_eq!(lines(&tree, ids["d"]), ["sw", "vm", "x-d"]);

        let item = tree.get(copied.items[0]).unwrap();
        assert_eq!(item.settings, Settings::default());
        let Kind::Connection {
            host, port, origin, ..
        } = &item.kind
        else {
            panic!("not a connection");
        };
        assert_eq!((&**host, *port), ("10.0.0.1", 2222));
        let origin = origin.as_ref().unwrap();
        assert_eq!((&*origin.kind, &*origin.id), ("device", "1"));
        // Settings of groups and of the server are not taken along.
        assert_eq!(
            tree.effective(copied.items[1], |s| &s.logging).value,
            Logging::Off
        );
        // Now they are known to be there.
        let plan = CopyPlan::new(&[remote], &chosen, &tree);
        assert_eq!((plan.devices, plan.in_local), (2, 2));
    }

    #[test]
    fn copies_keep_the_settings_of_the_device() {
        let (mut tree, ids) = local();
        let mut server = server(&["site"]);
        let group = Settings {
            logging: Some(Logging::Raw),
            ..Settings::default()
        };
        let own = Settings {
            jump: Some(Jump::Via(ids["top"])),
            commands: Some(Commands {
                lines: vec!["uptime".into()],
                off: true,
            }),
            ..Settings::default()
        };
        server.set_group("site", "1", "Zurich", group);
        server.set_device("device", "1", "sw", own.clone());
        let to = Place {
            parent: None,
            before: None,
        };
        let copy = |server: &Server, tree: &mut Tree| {
            let remote = remote(server.clone());
            let chosen = [row(&remote, "Zurich")];
            CopyPlan::new(&[remote], &chosen, tree).apply(tree, to, true)
        };
        let copied = copy(&server, &mut tree).unwrap();
        let settings = |name: &str| {
            let all = tree.walk(Some(copied.items[0])).into_iter();
            let mut all = all.filter_map(|(id, _)| tree.get(id));
            all.find(|item| item.name == name).unwrap().settings.clone()
        };
        // Lines that were not confirmed stay off.
        assert_eq!(settings("sw"), own);
        assert_eq!(settings("vm"), Settings::default());
        let folder = tree.get(copied.items[0]).unwrap();
        assert_eq!(folder.settings, Settings::default());
        // It must not connect directly instead.
        server.devices[0].settings.jump = Some(Jump::Via(Id::new_v4()));
        let lost = TreeError::LostInventoryJump("sw".into());
        assert_eq!(copy(&server, &mut tree), Err(lost));
    }

    #[test]
    fn devices_without_an_address_are_left_out() {
        let remote = remote(server(&["site"]));
        let (mut tree, _) = local();
        let before = tree.clone();
        let chosen = [row(&remote, "Nowhere")];
        let plan = CopyPlan::new(std::slice::from_ref(&remote), &chosen, &tree);
        assert_eq!((plan.devices, plan.without_address), (0, 1));
        let end = Place {
            parent: None,
            before: None,
        };
        let copied = plan.apply(&mut tree, end, true).unwrap();
        assert_eq!(copied, Copied::default());
        assert_eq!(tree, before);
    }
}
