//! Writing exports and imports, and the copy from before an import.
//!
//! Only the files that an import changes are copied. The copy stays until the
//! next import, so that "Undo import" also works after a restart.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::merge::{Current, Merged, needs_vault};
use super::{
    Contents, Package, Received, TransferError, is_long_enough, receive, seal, write_file,
    write_package,
};
use crate::files::write_private;
use crate::sealed::Cost;
use crate::storage::{
    Storage, StorageError, VERSION, change_app_settings, load_app_settings, plain_reason, read,
    replace, write_text,
};
use crate::tree::Id;
use crate::vault::{Secrets, Status, Vault};

const FOLDER: &str = "before-import";
/// While it is being made.
const NEW: &str = "before-import.new";
/// The one of the last import, until the new import is done.
const OLD: &str = "before-import.old";
const MANIFEST: &str = "manifest.json";

const TREE: &str = "connections.toml";
const TEMPLATES: &str = "templates.toml";
const SETS: &str = "highlights.toml";
const SERVERS: &str = "inventories.toml";
const SETTINGS: &str = "settings.toml";
const VAULT: &str = "vault.bin";

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    files: Vec<Copied>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Copied {
    name: String,
    /// Otherwise there was no such file.
    existed: bool,
    /// Tells whether something else changed the file after the import. Not
    /// there if the import was interrupted.
    after: Option<String>,
}

/// The import that can be undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Undo {
    /// Something was changed since. That would be lost.
    pub is_changed: bool,
}

/// Deletes copies that contain a vault, because they open with the master
/// password of that time.
pub(crate) fn forget_copies(data: &Path) -> Result<(), (PathBuf, io::Error)> {
    for name in [FOLDER, NEW, OLD] {
        let folder = data.join(name);
        if folder.join(VAULT).exists() {
            fs::remove_dir_all(&folder).map_err(|error| (folder.join(VAULT), error))?;
        }
    }
    Ok(())
}

/// Reads and writes on the runtime, never on the thread that calls it.
#[derive(Clone)]
pub struct Transfer {
    storage: Storage,
    vault: Vault,
    cost: Cost,
}

/// The folders with the files.
#[derive(Clone)]
struct Places {
    config: PathBuf,
    data: PathBuf,
}

impl Transfer {
    pub fn new(storage: Storage, vault: Vault) -> Self {
        Self::with_cost(storage, vault, Cost::NORMAL)
    }

    pub(super) fn with_cost(storage: Storage, vault: Vault, cost: Cost) -> Self {
        Self {
            storage,
            vault,
            cost,
        }
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, TransferError> + Send + 'static,
    ) -> Result<T, TransferError> {
        let done = self.storage.runtime().spawn_blocking(work).await;
        done.unwrap_or_else(|_| Err(TransferError::System("Ropewalk is closing".into())))
    }

    fn places(&self) -> Result<Places, TransferError> {
        let data = self.vault.path().and_then(|path| path.parent());
        match (self.storage.folder(), data) {
            (Some(config), Some(data)) => Ok(Places {
                config: config.to_owned(),
                data: data.to_owned(),
            }),
            _ => Err(StorageError::NoHome.into()),
        }
    }

    // Export

    /// Everybody who gets the file can read it. It cannot contain secrets,
    /// because a [`Package`] has no place for them.
    pub async fn export_plain(&self, package: Package, path: PathBuf) -> Result<(), TransferError> {
        self.run(move || write_file(&path, &write_package(&package)?))
            .await
    }

    /// Whether an export can be encrypted with it.
    pub async fn check_passphrase(&self, passphrase: &SecretString) -> Result<(), TransferError> {
        is_long_enough(passphrase)?;
        if self.vault.is_master_password(passphrase.clone()).await? {
            return Err(TransferError::MasterPassword);
        }
        Ok(())
    }

    pub async fn export_encrypted(
        &self,
        contents: Contents,
        passphrase: SecretString,
        path: PathBuf,
    ) -> Result<(), TransferError> {
        self.check_passphrase(&passphrase).await?;
        let cost = self.cost;
        self.run(move || write_file(&path, &seal(&contents, &passphrase, cost)?))
            .await
    }

    // Import

    pub async fn receive(&self, path: PathBuf) -> Result<Received, TransferError> {
        self.run(move || receive(&path)).await
    }

    /// Decrypts and checks the content. Nothing is changed.
    pub async fn open(
        &self,
        received: Received,
        passphrase: Option<SecretString>,
    ) -> Result<Contents, TransferError> {
        self.run(move || received.open(passphrase.as_ref())).await
    }

    /// The secrets to compare an import with. `None` while the vault is locked.
    pub fn secrets(&self) -> Option<Secrets> {
        match self.vault.status() {
            Status::Missing => Some(Secrets::default()),
            Status::Locked | Status::Open => self.vault.secrets(),
        }
    }

