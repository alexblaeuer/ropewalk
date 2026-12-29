//! What the tree shows: open folders, or the result of a search.

use std::collections::{BTreeSet, HashSet};

use crate::inventory::{Content, GroupPath, ObjectRef, Remote};
use crate::settings::{Field, Label, Settings};
use crate::tree::{Id, Kind, Tree};

/// What a row of the tree stands for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RowId {
    /// The heading of an inventory server, or of the local tree for `None`.
    Section(Option<Id>),
    /// A folder or connection of the local tree.
    Local(Id),
    Group(GroupPath),
    Device(ObjectRef),
}

impl RowId {
    /// For an item on a server.
    pub fn of(remote: &Remote, at: usize) -> Self {
        match remote.device_ref(at) {
            Some(device) => Self::Device(device),
            None => Self::Group(remote.group_path(at)),
        }
    }

    /// The place of a group or device on this server.
    pub fn find_in(&self, remote: &Remote) -> Option<usize> {
        match self {
            Self::Section(_) | Self::Local(_) => None,
            Self::Group(path) => remote.find_group(path),
            Self::Device(device) => remote.find_device(device),
        }
    }

    pub fn local(&self) -> Option<Id> {
        match self {
            Self::Local(id) => Some(*id),
            _ => None,
        }
    }

    /// The server that it is on, or that it is itself.
    pub fn server(&self) -> Option<Id> {
        match self {
            Self::Section(server) => *server,
            Self::Local(_) => None,
            Self::Group(path) => Some(path.server),
            Self::Device(device) => Some(device.server),
        }
    }
}

/// Something that a session can be opened to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConnectionId {
    Local(Id),
    Device(ObjectRef),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: RowId,
    pub name: String,
    pub depth: u32,
    /// As it applies, also from a folder above.
    pub label: Label,
    /// What is set on the entry itself.
    pub own: Vec<Field>,
    /// `None` for a connection.
    pub folder: Option<FolderRow>,
    /// A device that has a copy in the local tree.
    pub in_local: bool,
    /// `false` for a device that cannot be connected to.
    pub has_address: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderRow {
    pub open: bool,
    /// Connections at any depth below.
    pub connections: usize,
}

/// One item of a tree, which comes before everything inside it.
struct Line {
    depth: u32,
    is_folder: bool,
    /// Whether the search finds the item itself.
    matches: bool,
}

/// The places of the lines to show, with what is known of a folder. A search
/// keeps the folders around each match, and shows everything inside a folder
/// that matches.
fn shown(
    lines: &[Line],
    searching: bool,
    is_open: impl Fn(usize) -> bool,
) -> Vec<(usize, Option<FolderRow>)> {
    let mut parents = Vec::with_capacity(lines.len());
    let mut around: Vec<usize> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        around.truncate(line.depth as usize);
        parents.push(around.last().copied());
        around.push(at);
    }
    // Folders that match themselves show all of their content.
    let mut found: Vec<bool> = Vec::with_capacity(lines.len());
    for (at, line) in lines.iter().enumerate() {
        found.push(!searching || line.matches || parents[at].is_some_and(|p| found[p]));
    }
    let mut counts = vec![0; lines.len()];
    // Backward, each folder comes after everything inside it.
    for (at, line) in lines.iter().enumerate().rev() {
        if !line.is_folder {
            counts[at] = 1;
        }
        if let Some(parent) = parents[at] {
            counts[parent] += counts[at];
            found[parent] |= found[at];
        }
    }
    let mut rows = Vec::new();
    // Depth of a closed folder whose content is being skipped.
    let mut closed: Option<u32> = None;
    for (at, line) in lines.iter().enumerate() {
        if closed.is_some_and(|closed| line.depth > closed) {
            continue;
        }
        closed = None;
        if !found[at] {
            continue;
        }
        let folder = line.is_folder.then(|| FolderRow {
            open: searching || is_open(at),
            connections: counts[at],
        });
        if folder.is_some_and(|folder| !folder.open) {
            closed = Some(line.depth);
        }
        rows.push((at, folder));
    }
    rows
}

/// The rows of the local tree. A search looks at names and hosts.
pub fn rows(tree: &Tree, open: &BTreeSet<Id>, search: &str) -> Vec<Row> {
    let search = search.trim().to_lowercase();
    let contains = |text: &str| text.to_lowercase().contains(&search);
    let (mut items, mut lines) = (Vec::new(), Vec::new());
    for (id, depth) in tree.walk(None) {
        let Some(item) = tree.get(id) else { continue };
        items.push((id, item));
        lines.push(Line {
            depth,
            is_folder: item.is_folder(),
            matches: !search.is_empty()
                && (contains(&item.name)
                    || matches!(&item.kind, Kind::Connection { host, .. } if contains(host))),
        });
    }
    let rows = shown(&lines, !search.is_empty(), |at| open.contains(&items[at].0));
    let row = |(at, folder): (usize, Option<FolderRow>)| {
        let (id, item) = items[at];
        Row {
            id: RowId::Local(id),
            name: item.name.clone(),
            depth: lines[at].depth,
            label: tree.effective(id, |s| &s.label).value,
            own: item.settings.own_fields(),
            folder,
            in_local: false,
            has_address: true,
        }
    };
    rows.into_iter().map(row).collect()
}

