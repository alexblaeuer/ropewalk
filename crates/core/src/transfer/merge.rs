//! Comparing an import with what is there, and putting both together.
//! Nothing is written here.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use super::{Contents, Package, TransferError};
use crate::highlight::{HighlightSet, compile_sets};
use crate::inventory::{self, ObjectRef, Server, is_same_server};
use crate::settings::{Field, Highlight, Jump, Login, Settings};
use crate::template::{self, Template};
use crate::tree::{Id, Item, Kind, Tree, TreeError};
use crate::vault::{Credential, Secret, Secrets, VaultError, is_same_credential, is_same_secret};

/// Room for " (imported 1234)" in every kind of name.
const MAX_NAME: usize = 80;

/// What Ropewalk contains now.
#[derive(Debug, Clone, Default)]
pub struct Current {
    /// With all kinds.
    pub package: Package,
    /// `None` while the vault is locked.
    pub secrets: Option<Secrets>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Vault,
    Log,
    Terminal,
    Appearance,
}

/// Something that can be decided on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A folder or connection.
    Item(Id),
    Template(Id),
    Set(Id),
    Server(Id),
    Credential(Id),
    /// Of a server that is otherwise the same.
    Token(Id),
    Setting(Part),
}

impl Key {
    /// There is one token for each server, and each setting exists once.
    pub fn can_keep_both(self) -> bool {
        !matches!(self, Self::Token(_) | Self::Setting(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    New,
    Same,
    Conflict,
}

/// What is different in a conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    What(&'static str),
    Setting(Field),
    Value {
        what: &'static str,
        mine: String,
        imported: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub key: Key,
    pub name: String,
    pub is_folder: bool,
    pub state: State,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    #[default]
    Mine,
    Imported,
    /// The imported one becomes a new entry.
    Both,
}

#[derive(Debug, Clone, Default)]
pub struct Decisions {
    /// For conflicts that are not decided on their own.
    pub all: Choice,
    pub each: HashMap<Key, Choice>,
    /// Ignores the others: every kind in the file replaces what is there.
    pub replace: bool,
}

impl Decisions {
    pub fn of(&self, key: Key) -> Choice {
        let choice = self.each.get(&key).copied().unwrap_or(self.all);
        if choice == Choice::Both && !key.can_keep_both() {
            return Choice::Mine;
        }
        choice
    }
}

/// Where commands after login are set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandsPlace {
    Item(Id),
    Template(Id),
    Server(Id),
    Group {
        server: Id,
        level: String,
        id: String,
    },
    Device(ObjectRef),
}

/// Imported commands that are switched off until they are confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandsAt {
    pub place: CommandsPlace,
    pub name: String,
    pub lines: Vec<String>,
}

/// The result, ready to be written. `None` means that nothing changes there.
#[derive(Debug, Clone, Default)]
pub struct Merged {
    pub package: Package,
    pub secrets: Option<Secrets>,
    pub commands: Vec<CommandsAt>,
}

impl Merged {
    pub fn is_empty(&self) -> bool {
        self.package.is_empty() && self.secrets.is_none()
    }

