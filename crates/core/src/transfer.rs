//! Export and import of the configuration.
//!
//! [`Package`] has no place for a secret, and only that can be written
//! without encryption.

mod copies;
mod merge;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroizing;

use crate::files::write_private;
use crate::highlight::{HighlightSet, compile_sets};
use crate::inventory::{self, Server};
use crate::sealed::{self, Cost, Key, Marker, SealError};
use crate::settings::{Jump, Login, Settings};
use crate::storage::{
    AppSettings, ConnectionEntry, FolderEntry, StorageError, TreeContent, VERSION, parse,
    plain_reason, read, write_text,
};
use crate::template::{self, Template};
use crate::tree::{Id, Tree};
use crate::vault::{Secrets, VaultError, read_content, write_content};

pub(crate) use copies::forget_copies;
pub use copies::{Transfer, Undo};
pub use merge::{
    Change, Choice, CommandsAt, CommandsPlace, Current, Decisions, Entry, Key as EntryKey, Merged,
    Part, Plan, State,
};

const MARKER: &Marker = b"Ropewalk export\0";
/// The first line of an export that is not encrypted.
const FORMAT: &str = "ropewalk-export";
pub const MIN_PASSPHRASE: usize = 12;
/// Endings of the file names.
pub const ENCRYPTED: &str = "ropewalk";
pub const PLAIN: &str = "toml";

/// The texts are shown to the user as they are and never contain a secret.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransferError {
    #[error("The passphrase needs at least {MIN_PASSPHRASE} characters.")]
    ShortPassphrase,
    #[error("Choose another passphrase, not the master password of the vault.")]
    MasterPassword,
    #[error("The file could not be opened. Either the passphrase is wrong, or it is damaged.")]
    NotOpened,
    #[error("This is not an export of Ropewalk, or it is damaged.")]
    NotAnExport,
    #[error(
        "This file was written by a newer version of Ropewalk (file version {0}). Nothing was \
         imported."
    )]
    Newer(u32),
    #[error("This file is damaged: {0}. Nothing was imported.")]
    Damaged(String),
    #[error("The import does not fit: {0}")]
    DoesNotFit(String),
    #[error("The export cannot be written: {0}.")]
    System(String),
    #[error("{0}")]
    File(#[from] StorageError),
    #[error("{0}")]
    Vault(#[from] VaultError),
    #[error("There is no import that can be undone.")]
    NothingToUndo,
    #[error(
        "The import failed: {reason}\n\nThe files from before could not be put back: {problem}\n\n\
         “Undo import” in the File menu tries it again."
    )]
    HalfDone { reason: String, problem: String },
}

/// What to export. `None` means that this kind is not included.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Package {
    pub tree: Option<Tree>,
    pub templates: Option<Vec<Template>>,
    pub sets: Option<Vec<HighlightSet>>,
    pub servers: Option<Vec<Server>>,
    pub settings: Option<AppSettings>,
}

/// What an import file contains, already checked.
#[derive(Debug, Clone, Default)]
pub struct Contents {
    pub package: Package,
    pub secrets: Secrets,
}

/// These items with everything inside. The folders around them come along,
/// because settings are inherited from them, but nothing else in those.
pub fn part_of_tree(tree: &Tree, ids: &[Id]) -> Tree {
    let mut wanted = BTreeSet::new();
    for id in tree.outermost(ids) {
        wanted.insert(id);
        wanted.extend(tree.folders_above(id));
        wanted.extend(tree.walk(Some(id)).into_iter().map(|(id, _)| id));
    }
    let items = tree.walk(None).into_iter().filter_map(|(id, _)| {
        let item = wanted.contains(&id).then(|| tree.get(id))??;
        Some((id, item.clone()))
    });
    // Cannot fail: it is a part of a valid tree, with all folders around.
    Tree::from_items(items).unwrap_or_default()
}

impl Package {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn all_settings(&self) -> impl Iterator<Item = &Settings> {
        let tree = self.tree.iter().flat_map(|tree| {
            let ids = tree.walk(None).into_iter();
            ids.filter_map(|(id, _)| Some(&tree.get(id)?.settings))
        });
        let templates = self.templates.iter().flatten().map(|t| &t.settings);
        let servers = self.servers.iter().flatten();
        let servers = servers.flat_map(Server::all_settings);
        tree.chain(templates).chain(servers)
    }

    /// The credentials that something in here uses, also those that belong to
    /// one entry.
    pub fn used_credentials(&self) -> BTreeSet<Id> {
        let logins = self.all_settings().filter_map(|s| s.login.as_ref());
        logins.filter_map(Login::credential).collect()
    }