/// The rows of an inventory server. `origins` are the devices that have a copy
/// in the local tree.
pub fn remote_rows(
    remote: &Remote,
    open: &BTreeSet<GroupPath>,
    origins: &HashSet<&ObjectRef>,
    search: &str,
) -> Vec<Row> {
    let search = search.trim().to_lowercase();
    let contains = |text: &str| text.to_lowercase().contains(&search);
    let matches = |at: usize| {
        contains(&remote.name(at)) || remote.host(at).is_some_and(|host| contains(&host))
    };
    let items = remote.items().iter().enumerate();
    let lines = items.map(|(at, item)| Line {
        depth: item.depth,
        is_folder: matches!(item.content, Content::Group { .. }),
        matches: !search.is_empty() && matches(at),
    });
    let lines: Vec<_> = lines.collect();
    let rows = shown(&lines, !search.is_empty(), |at| {
        open.contains(&remote.group_path(at))
    });
    let row = |(at, folder): (usize, Option<FolderRow>)| {
        let id = RowId::of(remote, at);
        Row {
            in_local: matches!(&id, RowId::Device(device) if origins.contains(device)),
            id,
            name: remote.name(at),
            depth: lines[at].depth,
            label: remote.effective(Some(at), |s| &s.label).value,
            own: remote
                .own_settings(at)
                .map(Settings::own_fields)
                .unwrap_or_default(),
            has_address: folder.is_some() || remote.host(at).is_some(),
            folder,
        }
    };
    rows.into_iter().map(row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Server;
    use crate::tree::tests::{connection, sample};

    fn shown(tree: &Tree, open: &BTreeSet<Id>, search: &str) -> String {
        let rows = rows(tree, open, search);
        let line = |row: &Row| format!("{}{}", ".".repeat(row.depth as usize), row.name);
        rows.iter().map(line).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn shows_open_folders_only() {
        let (tree, ids) = sample();
        let mut open = BTreeSet::new();
        assert_eq!(shown(&tree, &open, ""), "a top");
        // Open inside a closed one: still hidden
        open.insert(ids["b"]);
        assert_eq!(shown(&tree, &open, ""), "a top");
        open.insert(ids["a"]);
        assert_eq!(shown(&tree, &open, ""), "a .x-a .b ..x-b ..c top");
    }

    #[test]
    fn counts_connections_at_any_depth() {
        let (tree, _) = sample();
        let rows = rows(&tree, &BTreeSet::new(), "");
        assert_eq!(rows[0].folder.unwrap().connections, 4);
        assert_eq!(rows[1].folder, None);
    }

    #[test]
    fn search_keeps_the_folders_around_a_match() {
        let (mut tree, ids) = sample();
        let mut other = connection("other", Some(ids["c"]));
        if let Kind::Connection { host, .. } = &mut other.kind {
            *host = "10.1.2.3".into();
        }
        tree.add(other).unwrap();
        let open = BTreeSet::new();
        assert_eq!(shown(&tree, &open, " X-C "), "a .b ..c ...x-c");
        assert_eq!(shown(&tree, &open, "10.1.2"), "a .b ..c ...other");
        assert_eq!(shown(&tree, &open, "nothing"), "");
    }

    #[test]
    fn search_shows_the_content_of_a_folder() {
        let (mut tree, ids) = sample();
        let mut item = tree.get(ids["c"]).unwrap().clone();
        item.name = "Zurich".into();
        tree.edit(ids["c"], item).unwrap();
        let open = BTreeSet::new();
        assert_eq!(
            shown(&tree, &open, "zurich"),
            "a .b ..Zurich ...x-c ...d ....x-d"
        );
    }

    #[test]
    fn rows_of_a_server() {
        use crate::inventory::tests::sample as state;
        let remote = |server: Server| Remote::new(server, Some(state().into()));
        let server = crate::inventory::tests::server(&["region", "site"]);
        let first = remote(server.clone());
        let line = |row: &Row| format!("{}{}", ".".repeat(row.depth as usize), row.name);
        let shown = |remote: &Remote, open: &BTreeSet<GroupPath>, search: &str| {
            let rows = remote_rows(remote, open, &HashSet::new(), search);
            rows.iter().map(line).collect::<Vec<_>>().join(" ")
        };
        let mut open = BTreeSet::new();
        assert_eq!(shown(&first, &open, ""), "Europe Nowhere");
        let RowId::Group(europe) = RowId::of(&first, 0) else {
            panic!("not a group");
        };
        open.insert(europe);
        assert_eq!(shown(&first, &open, ""), "Europe .Switzerland Nowhere");
        assert_eq!(shown(&first, &open, "LOST"), "Nowhere .lost");
        assert_eq!(
            shown(&first, &open, "zurich"),
            "Europe .Switzerland ..Zurich ...sw ...vm"
        );
        // A second server with the same IDs has nothing open, and nothing of it
        // is taken for a copy of the first one.
        let second = remote(Server {
            id: Id::new_v4(),
            ..server
        });
        assert_eq!(shown(&second, &open, ""), "Europe Nowhere");
        let device = first.device_ref(first.devices(&[0])[0]).unwrap();
        let origins = HashSet::from([&device]);
        let marked = |remote: &Remote| {
            let rows = remote_rows(remote, &BTreeSet::new(), &origins, "10.0.0.1");
            rows.iter().filter(|row| row.in_local).count()
        };
        assert_eq!((marked(&first), marked(&second)), (1, 0));
    }
}