    /// After the user has confirmed these commands.
    pub fn switch_on(&mut self, places: &[CommandsPlace]) {
        for place in places {
            let settings = match place {
                CommandsPlace::Item(id) => {
                    let tree = self.package.tree.as_mut();
                    tree.and_then(|tree| tree.settings_mut(*id))
                }
                CommandsPlace::Template(id) => {
                    let mut templates = self.package.templates.iter_mut().flatten();
                    templates.find(|t| t.id == *id).map(|t| &mut t.settings)
                }
                CommandsPlace::Server(id) => {
                    let mut servers = self.package.servers.iter_mut().flatten();
                    servers.find(|s| s.id == *id).map(|s| &mut s.settings)
                }
                CommandsPlace::Group { server, level, id } => {
                    let mut servers = self.package.servers.iter_mut().flatten();
                    let server = servers.find(|s| s.id == *server);
                    server.and_then(|server| {
                        let mut groups = server.groups.iter_mut();
                        let group = groups.find(|g| g.level == *level && g.id == *id);
                        group.map(|group| &mut group.settings)
                    })
                }
                CommandsPlace::Device(device) => {
                    let mut servers = self.package.servers.iter_mut().flatten();
                    let server = servers.find(|s| s.id == device.server);
                    server.and_then(|server| {
                        let mut devices = server.devices.iter_mut();
                        let own = devices.find(|d| d.kind == device.kind && d.id == device.id);
                        own.map(|own| &mut own.settings)
                    })
                }
            };
            if let Some(commands) = settings.and_then(|settings| settings.commands.as_mut()) {
                commands.off = false;
            }
        }
    }
}

// Comparing

/// Whether commands were confirmed is not a difference.
fn plain(settings: &Settings) -> Settings {
    let mut settings = settings.clone();
    if let Some(commands) = &mut settings.commands {
        commands.off = false;
    }
    settings
}

fn compare_settings(mine: &Settings, imported: &Settings, changes: &mut Vec<Change>) {
    let (mut mine, imported) = (plain(mine), plain(imported));
    for field in Field::ALL {
        if field.copy(&imported, &mut mine) {
            changes.push(Change::Setting(field));
        }
    }
}

fn value(what: &'static str, mine: &str, imported: &str, changes: &mut Vec<Change>) {
    if mine != imported {
        changes.push(Change::Value {
            what,
            mine: mine.to_owned(),
            imported: imported.to_owned(),
        });
    }
}

fn what(what: &'static str, differs: bool, changes: &mut Vec<Change>) {
    if differs {
        changes.push(Change::What(what));
    }
}

fn compare_items(mine: &Item, imported: &Item) -> Vec<Change> {
    let mut changes = Vec::new();
    value("name", &mine.name, &imported.name, &mut changes);
    what("folder", mine.parent != imported.parent, &mut changes);
    match (&mine.kind, &imported.kind) {
        (Kind::Folder, Kind::Folder) => {}
        (
            Kind::Connection {
                host,
                port,
                notes,
                origin,
            },
            Kind::Connection {
                host: new_host,
                port: new_port,
                notes: new_notes,
                origin: new_origin,
            },
        ) => {
            value("host", host, new_host, &mut changes);
            value(
                "port",
                &port.to_string(),
                &new_port.to_string(),
                &mut changes,
            );
            what("notes", notes != new_notes, &mut changes);
            what("origin", origin != new_origin, &mut changes);
        }
        _ => changes.push(Change::What("kind of entry")),
    }
    compare_settings(&mine.settings, &imported.settings, &mut changes);
    changes
}

fn compare_templates(mine: &Template, imported: &Template) -> Vec<Change> {
    let mut changes = Vec::new();
    value("name", &mine.name, &imported.name, &mut changes);
    let ports = (mine.port.to_string(), imported.port.to_string());
    value("port", &ports.0, &ports.1, &mut changes);
    what("notes", mine.notes != imported.notes, &mut changes);
    compare_settings(&mine.settings, &imported.settings, &mut changes);
    changes
}

fn compare_sets(mine: &HighlightSet, imported: &HighlightSet) -> Vec<Change> {
    let mut changes = Vec::new();
    value("name", &mine.name, &imported.name, &mut changes);
    what("rules", mine.rules != imported.rules, &mut changes);
    changes
}

fn compare_servers(mine: &Server, imported: &Server) -> Vec<Change> {
    let mut changes = Vec::new();
    value("name", &mine.name, &imported.name, &mut changes);
    value("address", &mine.address, &imported.address, &mut changes);
    what("source", mine.source != imported.source, &mut changes);
    let is_other_file = mine.ca_file != imported.ca_file;
    what("certificate file", is_other_file, &mut changes);
    let is_other_query = !mine.filters.is_same_query(&imported.filters);
    what("filters", is_other_query, &mut changes);
    what("tree levels", mine.levels != imported.levels, &mut changes);
    let options = |s: &Server| (s.port, s.connect_by_name, s.hide_empty, s.sync_minutes);
    what("options", options(mine) != options(imported), &mut changes);
    compare_settings(&mine.settings, &imported.settings, &mut changes);
    // Names of groups and devices, and since when one is gone, follow the server.
    let groups = |server: &Server| -> HashMap<_, _> {
        let groups = server.groups.iter();
        groups
            .map(|g| ((g.level.clone(), g.id.clone()), plain(&g.settings)))
            .collect()
    };
    let is_other = groups(mine) != groups(imported);
    what("settings of groups", is_other, &mut changes);
    let devices = |server: &Server| -> HashMap<_, _> {
        let devices = server.devices.iter();
        devices
            .map(|d| ((d.kind.clone(), d.id.clone()), plain(&d.settings)))
            .collect()
    };
    let is_other = devices(mine) != devices(imported);
    what("settings of devices", is_other, &mut changes);
    changes
}

fn compare_credentials(mine: &Credential, imported: &Credential) -> Vec<Change> {
    let mut changes = Vec::new();
    value("name", &mine.name, &imported.name, &mut changes);
    value("user name", &mine.user, &imported.user, &mut changes);
    if !is_same_secret(&mine.secret, &imported.secret) {
        let is_key = |c: &Credential| matches!(c.secret, Secret::KeyFile { .. });
        changes.push(Change::What(match (is_key(mine), is_key(imported)) {
            (true, true) => "key file or passphrase",
            (false, false) => "password",
            _ => "password or key",
        }));
    }
    changes
}

fn entry(key: Key, name: String, changes: Option<Vec<Change>>) -> Entry {
    Entry {
        key,
        name,
        is_folder: false,
        state: match &changes {
            None => State::New,
            Some(changes) if changes.is_empty() => State::Same,
            Some(_) => State::Conflict,
        },
        changes: changes.unwrap_or_default(),
    }
}

fn compare(contents: &Contents, current: &Current) -> Vec<Entry> {
    let (new, old) = (&contents.package, &current.package);
    let mut entries = Vec::new();
    if let Some(tree) = &new.tree {
        for (id, _) in tree.walk(None) {
            let Some(item) = tree.get(id) else { continue };
            let mine = old.tree.as_ref().and_then(|tree| tree.get(id));
            let mut path = tree.path(id);
            path.push(&item.name);
            let changes = mine.map(|mine| compare_items(mine, item));
            entries.push(Entry {
                is_folder: item.is_folder(),
                ..entry(Key::Item(id), path.join(" / "), changes)
            });
        }
    }
    for template in new.templates.iter().flatten() {
        let mut mine = old.templates.iter().flatten();
        let mine = mine.find(|mine| mine.id == template.id);
        let changes = mine.map(|mine| compare_templates(mine, template));
        let key = Key::Template(template.id);
        entries.push(entry(key, template.name.clone(), changes));
    }
    for set in new.sets.iter().flatten() {
        let mine = old.sets.iter().flatten().find(|mine| mine.id == set.id);
        let changes = mine.map(|mine| compare_sets(mine, set));
        entries.push(entry(Key::Set(set.id), set.name.clone(), changes));
    }
    let none = Secrets::default();
    let secrets = current.secrets.as_ref().unwrap_or(&none);
    for (id, credential) in &contents.secrets.credentials {
        let mine = secrets.credentials.get(id);
        let changes = mine.map(|mine| compare_credentials(mine, credential));
        let key = Key::Credential(*id);
        let name = if credential.is_own {
            match &new.users_of(*id)[..] {
                [] => "Own login that nothing uses".into(),
                [user] => format!("Own login of {user}"),
                [user, others @ ..] => format!("Own login of {user} and {} more", others.len()),
            }
        } else {
            credential.name.clone()
        };
        entries.push(entry(key, name, changes));
    }
    for server in new.servers.iter().flatten() {
        let mine = my_server(current, server.id);
        let changes = mine.map(|mine| compare_servers(mine, server));
        let entry_of_server = entry(Key::Server(server.id), server.name.clone(), changes);
        let is_same = entry_of_server.state == State::Same;
        entries.push(entry_of_server);
        // Otherwise the token goes with the server.
        if is_same && let Some(token) = contents.secrets.tokens.get(&server.id) {
            use secrecy::ExposeSecret;
            let mine = secrets.tokens.get(&server.id);
            let changes = mine.map(|mine| {
                let mut changes = Vec::new();
                let differs = mine.expose_secret() != token.expose_secret();
                what("token", differs, &mut changes);
                changes
            });
            entries.push(entry(Key::Token(server.id), server.name.clone(), changes));
        }
    }
    if let Some(settings) = &new.settings {
        let mine = old.settings.clone().unwrap_or_default();
        for (part, name, is_same) in [
            (
                Part::Vault,
                "Automatic lock of the vault",
                mine.vault == settings.vault,
            ),
            (Part::Log, "Session logs", mine.log == settings.log),
            (
                Part::Terminal,
                "Terminal",
                mine.terminal == settings.terminal,
            ),
            (
                Part::Appearance,
                "Theme and sound",
                mine.appearance == settings.appearance,
            ),
        ] {
            let changes = if is_same {
                vec![]
            } else {
                setting_changes(part, &mine, settings)
            };
            entries.push(entry(Key::Setting(part), name.into(), Some(changes)));
        }
    }
    entries
}

fn setting_changes(
    part: Part,
    mine: &crate::storage::AppSettings,
    imported: &crate::storage::AppSettings,
) -> Vec<Change> {
    let mut changes = Vec::new();
    match part {
        Part::Vault => {
            let text = |minutes: u32| match minutes {
                0 => "never".to_owned(),
                minutes => format!("{minutes} minutes"),
            };
            value(
                "time",
                &text(mine.vault.lock_after_minutes),
                &text(imported.vault.lock_after_minutes),
                &mut changes,
            );
        }
        Part::Log => {
            let differs = mine.log.file_name != imported.log.file_name;
            what("file name", differs, &mut changes);
            let differs = mine.log.timestamps != imported.log.timestamps;
            what("times", differs, &mut changes);
        }
        Part::Terminal => {
            let (mine, imported) = (&mine.terminal, &imported.terminal);
            let differs = mine.color_scheme != imported.color_scheme;
            what("colour scheme", differs, &mut changes);
            what("font", mine.font != imported.font, &mut changes);
            value(
                "scrollback lines",
                &mine.scrollback_lines.to_string(),
                &imported.scrollback_lines.to_string(),
                &mut changes,
            );
            let differs = mine.confirm_paste != imported.confirm_paste;
            what("question before pasting", differs, &mut changes);
        }
        Part::Appearance => {
            let (mine, imported) = (&mine.appearance, &imported.appearance);
            what("theme", mine.theme != imported.theme, &mut changes);
            let differs = mine.audio_bell != imported.audio_bell;
            what("audio bell", differs, &mut changes);
        }
    }
    changes
}

fn my_server(current: &Current, id: Id) -> Option<&Server> {
    let mut servers = current.package.servers.iter().flatten();
    servers.find(|server| server.id == id)
}

/// Whether my token may be used for the imported server.
fn keeps_token(current: &Current, imported: &Server) -> bool {
    my_server(current, imported.id).is_some_and(|mine| {
        mine.source == imported.source && is_same_server(&mine.address, &imported.address)
    })
}

/// Whether the vault has to be open: to add secrets, or to make sure that a
/// token does not go to another address.
pub(super) fn needs_vault(contents: &Contents, current: &Current) -> bool {
    let mut servers = contents.package.servers.iter().flatten();
    !contents.secrets.is_empty() || servers.any(|server| !keeps_token(current, server))
}

// Merging

/// An import together with the comparison.
#[derive(Debug, Clone)]
pub struct Plan {
    contents: Contents,
    pub entries: Vec<Entry>,
    /// IDs for "keep both", chosen in advance so that they stay the same.
    fresh: HashMap<Key, Id>,
}

/// What happens with an imported entry.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Take {
    /// Mine stays.
    No,
    /// With its own ID.
    AsIs,
    Copy(Id),
}

