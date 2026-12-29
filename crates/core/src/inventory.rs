//! Devices from remote inventories. This part knows no particular system. Each
//! one is a [`Source`], which describes its own levels, filters and kinds of
//! devices. Ropewalk only reads there, and what it reads is untrusted.

mod address;
mod copy;
mod remote;
mod source;
pub(crate) mod view;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::address::DEFAULT_PORT;
use crate::settings::{Highlight, Login, Settings};
use crate::text::{clean, is_plain};
use crate::tree::{Id, TreeError};

pub(crate) use address::parse_address;
pub use address::{is_same_server, is_unencrypted, tidy_address};
pub use copy::{Copied, CopyPlan};
pub use remote::{Content, GroupPath, Remote};
pub use source::{Access, Answer, Catalog, Found, ReadError, Source, SourceError, Sources};
pub use view::{Changes, Device, Group, Groups, Inventory, Node, Summary, View};

pub(crate) const MAX_NAME: usize = 200;
const MAX_CHOICES: usize = 500;
/// So long the settings of a group or device are kept that the server no longer
/// has, in case it returns.
const KEEP_SETTINGS_SECONDS: u64 = 90 * 24 * 60 * 60;

/// How often a server can be read by itself.
pub const SYNC_MINUTES: [u32; 7] = [15, 30, 60, 4 * 60, 8 * 60, 12 * 60, 24 * 60];

/// An object on a server. All texts are those of the source.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectRef {
    pub server: Id,
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
}

impl ObjectRef {
    pub(crate) fn is_valid(&self) -> bool {
        is_key(&self.kind) && is_key(&self.id)
    }
}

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
    /// Read again by itself after so many minutes. One of [`SYNC_MINUTES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_minutes: Option<u32>,
    #[serde(default)]
    pub filters: Filters,
    /// Apply to all of its devices. Like those of the groups and of single
    /// devices, they are only stored here and never sent anywhere.
    #[serde(default, skip_serializing_if = "Settings::is_empty")]
    pub settings: Settings,
    #[serde(default, rename = "group", skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<GroupSettings>,
    #[serde(default, rename = "device", skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceSettings>,
}

/// The settings of a group on a server. They apply wherever it appears.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupSettings {
    pub level: String,
    pub id: String,
    /// As it was called last, to show it while the state is not known.
    pub name: String,
    /// Since when the server no longer has it, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone_since: Option<u64>,
    pub settings: Settings,
}

/// The settings of a single device. They win over those of its groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSettings {
    /// Devices of different kinds can have the same ID.
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    /// As it was called last, to show it while the state is not known.
    pub name: String,
    /// Since when the server no longer has it, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone_since: Option<u64>,
    pub settings: Settings,
}

