//! The files in the config folder.
//!
//! A file that is damaged or from a newer version is never written. Neither
//! is one that something else has changed since it was read.

use std::collections::BTreeSet;
use std::fs::{DirBuilder, File};
use std::io::{self, Read};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::address::DEFAULT_PORT;
use crate::files::write_atomically;
use crate::highlight::{HighlightSet, ReadySet, compile_sets};
use crate::inventory::{self, GroupPath, Inventory, ObjectRef, Server};
use crate::settings::{Scheme, Settings};
use crate::template::{Template, check_all};
use crate::tree::{Id, Item, Kind, Tree};

pub(crate) const VERSION: u32 = 1;
pub(crate) const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StorageError {
    #[error("Your home folder was not found, so nothing can be saved.")]
    NoHome,
    #[error(
        "{} was written by a newer version of Ropewalk (file version {version}). It was left as it is.",
        path.display()
    )]
    Newer { path: PathBuf, version: u32 },
    #[error("{} is damaged: {reason}. It was left as it is.", path.display())]
    Damaged { path: PathBuf, reason: String },
    #[error("{} could not be read: {reason}.", path.display())]
    Unreadable { path: PathBuf, reason: String },
    #[error("{} could not be saved: {reason}.", path.display())]
    Unwritable { path: PathBuf, reason: String },
    #[error("{} was changed by another program, perhaps a second Ropewalk.", path.display())]
    ChangedOnDisk { path: PathBuf },
    #[error("{} was not read yet, so it is not overwritten.", path.display())]
    NotLoaded { path: PathBuf },
}

/// `$XDG_CONFIG_HOME/ropewalk`
pub fn config_folder() -> Option<PathBuf> {
    our_folder("XDG_CONFIG_HOME", ".config")
}

/// `$XDG_DATA_HOME/ropewalk`
pub fn data_folder() -> Option<PathBuf> {
    our_folder("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_CACHE_HOME/ropewalk`
pub fn cache_folder() -> Option<PathBuf> {
    our_folder("XDG_CACHE_HOME", ".cache")
}

fn our_folder(variable: &str, in_home: &str) -> Option<PathBuf> {
    let set = std::env::var_os(variable).map(PathBuf::from);
    // The standard says to ignore relative paths.
    let base = set
        .filter(|path| path.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(in_home)))?;
    Some(base.join("ropewalk"))
}

// Files with a version

#[derive(Deserialize)]
struct Header {
    version: u32,
}

/// `None` if there is no file.
pub(crate) fn read(path: &Path) -> Result<Option<Vec<u8>>, StorageError> {
    let unreadable = |reason| StorageError::Unreadable {
        path: path.to_owned(),
        reason,
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unreadable(plain_reason(&e))),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| unreadable(plain_reason(&e)))?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(unreadable("it is too large".into()));
    }
    Ok(Some(bytes))
}

pub(crate) fn parse<T: DeserializeOwned>(path: &Path, bytes: &[u8]) -> Result<T, StorageError> {
    let damaged = |reason| StorageError::Damaged {
        path: path.to_owned(),
        reason,
    };
    let text = std::str::from_utf8(bytes).map_err(|_| damaged("it is not text".into()))?;
    let explain = |error: toml::de::Error| {
        // Only the position and the kind of problem, not the line itself.
        let line = error
            .span()
            .and_then(|span| text.get(..span.start))
            .map(|before| format!("line {}: ", before.matches('\n').count() + 1))
            .unwrap_or_default();
        damaged(format!("{line}{}", error.message().replace('\n', " ")))
    };
    // First on its own: a newer file may have fields that we do not know.
    let header: Header = toml::from_str(text).map_err(explain)?;
    if header.version > VERSION {
        return Err(StorageError::Newer {
            path: path.to_owned(),
            version: header.version,
        });
    }
    if header.version == 0 {
        return Err(damaged("version 0 does not exist".into()));
    }
    toml::from_str(text).map_err(explain)
}

/// Writes a file and keeps the previous content as `.bak`. `check` sees the
/// current content and can refuse. Other instances of Ropewalk wait meanwhile.
pub(crate) fn replace(
    path: &Path,
    new: &[u8],
    check: impl FnOnce(Option<&[u8]>) -> Result<(), StorageError>,
) -> Result<(), StorageError> {
    let unwritable = |error: io::Error| StorageError::Unwritable {
        path: path.to_owned(),
        reason: plain_reason(&error),
    };
    let folder = path
        .parent()
        .ok_or_else(|| unwritable(io::ErrorKind::InvalidInput.into()))?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
        .map_err(unwritable)?;
    // Ends when `lock` is dropped.
    let lock = File::open(folder).map_err(unwritable)?;
    lock.lock().map_err(unwritable)?;
    let old = read(path)?;
    check(old.as_deref())?;
    if let Some(old) = old {
        if old == new {
            return Ok(());
        }
        let mut backup = path.as_os_str().to_owned();
        backup.push(".bak");
        write_atomically(Path::new(&backup), &old).map_err(unwritable)?;
    }
    write_atomically(path, new).map_err(unwritable)
}

