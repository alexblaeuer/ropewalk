//! What the tree shows: open folders, or the result of a search.

use std::collections::{HashMap, HashSet};

use crate::settings::Label;
use crate::tree::{Id, Kind, Tree};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: Id,
    pub name: String,
    pub depth: u32,
    /// As it applies, also from a folder above.
    pub label: Label,
    /// `None` for a connection.
    pub folder: Option<FolderRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderRow {
    pub open: bool,
    /// Connections at any depth below.
    pub connections: usize,
}

/// The rows to show. A search looks at names and hosts, keeps the folders
/// around each match, and shows everything inside a folder that matches.
pub fn rows(tree: &Tree, open: &HashSet<Id>, search: &str) -> Vec<Row> {
    let all = tree.walk(None);
    let mut counts: HashMap<Id, usize> = HashMap::new();
    // Backwards, each folder comes after everything inside it.
    for (id, _) in all.iter().rev() {
        let Some(item) = tree.get(*id) else { continue };
        let own = if item.is_folder() {
            counts.get(id).copied().unwrap_or_default()
        } else {
            1
        };
        if let Some(parent) = item.parent {
            *counts.entry(parent).or_default() += own;
        }
    }

    let search = search.trim().to_lowercase();
    let found = (!search.is_empty()).then(|| matches(tree, &all, &search));
    let mut rows = Vec::new();
    // Depth of a closed folder whose content is being skipped.
    let mut closed: Option<u32> = None;
    for (id, depth) in all {
        if closed.is_some_and(|closed| depth > closed) {
            continue;
        }
        closed = None;
        if found.as_ref().is_some_and(|found| !found.contains(&id)) {
            continue;
        }
        let Some(item) = tree.get(id) else { continue };
        let folder = item.is_folder().then(|| FolderRow {
            open: found.is_some() || open.contains(&id),
            connections: counts.get(&id).copied().unwrap_or_default(),
        });
        if folder.is_some_and(|folder| !folder.open) {
            closed = Some(depth);
        }
        rows.push(Row {
            id,
            name: item.name.clone(),
            depth,
            label: tree.effective(id, |s| &s.label).value,
            folder,
        });
    }
    rows
}

fn matches(tree: &Tree, all: &[(Id, u32)], search: &str) -> HashSet<Id> {
    let contains = |text: &str| text.to_lowercase().contains(search);
    let mut found = HashSet::new();
    // Folders that match themselves. They come before their content.
    let mut whole = HashSet::new();
    for (id, _) in all {
        let Some(item) = tree.get(*id) else { continue };
        let itself = contains(&item.name)
            || matches!(&item.kind, Kind::Connection { host, .. } if contains(host));
        if itself || item.parent.is_some_and(|parent| whole.contains(&parent)) {
            if item.is_folder() {
                whole.insert(*id);
            }
            found.insert(*id);
            // Stops where another match has been already.
            for above in tree.folders_above(*id) {
                if !found.insert(above) {
                    break;
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::tests::{connection, sample};

    fn shown(tree: &Tree, open: &HashSet<Id>, search: &str) -> String {
        let rows = rows(tree, open, search);
        let line = |row: &Row| format!("{}{}", ".".repeat(row.depth as usize), row.name);
        rows.iter().map(line).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn shows_open_folders_only() {
        let (tree, ids) = sample();
        let mut open = HashSet::new();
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
        let rows = rows(&tree, &HashSet::new(), "");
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
        let open = HashSet::new();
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
        let open = HashSet::new();
        assert_eq!(
            shown(&tree, &open, "zurich"),
            "a .b ..Zurich ...x-c ...d ....x-d"
        );
    }
}