    /// Whether the vault has to be opened, or created, for this import.
    pub fn needs_vault(&self, contents: &Contents, current: &Current) -> bool {
        match self.vault.status() {
            Status::Open => false,
            Status::Locked => needs_vault(contents, current),
            Status::Missing => !contents.secrets.is_empty(),
        }
    }

    /// Copies the files, then writes the new ones. If one of them cannot be
    /// written, all are put back. The caller has to load them again.
    pub async fn import(&self, merged: Merged) -> Result<(), TransferError> {
        let places = self.places()?;
        let package = &merged.package;
        let names: Vec<_> = [
            (VAULT, merged.secrets.is_some()),
            (SETS, package.sets.is_some()),
            (TREE, package.tree.is_some()),
            (TEMPLATES, package.templates.is_some()),
            (SERVERS, package.servers.is_some()),
            (SETTINGS, package.settings.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, is_changed)| is_changed.then_some(name))
        .collect();
        let copied = places.clone();
        self.run(move || copied.copy(&names)).await?;
        let written = self.write(merged).await;
        let Err(error) = written else {
            return self
                .run(move || {
                    places.finish();
                    Ok(())
                })
                .await;
        };
        let back = places.clone();
        let result = self.run(move || back.put_back()).await;
        let vault = self.vault.read_again().await.map_err(TransferError::from);
        match result.and(vault) {
            Ok(()) => {
                self.run(move || {
                    places.discard();
                    Ok(())
                })
                .await?;
                Err(error)
            }
            Err(problem) => Err(TransferError::HalfDone {
                reason: error.to_string(),
                problem: problem.to_string(),
            }),
        }
    }

    async fn write(&self, merged: Merged) -> Result<(), TransferError> {
        let Merged {
            package, secrets, ..
        } = merged;
        if let Some(secrets) = secrets {
            self.vault.put(secrets).await?;
        }
        if let Some(sets) = package.sets {
            self.storage.save_highlights(sets).await?;
        }
        if let Some(tree) = package.tree {
            self.storage.save_tree(tree.into()).await?;
        }
        if let Some(templates) = package.templates {
            self.storage.save_templates(templates).await?;
        }
        if let Some(servers) = package.servers {
            self.storage.save_servers(servers).await?;
        }
        if let Some(settings) = package.settings {
            self.storage.save_app_settings(settings).await?;
        }
        Ok(())
    }

    // Logins of single entries

    /// Removes the logins from the vault that belonged to an entry which is
    /// gone. `in_use` are those that must stay. The files are searched as well:
    /// a second Ropewalk may have changed them, and "Undo import" brings back
    /// older ones. Does nothing while the vault is locked.
    pub async fn forget_unused_logins(&self, in_use: BTreeSet<Id>) -> Result<usize, TransferError> {
        let mut unused = self.vault.own_logins().unwrap_or_default();
        unused.retain(|id| !in_use.contains(id));
        if unused.is_empty() {
            return Ok(0);
        }
        let places = self.places()?;
        let unused = self
            .run(move || {
                let copies = [FOLDER, NEW, OLD].map(|name| places.data.join(name));
                for folder in copies.iter().chain([&places.config]) {
                    for name in [TREE, TEMPLATES, SERVERS] {
                        let content = read(&folder.join(name))?.unwrap_or_default();
                        // As text, so that it also works for damaged files.
                        let text = String::from_utf8_lossy(&content);
                        let text = text.to_lowercase().replace('-', "");
                        unused.retain(|id| !text.contains(&id.simple().to_string()));
                    }
                }
                Ok(unused)
            })
            .await?;
        let count = unused.len();
        if count > 0 {
            self.vault.remove_own(unused).await?;
        }
        Ok(count)
    }

    // Undo

    /// `None` if there is no import that can be undone.
    pub async fn can_undo(&self) -> Option<Undo> {
        let places = self.places().ok()?;
        let manifest = self.run(move || {
            let manifest = places.manifest()?;
            let mut files = manifest.files.iter();
            let is_changed = files.any(|file| file.after != places.digest(&file.name));
            Ok(Undo { is_changed })
        });
        manifest.await.ok()
    }

    /// Puts the files from before the last import back. The caller has to load
    /// them again, also after an error.
    pub async fn undo(&self) -> Result<(), TransferError> {
        let places = self.places()?;
        let back = places.clone();
        self.run(move || back.put_back()).await?;
        self.vault.read_again().await?;
        self.run(move || {
            let folder = places.data.join(FOLDER);
            fs::remove_dir_all(&folder).map_err(|error| unwritable(&folder, &error))
        })
        .await
    }
}

fn unwritable(path: &Path, error: &io::Error) -> TransferError {
    TransferError::File(StorageError::Unwritable {
        path: path.to_owned(),
        reason: plain_reason(error),
    })
}

/// Also if there is none.
fn remove_folder(path: &Path) -> Result<(), TransferError> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(unwritable(path, &e)),
        _ => Ok(()),
    }
}

/// Also if there is none.
fn rename(from: &Path, to: &Path) -> Result<(), TransferError> {
    match fs::rename(from, to) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(unwritable(to, &e)),
        _ => Ok(()),
    }
}