pub(crate) fn plain_reason(error: &io::Error) -> String {
    let text = error.to_string();
    text.split(" (os error")
        .next()
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn write_text<T: Serialize>(path: &Path, content: &T) -> Result<Vec<u8>, StorageError> {
    toml::to_string(content)
        .map(String::into_bytes)
        .map_err(|error| StorageError::Unwritable {
            path: path.to_owned(),
            reason: error.to_string(),
        })
}

// connections.toml

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TreeContent {
    pub version: u32,
    #[serde(default, rename = "folder", skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderEntry>,
    #[serde(default, rename = "connection", skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<ConnectionEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FolderEntry {
    id: Id,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<Id>,
    position: u32,
    #[serde(default, skip_serializing_if = "Settings::is_empty")]
    settings: Settings,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConnectionEntry {
    id: Id,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<Id>,
    position: u32,
    host: String,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<ObjectRef>,
    #[serde(default, skip_serializing_if = "Settings::is_empty")]
    settings: Settings,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

impl TreeContent {
    pub fn new(tree: &Tree) -> Self {
        let mut content = Self {
            version: VERSION,
            folders: Vec::new(),
            connections: Vec::new(),
        };
        let mut positions = std::collections::HashMap::new();
        for (id, _) in tree.walk(None) {
            let Some(item) = tree.get(id).cloned() else {
                continue;
            };
            let next = positions.entry(item.parent).or_insert(0);
            let position = *next;
            *next += 1;
            let Item {
                name,
                parent,
                settings,
                kind,
            } = item;
            match kind {
                Kind::Folder => content.folders.push(FolderEntry {
                    id,
                    name,
                    parent,
                    position,
                    settings,
                }),
                Kind::Connection {
                    host,
                    port,
                    notes,
                    origin,
                } => {
                    content.connections.push(ConnectionEntry {
                        id,
                        name,
                        parent,
                        position,
                        host,
                        port,
                        notes,
                        origin,
                        settings,
                    });
                }
            }
        }
        content
    }

    pub fn into_tree(self) -> Result<Tree, crate::tree::TreeError> {
        let folders = self.folders.into_iter().map(|f| {
            let item = Item {
                name: f.name,
                parent: f.parent,
                settings: f.settings,
                kind: Kind::Folder,
            };
            (f.position, f.id, item)
        });
        let connections = self.connections.into_iter().map(|c| {
            let item = Item {
                name: c.name,
                parent: c.parent,
                settings: c.settings,
                kind: Kind::Connection {
                    host: c.host,
                    port: c.port,
                    notes: c.notes,
                    origin: c.origin,
                },
            };
            (c.position, c.id, item)
        });
        let mut all: Vec<_> = folders.chain(connections).collect();
        all.sort_by_key(|(position, ..)| *position);
        Tree::from_items(all.into_iter().map(|(_, id, item)| (id, item)))
    }
}

/// What the file contained when we last read or wrote it.
#[derive(Default)]
enum Known {
    /// Not read, or not readable. Then it must not be written either.
    #[default]
    Nothing,
    NoFile,
    Content(Vec<u8>),
}

/// A file that is only written if it is as we know it.
struct GuardedFile {
    path: PathBuf,
    known: Known,
}

impl GuardedFile {
    /// `None` if there is no file. `convert` checks the content and says what
    /// is wrong with it.
    fn load<C: DeserializeOwned, T>(
        &mut self,
        convert: impl FnOnce(C) -> Result<T, String>,
    ) -> Result<Option<T>, StorageError> {
        self.known = Known::Nothing;
        let Some(bytes) = read(&self.path)? else {
            self.known = Known::NoFile;
            return Ok(None);
        };
        let content =
            convert(parse(&self.path, &bytes)?).map_err(|reason| StorageError::Damaged {
                path: self.path.clone(),
                reason: reason.trim_end_matches('.').to_owned(),
            })?;
        self.known = Known::Content(bytes);
        Ok(Some(content))
    }

    fn save(&mut self, content: &impl Serialize) -> Result<(), StorageError> {
        let path = &self.path;
        let new = write_text(path, content)?;
        replace(path, &new, |current| match (&self.known, current) {
            (Known::Nothing, _) => Err(StorageError::NotLoaded { path: path.clone() }),
            (Known::NoFile, None) => Ok(()),
            (Known::Content(known), Some(current)) if known == current => Ok(()),
            _ => Err(StorageError::ChangedOnDisk { path: path.clone() }),
        })?;
        self.known = Known::Content(new);
        Ok(())
    }
}

struct TreeFile(GuardedFile);

impl TreeFile {
    fn new(path: PathBuf) -> Self {
        Self(GuardedFile {
            path,
            known: Known::Nothing,
        })
    }

    fn load(&mut self) -> Result<Tree, StorageError> {
        let tree = self
            .0
            .load(|content: TreeContent| content.into_tree().map_err(|e| e.to_string()))?;
        Ok(tree.unwrap_or_default())
    }

    fn save(&mut self, tree: &Tree) -> Result<(), StorageError> {
        self.0.save(&TreeContent::new(tree))
    }
}

// highlights.toml

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SetsContent {
    version: u32,
    #[serde(default, rename = "set", skip_serializing_if = "Vec::is_empty")]
    sets: Vec<HighlightSet>,
}

struct SetsFile(GuardedFile);

impl SetsFile {
    fn new(path: PathBuf) -> Self {
        Self(GuardedFile {
            path,
            known: Known::Nothing,
        })
    }

    /// Without a file, there is the included set.
    fn load(&mut self) -> Result<Vec<ReadySet>, StorageError> {
        let compile = |sets| compile_sets(sets).map_err(|error| error.to_string());
        match self.0.load(|content: SetsContent| compile(content.sets))? {
            Some(sets) => Ok(sets),
            None => self.compile(vec![HighlightSet::cisco_ios_xe()]),
        }
    }

    fn compile(&self, sets: Vec<HighlightSet>) -> Result<Vec<ReadySet>, StorageError> {
        compile_sets(sets).map_err(|error| StorageError::Unwritable {
            path: self.0.path.clone(),
            reason: error.to_string().trim_end_matches('.').to_owned(),
        })
    }

    /// Returns the sets ready to use.
    fn save(&mut self, sets: Vec<HighlightSet>) -> Result<Vec<ReadySet>, StorageError> {
        let ready = self.compile(sets.clone())?;
        self.0.save(&SetsContent {
            version: VERSION,
            sets,
        })?;
        Ok(ready)
    }
}

// templates.toml

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplatesContent {
    version: u32,
    #[serde(default, rename = "template", skip_serializing_if = "Vec::is_empty")]
    templates: Vec<Template>,
}

struct TemplatesFile(GuardedFile);

impl TemplatesFile {
    fn new(path: PathBuf) -> Self {
        Self(GuardedFile {
            path,
            known: Known::Nothing,
        })
    }

    fn load(&mut self) -> Result<Vec<Template>, StorageError> {
        let templates = self.0.load(|content: TemplatesContent| {
            check_all(&content.templates).map_err(|error| error.to_string())?;
            Ok(content.templates)
        })?;
        Ok(templates.unwrap_or_default())
    }

    fn save(&mut self, templates: Vec<Template>) -> Result<(), StorageError> {
        // What could not be read again is not written.
        check_all(&templates).map_err(|error| StorageError::Unwritable {
            path: self.0.path.clone(),
            reason: error.to_string().trim_end_matches('.').to_owned(),
        })?;
        self.0.save(&TemplatesContent {
            version: VERSION,
            templates,
        })
    }
}

// inventories.toml

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServersContent {
    version: u32,
    #[serde(default, rename = "server", skip_serializing_if = "Vec::is_empty")]
    servers: Vec<Server>,
}

struct ServersFile(GuardedFile);

impl ServersFile {
    fn new(path: PathBuf) -> Self {
        Self(GuardedFile {
            path,
            known: Known::Nothing,
        })
    }

    fn load(&mut self) -> Result<Vec<Server>, StorageError> {
        let servers = self.0.load(|content: ServersContent| {
            inventory::check_all(&content.servers).map_err(|error| error.to_string())?;
            Ok(content.servers)
        })?;
        Ok(servers.unwrap_or_default())
    }

    fn save(&mut self, servers: Vec<Server>) -> Result<(), StorageError> {
        inventory::check_all(&servers).map_err(|error| StorageError::Unwritable {
            path: self.0.path.clone(),
            reason: error.to_string().trim_end_matches('.').to_owned(),
        })?;
        self.0.save(&ServersContent {
            version: VERSION,
            servers,
        })
    }
}

// The last state of each inventory server

#[derive(Serialize, Deserialize)]
struct InventoryContent<T> {
    version: u32,
    inventory: T,
}

fn inventory_path(folder: &Path, server: Id) -> PathBuf {
    folder.join(format!("inventory/{server}.json"))
}

fn load_inventory(path: &Path) -> Result<Option<Inventory>, StorageError> {
    let Some(bytes) = read(path)? else {
        return Ok(None);
    };
    let damaged = |reason: &str| StorageError::Damaged {
        path: path.to_owned(),
        reason: reason.to_owned(),
    };
    let unreadable = |_| damaged("its content is not readable");
    let header: Header = serde_json::from_slice(&bytes).map_err(unreadable)?;
    if header.version > VERSION {
        return Err(StorageError::Newer {
            path: path.to_owned(),
            version: header.version,
        });
    }
    let content: InventoryContent<Inventory> =
        serde_json::from_slice(&bytes).map_err(unreadable)?;
    if !content.inventory.is_valid() {
        return Err(damaged("a device is in it twice"));
    }
    Ok(Some(content.inventory))
}

/// Without a backup: everything in it can be read from the server again. For the
/// same reason, a damaged file is replaced.
fn save_inventory(path: &Path, inventory: &Inventory) -> Result<(), StorageError> {
    if let Err(error @ StorageError::Newer { .. }) = load_inventory(path) {
        return Err(error);
    }
    let unwritable = |reason: String| StorageError::Unwritable {
        path: path.to_owned(),
        reason,
    };
    let content = InventoryContent {
        version: VERSION,
        inventory,
    };
    let bytes = serde_json::to_vec(&content).map_err(|error| unwritable(error.to_string()))?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(unwritable("it would be too large".into()));
    }
    let failed = |error: io::Error| unwritable(plain_reason(&error));
    if let Some(folder) = path.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)
            .map_err(failed)?;
    }
    write_atomically(path, &bytes).map_err(failed)
}