impl Plan {
    pub fn new(contents: Contents, current: &Current) -> Self {
        let entries = compare(&contents, current);
        let keys = entries.iter().map(|entry| entry.key);
        let fresh = keys.map(|key| (key, Id::new_v4())).collect();
        Self {
            contents,
            entries,
            fresh,
        }
    }

    /// Key files of the imported credentials that are not on this computer.
    pub fn missing_key_files(&self) -> Vec<String> {
        let mut files = self.contents.secrets.key_files();
        files.retain(|path| !Path::new(path).is_file());
        files
    }

    /// Names of what allows weak or insecure SSH methods in the file.
    pub fn weak_places(&self) -> Vec<String> {
        let is_weak = |settings: &Settings| {
            let algorithms = settings.algorithms.as_ref();
            algorithms.is_some_and(|algorithms| !algorithms.is_secure())
        };
        let package = &self.contents.package;
        let mut names = Vec::new();
        if let Some(tree) = &package.tree {
            let items = tree.walk(None).into_iter();
            let items = items.filter_map(|(id, _)| tree.get(id));
            let items = items.filter(|item| is_weak(&item.settings));
            names.extend(items.map(|item| item.name.clone()));
        }
        let templates = package.templates.iter().flatten();
        let templates = templates.filter(|template| is_weak(&template.settings));
        names.extend(templates.map(|template| template.name.clone()));
        for server in package.servers.iter().flatten() {
            if server.all_settings().any(is_weak) {
                names.push(server.name.clone());
            }
        }
        names
    }