    /// Names of the entries that use this credential themselves.
    fn users_of(&self, credential: Id) -> Vec<String> {
        let tree = self.tree.iter().flat_map(|tree| {
            let ids = tree.uses_of_credential(credential).into_iter();
            ids.filter_map(|id| Some(tree.get(id)?.name.clone()))
        });
        let servers = self.servers.iter().flatten();
        let servers = servers.flat_map(|server| server.uses(|s| s.uses_credential(credential)));
        tree.chain(servers).collect()
    }

    /// The jump hosts that something in here uses, but that are not included.
    pub fn missing_jumps(&self) -> BTreeSet<Id> {
        let is_there = |id: &Id| self.tree.as_ref().is_some_and(|t| t.get(*id).is_some());
        let jumps = self.all_settings().filter_map(|s| s.jump);
        let hosts = jumps.filter_map(Jump::host);
        hosts.filter(|id| !is_there(id)).collect()
    }
}

// The file

/// Says which kinds are included, so that "none at all" is not the same as
/// "not included".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Included {
    Connections,
    Templates,
    HighlightSets,
    Servers,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileContent {
    format: String,
    version: u32,
    includes: Vec<Included>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<AppSettings>,
    #[serde(default, rename = "folder", skip_serializing_if = "Vec::is_empty")]
    folders: Vec<FolderEntry>,
    #[serde(default, rename = "connection", skip_serializing_if = "Vec::is_empty")]
    connections: Vec<ConnectionEntry>,
    #[serde(default, rename = "template", skip_serializing_if = "Vec::is_empty")]
    templates: Vec<Template>,
    #[serde(default, rename = "set", skip_serializing_if = "Vec::is_empty")]
    sets: Vec<HighlightSet>,
    #[serde(default, rename = "server", skip_serializing_if = "Vec::is_empty")]
    servers: Vec<Server>,
}

#[derive(Deserialize)]
struct Format {
    format: String,
}

impl FileContent {
    fn new(package: &Package) -> Self {
        let tree = package.tree.as_ref();
        let includes = [
            tree.map(|_| Included::Connections),
            package.templates.as_ref().map(|_| Included::Templates),
            package.sets.as_ref().map(|_| Included::HighlightSets),
            package.servers.as_ref().map(|_| Included::Servers),
        ];
        let tree = TreeContent::new(tree.unwrap_or(&Tree::default()));
        Self {
            format: FORMAT.into(),
            version: VERSION,
            includes: includes.into_iter().flatten().collect(),
            settings: package.settings.clone(),
            folders: tree.folders,
            connections: tree.connections,
            templates: package.templates.clone().unwrap_or_default(),
            sets: package.sets.clone().unwrap_or_default(),
            servers: package.servers.clone().unwrap_or_default(),
        }
    }

    /// Nothing from outside is used before it was checked like our own files.
    fn into_package(self) -> Result<Package, String> {
        let has = |kind| self.includes.contains(&kind);
        let left_out = |kind, is_empty: bool| !has(kind) && !is_empty;
        if left_out(
            Included::Connections,
            self.folders.is_empty() && self.connections.is_empty(),
        ) || left_out(Included::Templates, self.templates.is_empty())
            || left_out(Included::HighlightSets, self.sets.is_empty())
            || left_out(Included::Servers, self.servers.is_empty())
        {
            return Err("its list of contents is wrong".into());
        }
        template::check_all(&self.templates).map_err(|error| error.to_string())?;
        compile_sets(self.sets.clone()).map_err(|error| error.to_string())?;
        inventory::check_all(&self.servers).map_err(|error| error.to_string())?;
        if let Some(problem) = self.settings.as_ref().and_then(AppSettings::problem) {
            return Err(problem.into());
        }
        let [connections, templates, sets, servers] = [
            Included::Connections,
            Included::Templates,
            Included::HighlightSets,
            Included::Servers,
        ]
        .map(has);
        let tree = TreeContent {
            version: VERSION,
            folders: self.folders,
            connections: self.connections,
        };
        let tree = tree.into_tree().map_err(|error| error.to_string())?;
        Ok(Package {
            tree: connections.then_some(tree),
            templates: templates.then_some(self.templates),
            sets: sets.then_some(self.sets),
            servers: servers.then_some(self.servers),
            settings: self.settings,
        })
    }
}

fn write_package(package: &Package) -> Result<Vec<u8>, TransferError> {
    Ok(write_text(Path::new("export"), &FileContent::new(package))?)
}