// settings.toml

pub const MAX_SCROLLBACK: u32 = 1_000_000;
/// In characters.
const MAX_FILE_NAME: usize = 200;
const MAX_FONT: usize = 200;

/// The settings that an export can contain. How the window looks belongs to
/// this computer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    pub vault: VaultSettings,
    pub log: LogSettings,
    pub terminal: TerminalSettings,
    pub appearance: AppearanceSettings,
}

impl AppSettings {
    /// What is wrong with a value, if anything is.
    pub fn problem(&self) -> Option<&'static str> {
        let is_plain = |text: &str, max: usize| {
            text.chars().count() <= max && !text.chars().any(char::is_control)
        };
        if !is_plain(&self.log.file_name, MAX_FILE_NAME) {
            Some("the file name for logs is too long or has special characters")
        } else if self.terminal.scrollback_lines > MAX_SCROLLBACK {
            Some("there are too many scrollback lines")
        } else if !is_plain(self.terminal.font.as_deref().unwrap_or_default(), MAX_FONT) {
            Some("the name of the font is too long or has special characters")
        } else {
            None
        }
    }
}

/// Which colors the window has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    /// Like the desktop.
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppearanceSettings {
    pub theme: Theme,
    /// Whether anything may beep: text fields, dialogs and terminals.
    pub audio_bell: bool,
}

/// How the window looked last time.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowState {
    /// Size of the window while it is not maximized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_width: Option<u32>,
    #[serde(default)]
    pub local_closed: bool,
    #[serde(default)]
    pub open_folders: BTreeSet<Id>,
    /// Sections of inventory servers that are closed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub closed_servers: BTreeSet<Id>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub open_groups: BTreeSet<GroupPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VaultSettings {
    /// Lock after this time without activity. 0 means never.
    pub lock_after_minutes: u32,
}