    /// Puts everything together and checks the result. `current` may be newer
    /// than the one that the plan was made with.
    pub fn merge(&self, decisions: &Decisions, current: &Current) -> Result<Merged, TransferError> {
        let entries = compare(&self.contents, current);
        let takes = entries.iter().map(|entry| {
            let copy = || {
                let id = self.fresh.get(&entry.key).copied();
                Take::Copy(id.unwrap_or_else(Id::new_v4))
            };
            let take = match entry.state {
                _ if decisions.replace => Take::AsIs,
                State::New => Take::AsIs,
                State::Same => Take::No,
                State::Conflict => match decisions.of(entry.key) {
                    Choice::Mine => Take::No,
                    Choice::Imported => Take::AsIs,
                    Choice::Both => copy(),
                },
            };
            (entry.key, take)
        });
        let mut merge = Merge {
            takes: takes.collect(),
            replace: decisions.replace,
            current,
            commands: Vec::new(),
        };
        let new = &self.contents.package;
        let mut package = Package {
            tree: new.tree.as_ref().map(|t| merge.tree(t)).transpose()?,
            templates: new.templates.as_ref().map(|t| merge.templates(t)),
            sets: new.sets.as_ref().map(|s| merge.sets(s)),
            servers: new.servers.as_ref().map(|s| merge.servers(s)),
            settings: new.settings.as_ref().map(|s| merge.settings(s)),
        };
        let does_not_fit = |error: String| TransferError::DoesNotFit(error);
        if let Some(templates) = &package.templates {
            template::check_all(templates).map_err(|e| does_not_fit(e.to_string()))?;
        }
        if let Some(sets) = &package.sets {
            compile_sets(sets.clone()).map_err(|e| does_not_fit(e.to_string()))?;
        }
        if let Some(servers) = &package.servers {
            inventory::check_all(servers).map_err(|e| does_not_fit(e.to_string()))?;
        }
        let secrets = merge.secrets(&self.contents)?;
        // What stays the same is not written.
        fn drop_same<T: PartialEq>(new: &mut Option<T>, old: &Option<T>) {
            if new == old {
                *new = None;
            }
        }
        let old = &current.package;
        drop_same(&mut package.tree, &old.tree);
        drop_same(&mut package.templates, &old.templates);
        drop_same(&mut package.sets, &old.sets);
        drop_same(&mut package.servers, &old.servers);
        drop_same(&mut package.settings, &old.settings);
        Ok(Merged {
            package,
            secrets,
            commands: merge.commands,
        })
    }
}