fn read_package(bytes: &[u8]) -> Result<Package, TransferError> {
    // First on its own: any other file is not a damaged export.
    let format: Option<Format> = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| toml::from_str(text).ok());
    if format.is_none_or(|format| format.format != FORMAT) {
        return Err(TransferError::NotAnExport);
    }
    let content: FileContent = parse(Path::new(""), bytes).map_err(|error| match error {
        StorageError::Newer { version, .. } => TransferError::Newer(version),
        StorageError::Damaged { reason, .. } => TransferError::Damaged(reason),
        other => TransferError::File(other),
    })?;
    content
        .into_package()
        .map_err(|reason| TransferError::Damaged(reason.trim_end_matches('.').to_owned()))
}

/// What is encrypted: length of the package, the package, and the secrets as
/// in the vault.
fn write_contents(contents: &Contents) -> Result<Zeroizing<Vec<u8>>, TransferError> {
    let package = write_package(&contents.package)?;
    let secrets = write_content(&contents.secrets)?;
    // Enough room from the start, so that no copy is left behind by growing.
    let mut all = Zeroizing::new(Vec::with_capacity(8 + package.len() + secrets.len()));
    all.extend_from_slice(&(package.len() as u64).to_le_bytes());
    all.extend_from_slice(&package);
    all.extend_from_slice(&secrets);
    Ok(all)
}

fn read_contents(bytes: &[u8]) -> Result<Contents, TransferError> {
    let damaged = || TransferError::Damaged("its content is not readable".into());
    let (length, rest) = bytes.split_first_chunk::<8>().ok_or_else(damaged)?;
    let length = usize::try_from(u64::from_le_bytes(*length)).map_err(|_| damaged())?;
    let (package, secrets) = rest.split_at_checked(length).ok_or_else(damaged)?;
    let package = read_package(package)?;
    let secrets = read_content(secrets).ok_or_else(damaged)?;
    let is_known = |id: &Id| package.servers.iter().flatten().any(|s| s.id == *id);
    if !secrets.tokens.keys().all(is_known) {
        return Err(TransferError::Damaged(
            "it has a token for an unknown server".into(),
        ));
    }
    Ok(Contents { package, secrets })
}

fn explain(error: SealError) -> TransferError {
    match error {
        SealError::NotOpened => TransferError::NotOpened,
        SealError::Newer(version) => TransferError::Newer(version),
        SealError::OtherFormat => TransferError::NotAnExport,
        SealError::BadHeader => TransferError::Damaged(error.to_string()),
        SealError::NoMemory | SealError::NoRandom => TransferError::System(error.to_string()),
    }
}

fn is_long_enough(passphrase: &SecretString) -> Result<(), TransferError> {
    if passphrase.expose_secret().chars().count() < MIN_PASSPHRASE {
        return Err(TransferError::ShortPassphrase);
    }
    Ok(())
}

/// The only way to export secrets.
fn seal(
    contents: &Contents,
    passphrase: &SecretString,
    cost: Cost,
) -> Result<Vec<u8>, TransferError> {
    is_long_enough(passphrase)?;
    let bytes = write_contents(contents)?;
    let key = Key::new(passphrase, cost).map_err(explain)?;
    key.seal(MARKER, &bytes).map_err(explain)
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), TransferError> {
    write_private(path, bytes).map_err(|error| {
        TransferError::File(StorageError::Unwritable {
            path: path.to_owned(),
            reason: plain_reason(&error),
        })
    })
}

/// A file to import that was read, but maybe not decrypted.
#[derive(Clone)]
pub struct Received(Vec<u8>);

impl Received {
    pub fn is_encrypted(&self) -> bool {
        self.0.starts_with(MARKER)
    }

    fn open(&self, passphrase: Option<&SecretString>) -> Result<Contents, TransferError> {
        match passphrase {
            Some(passphrase) => {
                let (_, bytes) = sealed::open(MARKER, &self.0, passphrase).map_err(explain)?;
                read_contents(&bytes)
            }
            None => Ok(Contents {
                package: read_package(&self.0)?,
                secrets: Secrets::default(),
            }),
        }
    }
}

fn receive(path: &Path) -> Result<Received, TransferError> {
    let bytes = read(path)?.ok_or_else(|| StorageError::Unreadable {
        path: PathBuf::from(path),
        reason: "it does not exist".into(),
    })?;
    Ok(Received(bytes))
}

#[cfg(test)]
mod tests;