impl Default for VaultSettings {
    fn default() -> Self {
        Self {
            lock_after_minutes: 15,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommandBarSettings {
    /// Height of the text box in pixels, if the user has changed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// About looking for new versions. It belongs to this computer and is not
/// exported.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    /// Whether to look. `None` if the user was not asked yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub look: Option<bool>,
    /// In seconds since 1970.
    pub last_check: u64,
    /// The last version that the user was told about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub announced: Option<String>,
}

/// Applies to all session logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogSettings {
    /// Place and name in the log folder, see [`crate::log`].
    pub file_name: String,
    /// Date and time before each line of a plain log.
    pub timestamps: bool,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            file_name: crate::log::DEFAULT_FILE_NAME.into(),
            timestamps: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalSettings {
    /// For sessions where neither the connection nor a folder says otherwise.
    pub color_scheme: Scheme,
    /// Name and size, for example "Monospace 11". `None` means the monospace
    /// font of the system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    pub scrollback_lines: u32,
    /// Ask before text with a line break is pasted.
    pub confirm_paste: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            color_scheme: Scheme::default(),
            font: None,
            scrollback_lines: 10_000,
            confirm_paste: true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsContent {
    version: u32,
    #[serde(default)]
    window: WindowState,
    #[serde(default)]
    vault: VaultSettings,
    #[serde(default)]
    log: LogSettings,
    #[serde(default)]
    command_bar: CommandBarSettings,
    #[serde(default)]
    terminal: TerminalSettings,
    #[serde(default)]
    appearance: AppearanceSettings,
    #[serde(default)]
    updates: Updates,
}

impl Default for SettingsContent {
    fn default() -> Self {
        Self {
            version: VERSION,
            window: WindowState::default(),
            vault: VaultSettings::default(),
            log: LogSettings::default(),
            command_bar: CommandBarSettings::default(),
            terminal: TerminalSettings::default(),
            appearance: AppearanceSettings::default(),
            updates: Updates::default(),
        }
    }
}

fn load_settings(path: &Path) -> Result<SettingsContent, StorageError> {
    match read(path)? {
        Some(bytes) => parse_settings(path, &bytes),
        None => Ok(SettingsContent::default()),
    }
}

fn parse_settings(path: &Path, bytes: &[u8]) -> Result<SettingsContent, StorageError> {
    let content: SettingsContent = parse(path, bytes)?;
    match AppSettings::from(content.clone()).problem() {
        Some(problem) => Err(StorageError::Damaged {
            path: path.to_owned(),
            reason: problem.into(),
        }),
        None => Ok(content),
    }
}

impl From<SettingsContent> for AppSettings {
    fn from(content: SettingsContent) -> Self {
        Self {
            vault: content.vault,
            log: content.log,
            terminal: content.terminal,
            appearance: content.appearance,
        }
    }
}

pub(crate) fn load_app_settings(path: &Path) -> Result<AppSettings, StorageError> {
    load_settings(path).map(Into::into)
}

pub(crate) fn change_app_settings(path: &Path, settings: AppSettings) -> Result<(), StorageError> {
    change_settings(path, |content| {
        content.vault = settings.vault;
        content.log = settings.log;
        content.terminal = settings.terminal;
        content.appearance = settings.appearance;
    })
}

/// Changes one part and keeps the others as they are in the file. With several
/// instances, the last one wins.
fn change_settings(
    path: &Path,
    change: impl FnOnce(&mut SettingsContent),
) -> Result<(), StorageError> {
    let before = read(path)?;
    let mut content = match &before {
        Some(bytes) => parse_settings(path, bytes)?,
        None => SettingsContent::default(),
    };
    change(&mut content);
    replace(path, &write_text(path, &content)?, |current| {
        if current == before.as_deref() {
            Ok(())
        } else {
            Err(StorageError::ChangedOnDisk {
                path: path.to_owned(),
            })
        }
    })
}

// Access from the window

/// Reads and writes on the runtime, never on the thread that calls it.
#[derive(Clone)]
pub struct Storage {
    runtime: tokio::runtime::Handle,
    files: Option<Arc<Files>>,
    cache: Option<PathBuf>,
}

struct Files {
    tree: Mutex<TreeFile>,
    sets: Mutex<SetsFile>,
    templates: Mutex<TemplatesFile>,
    servers: Mutex<ServersFile>,
    folder: PathBuf,
    /// Locked while the file is read, changed and written.
    settings: Mutex<PathBuf>,
}

impl Storage {
    /// Without a folder, every use returns an error.
    pub fn new(
        runtime: tokio::runtime::Handle,
        folder: Option<PathBuf>,
        cache: Option<PathBuf>,
    ) -> Self {
        let files = folder.map(|folder| {
            Arc::new(Files {
                tree: Mutex::new(TreeFile::new(folder.join("connections.toml"))),
                sets: Mutex::new(SetsFile::new(folder.join("highlights.toml"))),
                templates: Mutex::new(TemplatesFile::new(folder.join("templates.toml"))),
                servers: Mutex::new(ServersFile::new(folder.join("inventories.toml"))),
                settings: Mutex::new(folder.join("settings.toml")),
                folder,
            })
        });
        Self {
            runtime,
            files,
            cache,
        }
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Files) -> Result<T, StorageError> + Send + 'static,
    ) -> Result<T, StorageError> {
        let files = self.files.clone().ok_or(StorageError::NoHome)?;
        let path = files.folder.clone();
        self.runtime
            .spawn_blocking(move || work(&files))
            .await
            .unwrap_or_else(|_| {
                Err(StorageError::Unwritable {
                    path,
                    reason: "Ropewalk is closing".into(),
                })
            })
    }

    pub async fn load_tree(&self) -> Result<Tree, StorageError> {
        self.run(|files| {
            let mut file = files.tree.lock().unwrap_or_else(PoisonError::into_inner);
            file.load()
        })
        .await
    }

    pub async fn save_tree(&self, tree: Arc<Tree>) -> Result<(), StorageError> {
        self.run(move |files| {
            let mut file = files.tree.lock().unwrap_or_else(PoisonError::into_inner);
            file.save(&tree)
        })
        .await
    }

    pub async fn load_highlights(&self) -> Result<Vec<ReadySet>, StorageError> {
        self.run(|files| {
            let mut file = files.sets.lock().unwrap_or_else(PoisonError::into_inner);
            file.load()
        })
        .await
    }

    /// Returns the sets ready to use.
    pub async fn save_highlights(
        &self,
        sets: Vec<HighlightSet>,
    ) -> Result<Vec<ReadySet>, StorageError> {
        self.run(move |files| {
            let mut file = files.sets.lock().unwrap_or_else(PoisonError::into_inner);
            file.save(sets)
        })
        .await
    }

    pub async fn load_templates(&self) -> Result<Vec<Template>, StorageError> {
        self.run(|files| {
            let mut file = files
                .templates
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            file.load()
        })
        .await
    }

    pub async fn save_templates(&self, templates: Vec<Template>) -> Result<(), StorageError> {
        self.run(move |files| {
            let mut file = files
                .templates
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            file.save(templates)
        })
        .await
    }

    pub async fn load_servers(&self) -> Result<Vec<Server>, StorageError> {
        self.run(|files| {
            let mut file = files.servers.lock().unwrap_or_else(PoisonError::into_inner);
            file.load()
        })
        .await
    }

    pub async fn save_servers(&self, servers: Vec<Server>) -> Result<(), StorageError> {
        self.run(move |files| {
            let mut file = files.servers.lock().unwrap_or_else(PoisonError::into_inner);
            file.save(servers)
        })
        .await
    }

    /// The last state of a server. `None` if it was never read.
    pub async fn load_inventory(&self, server: Id) -> Result<Option<Inventory>, StorageError> {
        let folder = self.cache.clone().ok_or(StorageError::NoHome)?;
        self.run(move |_| load_inventory(&inventory_path(&folder, server)))
            .await
    }

    /// Only for a complete state.
    pub async fn save_inventory(
        &self,
        server: Id,
        inventory: Arc<Inventory>,
    ) -> Result<(), StorageError> {
        let folder = self.cache.clone().ok_or(StorageError::NoHome)?;
        self.run(move |_| save_inventory(&inventory_path(&folder, server), &inventory))
            .await
    }

    pub async fn remove_inventory(&self, server: Id) -> Result<(), StorageError> {
        let folder = self.cache.clone().ok_or(StorageError::NoHome)?;
        self.run(move |_| {
            let path = inventory_path(&folder, server);
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(StorageError::Unwritable {
                    path,
                    reason: plain_reason(&e),
                }),
                _ => Ok(()),
            }
        })
        .await
    }

    pub async fn load_window(&self) -> Result<WindowState, StorageError> {
        self.load_part(|content| content.window).await
    }

    pub async fn save_window(&self, state: WindowState) -> Result<(), StorageError> {
        self.save_part(move |content| content.window = state).await
    }

    pub async fn load_vault_settings(&self) -> Result<VaultSettings, StorageError> {
        self.load_part(|content| content.vault).await
    }

    pub async fn save_vault_settings(&self, vault: VaultSettings) -> Result<(), StorageError> {
        self.save_part(move |content| content.vault = vault).await
    }

    pub async fn load_command_bar(&self) -> Result<CommandBarSettings, StorageError> {
        self.load_part(|content| content.command_bar).await
    }

    pub async fn save_command_bar(&self, bar: CommandBarSettings) -> Result<(), StorageError> {
        self.save_part(move |content| content.command_bar = bar)
            .await
    }

    pub async fn load_updates(&self) -> Result<Updates, StorageError> {
        self.load_part(|content| content.updates).await
    }

    pub async fn edit_updates(
        &self,
        change: impl FnOnce(&mut Updates) + Send + 'static,
    ) -> Result<(), StorageError> {
        self.save_part(move |content| change(&mut content.updates))
            .await
    }

    pub async fn load_app_settings(&self) -> Result<AppSettings, StorageError> {
        self.run(|files| {
            let path = files
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            load_app_settings(&path)
        })
        .await
    }

    /// Changes some of the settings and returns all of them as they are now.
    pub async fn edit_app_settings(
        &self,
        change: impl FnOnce(&mut AppSettings) + Send + 'static,
    ) -> Result<AppSettings, StorageError> {
        self.run(|files| {
            let path = files
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut settings = load_app_settings(&path)?;
            change(&mut settings);
            if let Some(problem) = settings.problem() {
                return Err(StorageError::Unwritable {
                    path: path.clone(),
                    reason: problem.into(),
                });
            }
            change_app_settings(&path, settings.clone())?;
            Ok(settings)
        })
        .await
    }

    pub(crate) async fn save_app_settings(
        &self,
        settings: AppSettings,
    ) -> Result<(), StorageError> {
        self.run(|files| {
            let path = files
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            change_app_settings(&path, settings)
        })
        .await
    }

    pub(crate) fn folder(&self) -> Option<&Path> {
        self.files.as_ref().map(|files| files.folder.as_path())
    }

    pub(crate) fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    async fn load_part<T: Send + 'static>(
        &self,
        part: impl FnOnce(SettingsContent) -> T + Send + 'static,
    ) -> Result<T, StorageError> {
        self.run(|files| {
            let path = files
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            load_settings(&path).map(part)
        })
        .await
    }

    async fn save_part(
        &self,
        change: impl FnOnce(&mut SettingsContent) + Send + 'static,
    ) -> Result<(), StorageError> {
        self.run(|files| {
            let path = files
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            change_settings(&path, change)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::algorithms::{Algorithms, Selection, Strength};
    use crate::settings::{Commands, Highlight, Jump, Label, LabelColor, Logging, Login};
    use crate::tree::tests::{connection, folder, sample};

    struct Fixture {
        folder: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                folder: tempfile::tempdir().unwrap(),
            }
        }

        fn path(&self) -> PathBuf {
            self.folder.path().join("ropewalk/connections.toml")
        }

        fn file(&self) -> TreeFile {
            TreeFile::new(self.path())
        }

        fn write(&self, content: &str) {
            fs::create_dir_all(self.path().parent().unwrap()).unwrap();
            fs::write(self.path(), content).unwrap();
        }
    }

    fn full_tree() -> Tree {
        let (mut tree, ids) = sample();
        let mut item = tree.get(ids["b"]).unwrap().clone();
        item.name = "Zürich \"DC\" = [1]".into();
        item.settings.logging = Some(Logging::Off);
        item.settings.login = Some(Login::Ask {
            user: Some("deploy".into()),
        });
        tree.edit(ids["b"], item).unwrap();
        let mut item = connection("v6", None);
        item.settings.login = Some(Login::Credential { id: Id::new_v4() });
        item.kind = Kind::Connection {
            host: "2001:db8::1".into(),
            port: 2222,
            notes: "First line\n'''\"\"\"\\ second".into(),
            origin: Some(ObjectRef {
                server: Id::new_v4(),
                kind: "node".into(),
                id: "a \"b\"".into(),
            }),
        };
        let host = tree.add(item).unwrap();
        for (name, jump, commands) in [
            (
                "inside",
                Jump::Via(host),
                vec!["cd /srv", "", "echo \"a\" 'b'"],
            ),
            ("direct", Jump::None, vec![]),
        ] {
            let mut item = connection(name, None);
            item.settings = Settings {
                commands: Some(Commands {
                    off: jump == Jump::Via(host),
                    lines: commands.into_iter().map(str::to_owned).collect(),
                }),
                logging: Some(Logging::Plain),
                jump: Some(jump),
                login: Some(Login::Agent {
                    user: "me".into(),
                    key: Some("SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU".into()),
                }),
                algorithms: Some(match jump {
                    Jump::None => Algorithms::From(Strength::Strong),
                    Jump::Via(_) => Algorithms::Own(Selection::new(|_| true)),
                }),
                colors: Some(Scheme::BlackAndWhite),
                highlight: Some(match jump {
                    Jump::None => Highlight::None,
                    Jump::Via(_) => Highlight::Set(Id::new_v4()),
                }),
                label: Some(match jump {
                    Jump::None => Label::None,
                    Jump::Via(_) => Label::Shown {
                        text: "PRODUCTION".into(),
                        color: LabelColor::Red,
                    },
                }),
            };
            tree.add(item).unwrap();
        }
        // A folder between connections, so that the order needs positions.
        tree.add(folder("last", None)).unwrap();
        tree
    }

    #[test]
    fn everything_survives_a_restart() {
        let fixture = Fixture::new();
        let mut file = fixture.file();
        assert_eq!(file.load(), Ok(Tree::default()));
        let tree = full_tree();
        file.save(&tree).unwrap();
        assert_eq!(fixture.file().load(), Ok(tree));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&fixture.path()), 0o600);
        assert_eq!(mode(fixture.path().parent().unwrap()), 0o700);
    }

