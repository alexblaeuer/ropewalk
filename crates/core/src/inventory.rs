//! Devices from remote inventories. This part knows no particular system. Each
//! one is a [`Source`], which describes its own levels, filters and kinds of
//! devices. Ropewalk only reads there, and what it reads is untrusted.

mod address;
mod source;
mod view;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::address::DEFAULT_PORT;
use crate::text::{clean, is_plain};
use crate::tree::Id;

pub(crate) use address::parse_address;
pub use address::{is_same_server, is_unencrypted, tidy_address};
pub use source::{Access, Answer, Catalog, Found, ReadError, Source, SourceError, Sources};
pub use view::{Device, Group, Groups, Inventory, Node, Summary, View};

pub(crate) const MAX_NAME: usize = 200;
const MAX_CHOICES: usize = 500;

/// A kind of device, for example virtual machines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kind {
    pub key: String,
    /// "virtual machine"
    pub one: String,
    /// "virtual machines"
    pub many: String,
}

/// A level that the tree can have, for example sites.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Level {
    pub key: String,
    pub name: String,
    /// Whether its groups are shown inside each other.
    pub nested: bool,
    /// The levels whose value is known from the group alone, without a device:
    /// a site is in a region.
    pub within: Vec<String>,
    /// One of them that is needed to tell its groups apart.
    pub named_in: Option<String>,
}

/// What the devices can be limited by.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Filter {
    pub key: String,
    pub name: String,
    /// The level it is about. Otherwise it is about [`Device::labels`].
    pub level: Option<String>,
    /// Kinds that do not have this, so they are not limited by it.
    pub not_for: Vec<String>,
    /// The choices, if they are always the same.
    pub fixed: Vec<Choice>,
}

/// What a server has to offer. It can differ between servers of the same
/// source, if that one lets its users define what there is.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Shape {
    pub kinds: Vec<Kind>,
    /// From the outside to the inside of the tree.
    pub levels: Vec<Level>,
    pub filters: Vec<Filter>,
}

impl Shape {
    pub fn filter(&self, key: &str) -> Option<&Filter> {
        self.filters.iter().find(|filter| filter.key == key)
    }

    /// Whether everything that is set for the server exists. A filter that is
    /// not understood must not be ignored.
    pub fn check(&self, server: &Server) -> Result<(), ServerError> {
        let has_level = |key: &String| self.levels.iter().any(|level| level.key == *key);
        let has_kind = |key: &String| self.kinds.iter().any(|kind| kind.key == *key);
        let filters = &server.filters;
        let unknown = filters.chosen.keys().find(|key| self.filter(key).is_none());
        let unknown = unknown
            .or_else(|| server.levels.iter().find(|key| !has_level(key)))
            .or_else(|| filters.kinds.iter().find(|key| !has_kind(key)));
        match unknown {
            Some(key) => Err(ServerError::Unknown(key.clone())),
            None => Ok(()),
        }
    }
}

/// A chosen value. Only the ID counts. The name is there to show it while the
/// server cannot be reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

impl Choice {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }
}

/// Several values in one filter mean "any of these", an empty one means
/// "all". Different filters must all match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filters {
    /// Empty means all.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub kinds: BTreeSet<String>,
    pub only_with_address: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub chosen: BTreeMap<String, Vec<Choice>>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            kinds: BTreeSet::new(),
            only_with_address: true,
            chosen: BTreeMap::new(),
        }
    }
}

impl Filters {
    pub fn has_kind(&self, key: &str) -> bool {
        self.kinds.is_empty() || self.kinds.contains(key)
    }

    /// Whether both give the same devices.
    pub fn is_same_query(&self, other: &Self) -> bool {
        fn ids(filters: &Filters) -> BTreeSet<(&str, &str)> {
            let all = filters.chosen.iter();
            all.flat_map(|(key, choices)| choices.iter().map(|c| (&**key, &*c.id)))
                .collect()
        }
        self.kinds == other.kinds
            && self.only_with_address == other.only_with_address
            && ids(self) == ids(other)
    }
}

/// A server that devices are read from. Its token is in the vault, under the
/// same ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub id: Id,
    /// The key of its [`Source`].
    pub source: String,
    pub name: String,
    pub address: String,
    /// An own certificate authority, in addition to those of the system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<String>,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Connect to the name of a device instead of its primary IP address.
    #[serde(default)]
    pub connect_by_name: bool,
    #[serde(default)]
    pub levels: BTreeSet<String>,
    #[serde(default = "yes")]
    pub hide_empty: bool,
    #[serde(default)]
    pub filters: Filters,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn yes() -> bool {
    true
}