impl Places {
    fn path(&self, name: &str) -> PathBuf {
        match name {
            VAULT => self.data.join(name),
            _ => self.config.join(name),
        }
    }

    fn copy(&self, names: &[&str]) -> Result<(), TransferError> {
        let [folder, new, old] = [FOLDER, NEW, OLD].map(|name| self.data.join(name));
        remove_folder(&new)?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&new)
            .map_err(|error| unwritable(&new, &error))?;
        let mut files = Vec::new();
        for name in names {
            let content = read(&self.path(name))?;
            if let Some(content) = &content {
                let copy = new.join(name);
                write_private(&copy, content).map_err(|e| unwritable(&copy, &e))?;
            }
            files.push(Copied {
                name: (*name).to_owned(),
                existed: content.is_some(),
                after: None,
            });
        }
        write_manifest(&new, files)?;
        remove_folder(&old)?;
        rename(&folder, &old)?;
        rename(&new, &folder)
    }

    fn manifest(&self) -> Result<Manifest, TransferError> {
        let bytes = read(&self.data.join(FOLDER).join(MANIFEST))?;
        let bytes = bytes.ok_or(TransferError::NothingToUndo)?;
        let manifest: Option<Manifest> = serde_json::from_slice(&bytes).ok();
        let is_known = |file: &Copied| {
            [TREE, TEMPLATES, SETS, SERVERS, SETTINGS, VAULT].contains(&file.name.as_str())
        };
        manifest
            .filter(|m| m.version <= VERSION && m.files.iter().all(is_known))
            .ok_or(TransferError::NothingToUndo)
    }

    /// After a successful import. A problem here only means that undoing it
    /// asks once more than needed.
    fn finish(&self) {
        let finish = || {
            let mut files = self.manifest()?.files;
            for file in &mut files {
                file.after = self.digest(&file.name);
            }
            write_manifest(&self.data.join(FOLDER), files)?;
            remove_folder(&self.data.join(OLD))
        };
        if let Err(error) = finish() {
            tracing::warn!("the copy from before the import is not complete: {error}");
        }
    }

    /// After a failed import: the import before that one can be undone again.
    fn discard(&self) {
        let [folder, old] = [FOLDER, OLD].map(|name| self.data.join(name));
        if let Err(error) = remove_folder(&folder).and_then(|()| rename(&old, &folder)) {
            tracing::warn!("the copy of a failed import could not be removed: {error}");
        }
    }

    /// Of the content now. In the settings, only what an import can change
    /// counts. `None` if it cannot be read.
    fn digest(&self, name: &str) -> Option<String> {
        let path = self.path(name);
        let content = match name {
            SETTINGS => write_text(&path, &load_app_settings(&path).ok()?).ok()?,
            _ => read(&path).ok()?.unwrap_or_default(),
        };
        Some(data_encoding::HEXLOWER.encode(&Sha1::digest(&content)))
    }

    fn put_back(&self) -> Result<(), TransferError> {
        let manifest = self.manifest()?;
        let mut contents = Vec::new();
        // All of them first, so that a problem changes nothing.
        for file in &manifest.files {
            let path = self.path(&file.name);
            self.check_version(&file.name)?;
            let copy = self.data.join(FOLDER).join(&file.name);
            let content = read(&copy)?;
            if content.is_some() != file.existed {
                return Err(StorageError::Damaged {
                    path: copy,
                    reason: "it is missing".into(),
                }
                .into());
            }
            contents.push((file.name.as_str(), path, copy, content));
        }
        for (name, path, copy, content) in contents {
            match content {
                // The other parts, for example the width of the tree, stay.
                _ if name == SETTINGS => change_app_settings(&path, load_app_settings(&copy)?)?,
                Some(content) => replace(&path, &content, |_| Ok(()))?,
                None => {
                    let mut backup = path.clone().into_os_string();
                    backup.push(".bak");
                    rename(&path, Path::new(&backup))?;
                }
            }
        }
        Ok(())
    }

    /// A file from a newer version is never replaced.
    fn check_version(&self, name: &str) -> Result<(), TransferError> {
        #[derive(Deserialize)]
        struct Header {
            version: u32,
        }
        let path = self.path(name);
        if name == VAULT {
            return Ok(());
        }
        let bytes = read(&path)?.unwrap_or_default();
        let header: Option<Header> = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| toml::from_str(text).ok());
        match header {
            Some(Header { version }) if version > VERSION => {
                Err(StorageError::Newer { path, version }.into())
            }
            _ => Ok(()),
        }
    }
}

fn write_manifest(folder: &Path, files: Vec<Copied>) -> Result<(), TransferError> {
    let path = folder.join(MANIFEST);
    let manifest = Manifest {
        version: VERSION,
        files,
    };
    let bytes = serde_json::to_vec(&manifest)
        .map_err(|error| unwritable(&path, &io::Error::other(error)))?;
    write_private(&path, &bytes).map_err(|error| unwritable(&path, &error))
}