struct Merge<'a> {
    takes: HashMap<Key, Take>,
    replace: bool,
    current: &'a Current,
    commands: Vec<CommandsAt>,
}

/// "web (imported)", or with a number if that is taken. The names that are
/// taken are in the form of `key`.
fn free_name(name: &str, taken: &HashSet<String>, key: impl Fn(&str) -> String) -> String {
    let short: String = name.chars().take(MAX_NAME).collect();
    let mut names = (1u32..).map(|n| match n {
        1 => format!("{} (imported)", short.trim()),
        n => format!("{} (imported {n})", short.trim()),
    });
    // There are more numbers than names.
    names
        .find(|name| !taken.contains(&key(name)))
        .unwrap_or(short)
}

fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Something with an ID and a name that has to be unique.
trait Named: Clone {
    fn id(&mut self) -> &mut Id;
    fn name(&mut self) -> &mut String;
}

macro_rules! named {
    ($($type:ty),*) => {$(
        impl Named for $type {
            fn id(&mut self) -> &mut Id {
                &mut self.id
            }
            fn name(&mut self) -> &mut String {
                &mut self.name
            }
        }
    )*};
}

named!(Template, HighlightSet, Server);

/// Replaces entries in their place and adds the others at the end. A name that
/// is taken gets an addition.
fn combine<T: Named>(mine: &[T], imported: Vec<(T, bool)>) -> Vec<T> {
    let mut all = mine.to_vec();
    for (mut new, is_copy) in imported {
        let at = all.iter_mut().position(|old| old.id() == new.id());
        let others = all.iter_mut().enumerate();
        let taken: HashSet<_> = others
            .filter(|(other, _)| Some(*other) != at)
            .map(|(_, other)| name_key(other.name()))
            .collect();
        if is_copy || taken.contains(&name_key(new.name())) {
            *new.name() = free_name(new.name(), &taken, name_key);
        }
        match at {
            Some(at) => all[at] = new,
            None => all.push(new),
        }
    }
    all
}