    #[test]
    fn keeps_the_previous_version() {
        let fixture = Fixture::new();
        let mut file = fixture.file();
        file.load().unwrap();
        let backup = fixture.path().with_extension("toml.bak");
        file.save(&full_tree()).unwrap();
        assert!(!backup.exists());
        let first = fs::read(fixture.path()).unwrap();
        file.save(&Tree::default()).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), first);
        // Saving the same again does not lose it.
        file.save(&Tree::default()).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), first);
        assert_eq!(fs::read_dir(backup.parent().unwrap()).unwrap().count(), 2);
    }

    #[test]
    fn damaged_files_are_reported_and_kept() {
        let id = "id = \"8c7ce1a5-6c0e-4d6b-9d0e-3b7f8f4a0001\"\n";
        let other = "\"8c7ce1a5-6c0e-4d6b-9d0e-3b7f8f4a0002\"";
        let entry = format!("version = 1\n[[connection]]\n{id}name = \"a\"\nposition = 0\n");
        for content in [
            String::new(),
            "version = 1\n[[connection]\n".into(),
            "version = 0\n".into(),
            "version = 1\nunknown = 2\n".into(),
            entry.clone(),
            format!("{entry}host = \"a b\"\n"),
            format!("{entry}host = \"h\"\nport = 0\n"),
            format!("{entry}host = \"h\"\nparent = {other}\n"),
            format!("{entry}host = \"h\"\n[[folder]]\n{id}name = \"a\"\nposition = 1\n"),
            format!(
                "{entry}host = \"h\"\norigin = {{ server = {other}, type = \"\", id = \"1\" }}\n"
            ),
            format!("{entry}host = \"h\"\n[connection.settings]\nlogging = \"loud\"\n"),
        ] {
            let fixture = Fixture::new();
            fixture.write(&content);
            let mut file = fixture.file();
            let error = file.load().unwrap_err();
            assert!(
                matches!(error, StorageError::Damaged { .. }),
                "{content}: {error}"
            );
            assert!(file.save(&full_tree()).is_err());
            assert_eq!(fs::read_to_string(fixture.path()).unwrap(), content);
            assert_eq!(
                fs::read_dir(fixture.path().parent().unwrap())
                    .unwrap()
                    .count(),
                1
            );
        }
    }

    #[test]
    fn says_which_line_is_damaged() {
        let fixture = Fixture::new();
        fixture.write("version = 1\n\n[[folder]\n");
        let text = fixture.file().load().unwrap_err().to_string();
        assert!(text.contains("line 3"), "{text}");
    }

    #[test]
    fn newer_files_are_reported_and_kept() {
        let fixture = Fixture::new();
        let content = "version = 2\nsomething = \"new\"\n";
        fixture.write(content);
        let mut file = fixture.file();
        assert!(matches!(
            file.load(),
            Err(StorageError::Newer { version: 2, .. })
        ));
        assert!(matches!(
            file.save(&full_tree()),
            Err(StorageError::NotLoaded { .. })
        ));
        assert_eq!(fs::read_to_string(fixture.path()).unwrap(), content);
    }

    #[test]
    fn changes_by_a_second_instance_are_not_overwritten() {
        let (fixture, tree) = (Fixture::new(), full_tree());
        let (mut first, mut second) = (fixture.file(), fixture.file());
        first.load().unwrap();
        second.load().unwrap();
        first.save(&tree).unwrap();
        let refused = second.save(&Tree::default());
        assert!(matches!(refused, Err(StorageError::ChangedOnDisk { .. })));
        assert_eq!(second.load(), Ok(tree.clone()));
        second.save(&Tree::default()).unwrap();
        fs::remove_file(fixture.path()).unwrap();
        assert!(second.save(&tree).is_err());
    }

    #[test]
    fn a_failed_save_leaves_the_file_alone() {
        let (fixture, tree) = (Fixture::new(), full_tree());
        let mut file = fixture.file();
        file.load().unwrap();
        file.save(&tree).unwrap();
        let folder = fixture.path().parent().unwrap().to_owned();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
        let result = file.save(&Tree::default());
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(result, Err(StorageError::Unwritable { .. })));
        assert_eq!(fixture.file().load(), Ok(tree.clone()));
        // And works again afterward.
        file.save(&Tree::default()).unwrap();
    }

    #[tokio::test]
    async fn window_state_from_before_the_size_was_saved() {
        let folder = tempfile::tempdir().unwrap();
        let text =
            "version = 1\n[window]\ntree_width = 300\nlocal_closed = true\nopen_folders = []\n";
        fs::write(folder.path().join("settings.toml"), text).unwrap();
        let handle = tokio::runtime::Handle::current();
        let storage = Storage::new(handle, Some(folder.path().into()), None);
        let expected = WindowState {
            tree_width: Some(300),
            local_closed: true,
            ..WindowState::default()
        };
        assert_eq!(storage.load_window().await, Ok(expected));
    }

    #[tokio::test]
    async fn window_state_round_trip() {
        let fixture = Fixture::new();
        let folder = fixture.folder.path().join("ropewalk");
        let storage = Storage::new(
            tokio::runtime::Handle::current(),
            Some(folder.clone()),
            None,
        );
        assert_eq!(storage.load_window().await, Ok(WindowState::default()));
        let state = WindowState {
            width: Some(1400),
            height: Some(900),
            maximized: true,
            tree_width: Some(400),
            local_closed: true,
            open_folders: [Id::new_v4(), Id::new_v4()].into(),
            closed_servers: [Id::new_v4()].into(),
            open_groups: [GroupPath {
                server: Id::new_v4(),
                steps: vec![("site".into(), "1".into()), ("role".into(), "2".into())],
            }]
            .into(),
        };
        storage.save_window(state.clone()).await.unwrap();
        assert_eq!(storage.load_window().await, Ok(state.clone()));
        // The parts do not overwrite each other.
        let vault = VaultSettings {
            lock_after_minutes: 0,
        };
        assert_eq!(
            storage.load_vault_settings().await,
            Ok(VaultSettings::default())
        );
        storage.save_vault_settings(vault.clone()).await.unwrap();
        assert_eq!(storage.load_window().await, Ok(state.clone()));
        storage.save_window(state.clone()).await.unwrap();
        assert_eq!(storage.load_vault_settings().await, Ok(vault));
        let bar = CommandBarSettings { height: Some(150) };
        storage.save_command_bar(bar.clone()).await.unwrap();
        storage.save_window(state.clone()).await.unwrap();
        assert_eq!(storage.load_command_bar().await, Ok(bar));
        assert_eq!(storage.load_window().await, Ok(state.clone()));
        let text = "version = 1\n[log]\ntimestamps = true\n";
        fs::write(folder.join("settings.toml"), text).unwrap();
        storage.save_window(state.clone()).await.unwrap();
        let log = storage.load_app_settings().await.unwrap().log;
        assert!(log.timestamps);
        assert_eq!(log.file_name, "{folder}/{name}_{date}_{time}.log");
        fs::write(folder.join("settings.toml"), "version = 9\n").unwrap();
        assert!(storage.save_window(state).await.is_err());
        let none = Storage::new(tokio::runtime::Handle::current(), None, None);
        assert_eq!(none.load_tree().await, Err(StorageError::NoHome));
    }

    #[tokio::test]
    async fn app_settings_are_checked_and_leave_the_rest_alone() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.toml");
        let handle = tokio::runtime::Handle::current();
        let storage = Storage::new(handle, Some(folder.path().into()), None);
        let settings = storage.load_app_settings().await.unwrap();
        assert_eq!(settings, AppSettings::default());
        assert_eq!(settings.terminal.scrollback_lines, 10_000);
        assert!(settings.terminal.confirm_paste);

        // A file from before these settings existed
        let old = "version = 1\n[window]\ntree_width = 300\n[vault]\nlock_after_minutes = 5\n\
                   [terminal]\ncolor_scheme = \"high-contrast\"\n";
        fs::write(&path, old).unwrap();
        let mut expected = storage.load_app_settings().await.unwrap();
        assert_eq!(expected.terminal.color_scheme, Scheme::BlackAndWhite);
        assert_eq!(expected.appearance.theme, Theme::System);
        assert!(!expected.appearance.audio_bell);
        let changed = storage
            .edit_app_settings(|settings| {
                settings.appearance.theme = Theme::Dark;
                settings.appearance.audio_bell = true;
                settings.terminal.font = Some("Monospace 14".into());
                settings.terminal.confirm_paste = false;
            })
            .await;
        expected.appearance.theme = Theme::Dark;
        expected.appearance.audio_bell = true;
        expected.terminal.font = Some("Monospace 14".into());
        expected.terminal.confirm_paste = false;
        assert_eq!(changed, Ok(expected.clone()));
        assert_eq!(storage.load_app_settings().await, Ok(expected.clone()));
        assert_eq!(expected.vault.lock_after_minutes, 5);
        assert_eq!(storage.load_window().await.unwrap().tree_width, Some(300));
        assert_eq!(storage.load_updates().await, Ok(Updates::default()));
        let edit = |updates: &mut Updates| updates.look = Some(false);
        storage.edit_updates(edit).await.unwrap();
        assert_eq!(storage.load_updates().await.unwrap().look, Some(false));
        assert_eq!(storage.load_app_settings().await, Ok(expected.clone()));

        // Values outside the limits are neither saved nor used
        let before = fs::read_to_string(&path).unwrap();
        let bad: [fn(&mut AppSettings); 4] = [
            |s| s.terminal.scrollback_lines = MAX_SCROLLBACK + 1,
            |s| s.terminal.font = Some("x".repeat(MAX_FONT + 1)),
            |s| s.log.file_name = "a\nb".into(),
            |s| s.log.file_name = "x".repeat(MAX_FILE_NAME + 1),
        ];
        for change in bad {
            let result = storage.edit_app_settings(change).await;
            assert!(matches!(result, Err(StorageError::Unwritable { .. })));
            assert_eq!(fs::read_to_string(&path).unwrap(), before);
        }
        for text in [
            "version = 1\n[terminal]\nscrollback_lines = 4000000000\n",
            "version = 1\n[terminal]\nscrollback_lines = -1\n",
            "version = 1\n[appearance]\ntheme = \"pink\"\n",
        ] {
            fs::write(&path, text).unwrap();
            let result = storage.load_app_settings().await;
            assert!(matches!(result, Err(StorageError::Damaged { .. })));
            assert!(storage.edit_app_settings(|_| {}).await.is_err());
            assert!(storage.save_window(WindowState::default()).await.is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn highlight_sets_survive_and_are_protected() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("ropewalk/highlights.toml");
        let mut file = SetsFile::new(path.clone());
        assert!(matches!(
            file.save(vec![]),
            Err(StorageError::NotLoaded { .. })
        ));
        // The included set is there without a file, and can be deleted
        let plain = |sets: Vec<ReadySet>| sets.into_iter().map(|s| s.set).collect::<Vec<_>>();
        let mut sets = plain(file.load().unwrap());
        assert_eq!(sets, [HighlightSet::cisco_ios_xe()]);
        sets[0].name = "My \"set\"".into();
        sets[0].rules[0].pattern = r"^\d+'''\s\[x\]".into();
        file.save(sets.clone()).unwrap();
        assert_eq!(plain(SetsFile::new(path.clone()).load().unwrap()), sets);
        file.save(vec![]).unwrap();
        assert!(SetsFile::new(path.clone()).load().unwrap().is_empty());

        let good = fs::read_to_string(&path).unwrap();
        file.save(sets).unwrap();
        fs::write(&path, &good).unwrap();
        assert!(matches!(
            file.save(vec![]),
            Err(StorageError::ChangedOnDisk { .. })
        ));
        for (text, newer) in [
            ("version = 2\nother = 1", true),
            ("version = 1\n[[set]]\nname = \"x\"", false),
            (
                "version = 1\n[[set]]\nid = \"8f0c52d1-6b1e-4c37-9a44-1d5e70c3b2a6\"\n\
                 name = \"x\"\n[[set.rule]]\npattern = \"(a\"\nregex = true",
                false,
            ),
        ] {
            fs::write(&path, text).unwrap();
            let error = file.load().unwrap_err();
            assert_eq!(
                matches!(error, StorageError::Newer { .. }),
                newer,
                "{error}"
            );
            assert!(file.save(vec![]).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn templates_survive_and_are_protected() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("ropewalk/templates.toml");
        let mut file = TemplatesFile::new(path.clone());
        assert!(matches!(
            file.save(vec![]),
            Err(StorageError::NotLoaded { .. })
        ));
        assert_eq!(file.load(), Ok(vec![]));
        let tree = full_tree();
        let templates: Vec<_> = tree
            .walk(None)
            .into_iter()
            .filter_map(|(id, _)| Template::from_connection(tree.get(id)?))
            .collect();
        assert!(templates.len() > 5);
        file.save(templates.clone()).unwrap();
        assert_eq!(TemplatesFile::new(path.clone()).load(), Ok(templates));
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let good = fs::read_to_string(&path).unwrap();
        let same = vec![Template::empty(), Template::empty()];
        assert!(matches!(
            file.save(same),
            Err(StorageError::Unwritable { .. })
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), good);
        let id = "id = \"8f0c52d1-6b1e-4c37-9a44-1d5e70c3b2a6\"";
        for (text, newer) in [
            ("version = 2\nother = 1".to_owned(), true),
            ("version = 1\n[[template]]\nname = \"x\"".to_owned(), false),
            (
                format!("version = 1\n[[template]]\n{id}\nname = \"x\"\nport = 0"),
                false,
            ),
        ] {
            fs::write(&path, &text).unwrap();
            assert!(matches!(
                file.save(vec![]),
                Err(StorageError::ChangedOnDisk { .. } | StorageError::NotLoaded { .. })
            ));
            let error = file.load().unwrap_err();
            let is_newer = matches!(error, StorageError::Newer { .. });
            assert_eq!(is_newer, newer, "{error}");
            assert!(file.save(vec![]).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }
}