/// The texts are shown to the user as they are.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ServerError {
    #[error("Enter a name.")]
    NoName,
    #[error("The name is too long or contains characters that are not allowed.")]
    BadName,
    #[error("Enter the address of the server, for example https://inventory.example.net.")]
    NoAddress,
    #[error(
        "The address must start with https:// or http:// and must not contain a user name, a \
         question mark or a #."
    )]
    BadAddress,
    #[error("Enter the full path of the certificate file.")]
    BadCaFile,
    #[error("The port must be a number from 1 to 65535.")]
    BadPort,
    #[error("Too many values are chosen in one filter.")]
    ManyChoices,
    #[error("A filter or level contains characters that are not allowed.")]
    BadKey,
    #[error("This server has no filter, level or kind of device called “{0}”.")]
    Unknown(String),
    #[error("There is already a server with this name.")]
    SameName,
    #[error("Two servers have the same ID.")]
    SameId,
    #[error("Enter the API token.")]
    NoToken,
    #[error("The API token contains characters that are not allowed.")]
    BadToken,
}

fn is_key(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_NAME && is_plain(text)
}

impl Server {
    pub fn empty(source: &str) -> Self {
        Self {
            id: Id::new_v4(),
            source: source.to_owned(),
            name: String::new(),
            address: String::new(),
            ca_file: None,
            port: DEFAULT_PORT,
            connect_by_name: false,
            levels: BTreeSet::new(),
            hide_empty: true,
            filters: Filters::default(),
        }
    }

    /// Whether it can be saved. This does not need its source, so that a server
    /// of an unknown one does not make the others unusable.
    pub fn check(&self) -> Result<(), ServerError> {
        if self.name.trim().is_empty() {
            return Err(ServerError::NoName);
        }
        if self.name.chars().count() > MAX_NAME || !is_plain(&self.name) {
            return Err(ServerError::BadName);
        }
        parse_address(&self.address)?;
        if let Some(path) = &self.ca_file
            && (!path.starts_with('/') || path.len() > 4096 || !is_plain(path))
        {
            return Err(ServerError::BadCaFile);
        }
        if self.port == 0 {
            return Err(ServerError::BadPort);
        }
        let filters = &self.filters;
        if filters.chosen.values().any(|c| c.len() > MAX_CHOICES) {
            return Err(ServerError::ManyChoices);
        }
        let choices = || filters.chosen.values().flatten();
        let mut keys = [&self.source]
            .into_iter()
            .chain(&self.levels)
            .chain(&filters.kinds)
            .chain(filters.chosen.keys())
            .chain(choices().map(|choice| &choice.id));
        if !keys.all(|key| is_key(key)) {
            return Err(ServerError::BadKey);
        }
        if !choices().all(|choice| is_plain(&choice.name)) {
            return Err(ServerError::BadName);
        }
        Ok(())
    }
}

/// Checks each server, and that they can be told apart.
pub fn check_all(servers: &[Server]) -> Result<(), ServerError> {
    let (mut ids, mut names) = (HashSet::new(), HashSet::new());
    for server in servers {
        server.check()?;
        if !ids.insert(server.id) {
            return Err(ServerError::SameId);
        }
        if !names.insert(server.name.to_lowercase()) {
            return Err(ServerError::SameName);
        }
    }
    Ok(())
}

/// Whether it can be sent in a header.
pub fn check_token(token: &SecretString) -> Result<(), ServerError> {
    let token = token.expose_secret();
    if token.is_empty() {
        return Err(ServerError::NoToken);
    }
    if token.len() > 1000 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(ServerError::BadToken);
    }
    Ok(())
}

/// For texts from a server that become part of one line.
pub(crate) fn clean_line(text: &str, max_chars: usize) -> String {
    let text = text.replace(['\n', '\r', '\t'], " ");
    clean(text.trim(), max_chars).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_checked() {
        let mut server = Server::empty("any");
        assert_eq!(server.check(), Err(ServerError::NoName));
        server.name = "HQ".into();
        assert_eq!(server.check(), Err(ServerError::NoAddress));
        server.address = "https://n.example".into();
        assert_eq!(server.check(), Ok(()));
        let mut other = server.clone();
        assert_eq!(
            check_all(&[server.clone(), other.clone()]),
            Err(ServerError::SameId)
        );
        other.id = Id::new_v4();
        other.name = "hq".into();
        assert_eq!(
            check_all(&[server.clone(), other]),
            Err(ServerError::SameName)
        );
        server.levels = ["a\nb".into()].into();
        assert_eq!(server.check(), Err(ServerError::BadKey));
        server.levels.clear();
        server.ca_file = Some("ca.pem".into());
        assert_eq!(server.check(), Err(ServerError::BadCaFile));
    }

    #[test]
    fn unknown_filters_are_not_ignored() {
        let shape = Shape {
            filters: vec![Filter {
                key: "site".into(),
                ..Filter::default()
            }],
            ..Shape::default()
        };
        let mut server = Server::empty("any");
        server.filters.chosen.insert("site".into(), vec![]);
        assert_eq!(shape.check(&server), Ok(()));
        server.filters.chosen.insert("sites".into(), vec![]);
        let unknown = ServerError::Unknown("sites".into());
        assert_eq!(shape.check(&server), Err(unknown));
    }
}