impl Merge<'_> {
    fn take(&self, key: Key) -> Take {
        self.takes.get(&key).copied().unwrap_or(Take::No)
    }

    /// The ID that an imported entry has afterwards.
    fn id(&self, key: Key, id: Id) -> Id {
        match self.take(key) {
            Take::Copy(new) => new,
            Take::No | Take::AsIs => id,
        }
    }

    /// Adapts imported settings: references follow copies, and commands stay
    /// off unless the same ones are in the same place already.
    fn adapt(
        &mut self,
        settings: &mut Settings,
        mine: Option<&Settings>,
        place: CommandsPlace,
        name: &str,
    ) {
        if let Some(Login::Credential { id } | Login::Own { id }) = &mut settings.login {
            *id = self.id(Key::Credential(*id), *id);
        }
        if let Some(Highlight::Set(id)) = &mut settings.highlight {
            *id = self.id(Key::Set(*id), *id);
        }
        if let Some(Jump::Via(id)) = &mut settings.jump {
            *id = self.id(Key::Item(*id), *id);
        }
        let Some(commands) = &mut settings.commands else {
            return;
        };
        let mine = mine.and_then(|settings| settings.commands.as_ref());
        commands.off = match mine {
            Some(mine) if mine.lines == commands.lines => mine.off,
            _ => !commands.lines.is_empty(),
        };
        if commands.off {
            self.commands.push(CommandsAt {
                place,
                name: name.to_owned(),
                lines: commands.lines.clone(),
            });
        }
    }

    fn tree(&mut self, imported: &Tree) -> Result<Tree, TransferError> {
        let empty = Tree::default();
        let mine = self.current.package.tree.as_ref().unwrap_or(&empty);
        let mut new = Vec::new();
        for (id, _) in imported.walk(None) {
            let take = self.take(Key::Item(id));
            let (Some(item), true) = (imported.get(id), take != Take::No) else {
                continue;
            };
            let mut item = item.clone();
            let new_id = self.id(Key::Item(id), id);
            let is_copy = new_id != id;
            if is_copy {
                item.name = free_name(&item.name, &HashSet::new(), name_key);
            }
            item.parent = item.parent.map(|parent| self.id(Key::Item(parent), parent));
            if let Kind::Connection {
                origin: Some(origin),
                ..
            } = &mut item.kind
            {
                origin.server = self.id(Key::Server(origin.server), origin.server);
            }
            let old = mine.get(id).filter(|_| !is_copy);
            let old = old.map(|old| &old.settings);
            let mut path = imported.path(id);
            path.push(&item.name);
            let name = path.join(" / ");
            let place = CommandsPlace::Item(new_id);
            self.adapt(&mut item.settings, old, place, &name);
            new.push((new_id, item));
        }
        let items = if self.replace {
            new
        } else {
            let replaced: HashSet<Id> = new.iter().map(|(id, _)| *id).collect();
            // Those that stay in their place, unlike those that move to
            // another folder or are new.
            let is_in_place = |id: Id, parent| {
                let old = mine.get(id).map(|old| old.parent);
                old == Some(parent)
            };
            let (in_place, others): (Vec<_>, Vec<_>) = new
                .into_iter()
                .partition(|(id, item)| is_in_place(*id, item.parent));
            let mut in_place: HashMap<Id, Item> = in_place.into_iter().collect();
            let mut items: Vec<_> = Vec::new();
            for (id, _) in mine.walk(None) {
                if let Some(item) = in_place.remove(&id) {
                    items.push((id, item));
                } else if !replaced.contains(&id)
                    && let Some(old) = mine.get(id)
                {
                    items.push((id, old.clone()));
                }
            }
            items.extend(others);
            items
        };
        let does_not_fit = |error: TreeError| TransferError::DoesNotFit(error.to_string());
        let tree = Tree::from_items(items).map_err(does_not_fit)?;
        check_jumps(&tree, mine).map_err(does_not_fit)?;
        Ok(tree)
    }

    fn templates(&mut self, imported: &[Template]) -> Vec<Template> {
        let mine = self.current.package.templates.as_deref().unwrap_or(&[]);
        let mut new = Vec::new();
        for template in imported {
            let key = Key::Template(template.id);
            if self.take(key) == Take::No {
                continue;
            }
            let mut template = template.clone();
            let id = self.id(key, template.id);
            let is_copy = id != template.id;
            template.id = id;
            let old = mine.iter().find(|mine| mine.id == id);
            let name = format!("Template “{}”", template.name);
            let place = CommandsPlace::Template(id);
            self.adapt(
                &mut template.settings,
                old.map(|t| &t.settings),
                place,
                &name,
            );
            new.push((template, is_copy));
        }
        combine(if self.replace { &[] } else { mine }, new)
    }

    fn sets(&self, imported: &[HighlightSet]) -> Vec<HighlightSet> {
        let mine = self.current.package.sets.as_deref().unwrap_or(&[]);
        let taken = imported.iter().filter_map(|set| {
            let key = Key::Set(set.id);
            let mut set = (self.take(key) != Take::No).then(|| set.clone())?;
            let id = self.id(key, set.id);
            let is_copy = id != set.id;
            set.id = id;
            Some((set, is_copy))
        });
        combine(if self.replace { &[] } else { mine }, taken.collect())
    }

    fn servers(&mut self, imported: &[Server]) -> Vec<Server> {
        let mine = self.current.package.servers.as_deref().unwrap_or(&[]);
        let mut new = Vec::new();
        for server in imported {
            let key = Key::Server(server.id);
            if self.take(key) == Take::No {
                continue;
            }
            let mut server = server.clone();
            let id = self.id(key, server.id);
            let is_copy = id != server.id;
            server.id = id;
            let old = mine.iter().find(|mine| mine.id == id);
            let name = format!("Inventory {}", server.name);
            let place = CommandsPlace::Server(id);
            self.adapt(&mut server.settings, old.map(|s| &s.settings), place, &name);
            for group in &mut server.groups {
                let old = old.and_then(|old| old.group_settings(&group.level, &group.id));
                let place = CommandsPlace::Group {
                    server: id,
                    level: group.level.clone(),
                    id: group.id.clone(),
                };
                let name = format!("{name} / {}", group.name);
                self.adapt(&mut group.settings, old, place, &name);
            }
            for device in &mut server.devices {
                let old = old.and_then(|old| old.device_settings(&device.kind, &device.id));
                let place = CommandsPlace::Device(ObjectRef {
                    server: id,
                    kind: device.kind.clone(),
                    id: device.id.clone(),
                });
                let name = format!("{name} / {}", device.name);
                self.adapt(&mut device.settings, old, place, &name);
            }
            new.push((server, is_copy));
        }
        combine(if self.replace { &[] } else { mine }, new)
    }

    fn settings(&self, imported: &crate::storage::AppSettings) -> crate::storage::AppSettings {
        let mut settings = self.current.package.settings.clone().unwrap_or_default();
        let takes = |part| self.take(Key::Setting(part)) != Take::No;
        if takes(Part::Vault) {
            settings.vault = imported.vault.clone();
        }
        if takes(Part::Log) {
            settings.log = imported.log.clone();
        }
        if takes(Part::Terminal) {
            settings.terminal = imported.terminal.clone();
        }
        if takes(Part::Appearance) {
            settings.appearance = imported.appearance.clone();
        }
        settings
    }

    /// `None` if the vault stays as it is.
    fn secrets(&self, imported: &Contents) -> Result<Option<Secrets>, TransferError> {
        let new = &imported.secrets;
        let Some(mine) = &self.current.secrets else {
            if needs_vault(imported, self.current) {
                return Err(VaultError::Locked.into());
            }
            return Ok(None);
        };
        let mut all = mine.clone();
        if self.replace && !new.credentials.is_empty() {
            // Entries that the import does not replace keep their own logins.
            // What nothing uses is removed after the next start.
            all.credentials.retain(|_, credential| credential.is_own);
        }
        for (id, credential) in &new.credentials {
            match self.take(Key::Credential(*id)) {
                Take::No => {}
                Take::AsIs => {
                    all.credentials.insert(*id, credential.clone());
                }
                Take::Copy(new_id) => {
                    let mut copy = Credential::clone(credential);
                    if !copy.is_own {
                        copy.name = free_name(&copy.name, &HashSet::new(), name_key);
                    }
                    all.credentials.insert(new_id, Arc::new(copy));
                }
            }
        }
        if let Some(servers) = &imported.package.servers {
            if self.replace {
                let is_there = |id: &Id| servers.iter().any(|server| server.id == *id);
                all.tokens.retain(|id, _| is_there(id));
            }
            for server in servers {
                let id = server.id;
                let take = self.take(Key::Server(id));
                // My token must not go to another address.
                if take == Take::AsIs && !keeps_token(self.current, server) {
                    all.tokens.remove(&id);
                }
                let Some(token) = new.tokens.get(&id) else {
                    continue;
                };
                let to = match take {
                    Take::AsIs => Some(id),
                    Take::Copy(copy) => Some(copy),
                    Take::No if self.take(Key::Token(id)) != Take::No => Some(id),
                    Take::No => None,
                };
                if let Some(to) = to {
                    all.tokens.insert(to, token.clone());
                }
            }
        }
        Ok((!is_same(&all, mine)).then_some(all))
    }
}

fn is_same(a: &Secrets, b: &Secrets) -> bool {
    use secrecy::ExposeSecret;
    let credentials = a.credentials.len() == b.credentials.len()
        && a.credentials.iter().all(|(id, credential)| {
            let other = b.credentials.get(id);
            other.is_some_and(|other| is_same_credential(credential, other))
        });
    let tokens = a.tokens.len() == b.tokens.len()
        && a.tokens.iter().all(|(id, token)| {
            let other = b.tokens.get(id);
            other.is_some_and(|other| other.expose_secret() == token.expose_secret())
        });
    credentials && tokens
}

/// Refuses new loops. A jump host that is missing is possible, because an
/// export can contain a part of the tree. Connecting says so then.
fn check_jumps(tree: &Tree, before: &Tree) -> Result<(), TreeError> {
    for id in tree.connections(tree.children(None)) {
        if let Err(error @ (TreeError::JumpLoop(_) | TreeError::ManyJumps(_))) = tree.jumps(id)
            && (before.get(id).is_none() || before.jumps(id).is_ok())
        {
            return Err(error);
        }
    }
    Ok(())
}