/// After a complete sync. `now_called` is the name that the server has for it,
/// if it is still there. Returns whether its settings are kept.
fn follow(
    name: &mut String,
    gone_since: &mut Option<u64>,
    now_called: Option<&String>,
    now: u64,
) -> bool {
    if let Some(now_called) = now_called {
        name.clone_from(now_called);
        *gone_since = None;
        return true;
    }
    let since = *gone_since.get_or_insert(now);
    now.saturating_sub(since) < KEEP_SETTINGS_SECONDS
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
    #[error("The time between two syncs must be from 15 minutes to 24 hours.")]
    BadInterval,
    #[error("Two groups have the same ID.")]
    SameGroup,
    #[error("Two devices have the same ID.")]
    SameDevice,
    #[error("{0}")]
    Settings(#[from] TreeError),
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
            sync_minutes: None,
            filters: Filters::default(),
            settings: Settings::default(),
            groups: Vec::new(),
            devices: Vec::new(),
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
        if self
            .sync_minutes
            .is_some_and(|m| !SYNC_MINUTES.contains(&m))
        {
            return Err(ServerError::BadInterval);
        }
        self.settings.check()?;
        let mut seen = HashSet::new();
        for group in &self.groups {
            if !is_key(&group.level) || !is_key(&group.id) {
                return Err(ServerError::BadKey);
            }
            if !is_plain(&group.name) {
                return Err(ServerError::BadName);
            }
            if !seen.insert((&group.level, &group.id)) {
                return Err(ServerError::SameGroup);
            }
            group.settings.check()?;
        }
        let mut seen = HashSet::new();
        for device in &self.devices {
            if !is_key(&device.kind) || !is_key(&device.id) {
                return Err(ServerError::BadKey);
            }
            if !is_plain(&device.name) {
                return Err(ServerError::BadName);
            }
            if !seen.insert((&device.kind, &device.id)) {
                return Err(ServerError::SameDevice);
            }
            device.settings.check()?;
        }
        Ok(())
    }

    /// Whether what was read with these settings is also enough for the others,
    /// so that nothing has to be read again.
    pub fn is_enough_for(&self, other: &Self) -> bool {
        self.source == other.source
            && self.address == other.address
            && self.ca_file == other.ca_file
            // Groups without devices may not have been read.
            && (!self.hide_empty || other.hide_empty)
            && self.filters.is_same_query(&other.filters)
    }

    /// Whether it is time to read it: once after each start, and then as often
    /// as it is set. The times are in seconds since 1970.
    pub fn is_due(&self, last_try: Option<u64>, now: u64) -> bool {
        match (last_try, self.sync_minutes) {
            (None, _) => true,
            (Some(_), None) => false,
            // Also if the clock was set back.
            (Some(last), Some(minutes)) => now < last || now - last >= u64::from(minutes) * 60,
        }
    }

    // Settings

    pub fn group_settings(&self, level: &str, id: &str) -> Option<&Settings> {
        let mut groups = self.groups.iter();
        let group = groups.find(|group| group.level == level && group.id == id)?;
        Some(&group.settings)
    }

    pub fn set_group(&mut self, level: &str, id: &str, name: &str, settings: Settings) {
        self.groups
            .retain(|group| group.level != level || group.id != id);
        if !settings.is_empty() {
            self.groups.push(GroupSettings {
                level: level.to_owned(),
                id: id.to_owned(),
                name: name.to_owned(),
                gone_since: None,
                settings,
            });
        }
    }

    /// After a complete sync: takes over new names, and forgets the settings of
    /// groups that have been gone for a long time.
    pub fn follow_groups(&mut self, groups: &Groups, now: u64) {
        self.groups.retain_mut(|own| {
            let name = groups.get(&own.level, &own.id).map(|group| &group.name);
            follow(&mut own.name, &mut own.gone_since, name, now)
        });
    }

    pub fn device_settings(&self, kind: &str, id: &str) -> Option<&Settings> {
        let mut devices = self.devices.iter();
        let device = devices.find(|device| device.kind == kind && device.id == id)?;
        Some(&device.settings)
    }

    pub fn set_device(&mut self, kind: &str, id: &str, name: &str, settings: Settings) {
        self.devices
            .retain(|device| device.kind != kind || device.id != id);
        if !settings.is_empty() {
            self.devices.push(DeviceSettings {
                kind: kind.to_owned(),
                id: id.to_owned(),
                name: name.to_owned(),
                gone_since: None,
                settings,
            });
        }
    }

    /// The same as [`Self::follow_groups`] for single devices.
    pub fn follow_devices(&mut self, devices: &[Device], now: u64) {
        if self.devices.is_empty() {
            return;
        }
        let names = devices.iter().map(|d| ((&*d.kind, &*d.id), &d.name));
        let names: HashMap<_, _> = names.collect();
        self.devices.retain_mut(|own| {
            let name = names.get(&(&*own.kind, &*own.id)).copied();
            follow(&mut own.name, &mut own.gone_since, name, now)
        });
    }

    /// Itself, its groups and its devices, as far as their own settings match.
    /// In words like "HQ / Zurich".
    pub fn uses(&self, matches: impl Fn(&Settings) -> bool) -> Vec<String> {
        let own = matches(&self.settings).then(|| self.name.clone());
        let groups = self.groups.iter().filter(|group| matches(&group.settings));
        let groups = groups.map(|group| &group.name);
        let devices = self.devices.iter().filter(|d| matches(&d.settings));
        let inside = groups.chain(devices.map(|device| &device.name));
        let inside = inside.map(|name| format!("{} / {name}", self.name));
        own.into_iter().chain(inside).collect()
    }

    /// Its own ones and those of its groups and devices.
    pub(crate) fn all_settings(&self) -> impl Iterator<Item = &Settings> {
        let groups = self.groups.iter().map(|group| &group.settings);
        let devices = self.devices.iter().map(|device| &device.settings);
        std::iter::once(&self.settings).chain(groups).chain(devices)
    }

    fn all_settings_mut(&mut self) -> impl Iterator<Item = &mut Settings> {
        let groups = self.groups.iter_mut().map(|group| &mut group.settings);
        let devices = self.devices.iter_mut().map(|device| &mut device.settings);
        std::iter::once(&mut self.settings)
            .chain(groups)
            .chain(devices)
    }

    /// Whatever uses this credential asks for the login instead.
    pub fn forget_credential(&mut self, credential: Id) {
        for settings in self.all_settings_mut() {
            if settings.uses_credential(credential) {
                settings.login = Some(Login::default());
            }
        }
    }

    /// Whatever uses this highlight set has none from now on.
    pub fn forget_highlight(&mut self, set: Id) {
        for settings in self.all_settings_mut() {
            if settings.uses_highlight(set) {
                settings.highlight = Some(Highlight::None);
            }
        }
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
pub(crate) mod tests {
    pub use super::view::tests::{sample, server};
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

    #[test]
    fn when_to_read_again() {
        let mut server = server(&["site"]);
        assert!(server.is_due(None, 1000));
        assert!(!server.is_due(Some(1000), 1_000_000));
        server.sync_minutes = Some(15);
        assert!(!server.is_due(Some(1000), 1000 + 899));
        assert!(server.is_due(Some(1000), 1000 + 900));
        assert!(server.is_due(Some(1000), 10));
        server.name = "HQ".into();
        server.address = "https://n.example".into();
        assert_eq!(server.check(), Ok(()));
        server.sync_minutes = Some(1);
        assert_eq!(server.check(), Err(ServerError::BadInterval));
    }

    #[test]
    fn what_needs_another_read() {
        let read = server(&["site"]);
        let mut now = read.clone();
        now.levels.clear();
        now.name = "Other".into();
        now.settings.login = Some(Login::default());
        assert!(read.is_enough_for(&now));
        now.hide_empty = false;
        assert!(!read.is_enough_for(&now));
        // But not the other way round
        assert!(now.is_enough_for(&read));
        now = read.clone();
        now.filters.chosen.clear();
        assert!(!read.is_enough_for(&now));
    }

    #[test]
    fn deleted_things_are_no_longer_used() {
        let (id, other) = (Id::new_v4(), Id::new_v4());
        let settings = Settings {
            login: Some(Login::Credential { id }),
            highlight: Some(Highlight::Set(id)),
            ..Settings::default()
        };
        let mut server = server(&["site"]);
        server.name = "HQ".into();
        server.settings = settings.clone();
        server.set_group("site", "1", "Zurich", settings.clone());
        server.set_device("device", "1", "sw", settings);
        assert!(server.uses(|s| s.uses_credential(other)).is_empty());
        let all = ["HQ", "HQ / Zurich", "HQ / sw"];
        assert_eq!(server.uses(|s| s.uses_credential(id)), all);
        assert_eq!(server.uses(|s| s.uses_highlight(id)), all);
        server.forget_credential(id);
        server.forget_highlight(id);
        assert!(server.uses(|s| s.uses_credential(id)).is_empty());
        assert_eq!(server.settings.login, Some(Login::default()));
        assert_eq!(server.groups[0].settings.highlight, Some(Highlight::None));
        assert_eq!(server.devices[0].settings.login, Some(Login::default()));
        assert_eq!(server.devices[0].settings.highlight, Some(Highlight::None));
    }

    #[test]
    fn settings_of_devices_are_checked() {
        let settings = Settings {
            login: Some(Login::default()),
            ..Settings::default()
        };
        let mut server = server(&["site"]);
        server.name = "HQ".into();
        server.address = "https://n.example".into();
        server.set_device("device", "1", "sw", settings.clone());
        // Another kind with the same ID is another device.
        server.set_device("vm", "1", "vm", settings);
        assert_eq!(server.check(), Ok(()));
        let mut twice = server.clone();
        twice.devices.push(twice.devices[0].clone());
        assert_eq!(twice.check(), Err(ServerError::SameDevice));
        let mut bad = server.clone();
        bad.devices[0].name = "a\nb".into();
        assert_eq!(bad.check(), Err(ServerError::BadName));
        bad = server.clone();
        bad.devices[0].id.clear();
        assert_eq!(bad.check(), Err(ServerError::BadKey));
        bad = server.clone();
        bad.devices[1].settings.commands = Some(vec!["a\nb".to_owned()].into());
        assert!(matches!(bad.check(), Err(ServerError::Settings(_))));
    }
}
