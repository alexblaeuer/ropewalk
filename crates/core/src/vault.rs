//! The encrypted vault with the credentials.
//!
//! While it is open, the key and the credentials are kept in memory, but not
//! the master password. Locking wipes them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::address::{AddressError, check_user};
use crate::inventory::{ServerError, check_token};
use crate::sealed::{self, Cost, Key, Marker, SealError};
use crate::storage::{StorageError, plain_reason, read, replace};
use crate::text::is_plain;
use crate::transfer::forget_copies;
use crate::tree::Id;

const MARKER: &Marker = b"Ropewalk vault\n\0";
pub const MIN_PASSWORD: usize = 10;
const MAX_NAME: usize = 200;
const MAX_SECRET: usize = 10_000;

/// The texts are shown to the user as they are and never contain a secret.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VaultError {
    #[error(
        "The vault could not be opened. Either the master password is wrong, or {} is damaged.",
        path.display()
    )]
    NotOpened { path: PathBuf },
    #[error("The current master password is wrong.")]
    WrongPassword,
    #[error("The master password needs at least {MIN_PASSWORD} characters.")]
    ShortPassword,
    #[error("The vault is locked.")]
    Locked,
    #[error("The API token of this server is not in the vault. Enter it again.")]
    NoToken,
    #[error("{0}")]
    Token(ServerError),
    #[error("There is no vault yet.")]
    Missing,
    #[error("There is a vault already.")]
    Exists,
    #[error("This credential no longer exists.")]
    NoCredential,
    #[error(
        "The vault was changed by another program, perhaps a second Ropewalk. Your change was not \
         saved, and the vault was locked. Unlock it and try again."
    )]
    ChangedOnDisk,
    #[error(
        "The master password was changed, but the backup {} could not be deleted: {reason}. It \
         still opens with the old password. Delete it yourself.",
        path.display()
    )]
    OldBackup { path: PathBuf, reason: String },
    #[error("The vault cannot be used: {0}.")]
    System(String),
    #[error("{0}")]
    File(StorageError),

    #[error("Enter a name.")]
    NoName,
    #[error("The name is too long or contains characters that are not allowed.")]
    BadName,
    #[error("Enter a user name.")]
    NoUser,
    #[error("{0}")]
    User(AddressError),
    #[error("Enter a password.")]
    NoPassword,
    #[error("Enter the full path of the key file.")]
    BadKeyFile,
    #[error("The password or passphrase is too long.")]
    LongSecret,
}

// Credentials

#[derive(Clone)]
pub enum Secret {
    Password(SecretString),
    /// The key itself stays in its file.
    KeyFile {
        path: String,
        passphrase: Option<SecretString>,
    },
}

#[derive(Clone)]
pub struct Credential {
    /// Empty if it belongs to one entry.
    pub name: String,
    pub user: String,
    pub secret: Secret,
    /// It was entered for one entry and is not offered to others.
    pub is_own: bool,
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential(..)")
    }
}

impl Drop for Credential {
    fn drop(&mut self) {
        self.name.zeroize();
        self.user.zeroize();
        if let Secret::KeyFile { path, .. } = &mut self.secret {
            path.zeroize();
        }
    }
}

impl Credential {
    pub fn check(&self) -> Result<(), VaultError> {
        if self.is_own && !self.name.is_empty() {
            return Err(VaultError::BadName);
        }
        if !self.is_own && self.name.trim().is_empty() {
            return Err(VaultError::NoName);
        }
        if self.name.chars().count() > MAX_NAME || !is_plain(&self.name) {
            return Err(VaultError::BadName);
        }
        check_user(&self.user).map_err(|error| match error {
            AddressError::MissingUser => VaultError::NoUser,
            other => VaultError::User(other),
        })?;
        let secret = match &self.secret {
            Secret::Password(password) => {
                if password.expose_secret().is_empty() {
                    return Err(VaultError::NoPassword);
                }
                Some(password)
            }
            Secret::KeyFile { path, passphrase } => {
                if !path.starts_with('/') || path.len() > 4096 || !is_plain(path) {
                    return Err(VaultError::BadKeyFile);
                }
                passphrase.as_ref()
            }
        };
        if secret.is_some_and(|secret| secret.expose_secret().len() > MAX_SECRET) {
            return Err(VaultError::LongSecret);
        }
        Ok(())
    }
}

type Credentials = BTreeMap<Id, Arc<Credential>>;

/// Everything that is encrypted.
#[derive(Clone, Default)]
pub struct Secrets {
    pub(crate) credentials: Credentials,
    /// API tokens, by the ID of the inventory server.
    pub(crate) tokens: BTreeMap<Id, SecretString>,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secrets(..)")
    }
}

impl Secrets {
    pub fn is_empty(&self) -> bool {
        self.credentials.is_empty() && self.tokens.is_empty()
    }

    pub fn credentials(&self) -> usize {
        self.credentials.len()
    }

    pub fn tokens(&self) -> usize {
        self.tokens.len()
    }

    /// The key files that the credentials refer to. They are never exported.
    pub fn key_files(&self) -> Vec<String> {
        let paths = self.credentials.values().filter_map(|c| match &c.secret {
            Secret::KeyFile { path, .. } => Some(path.clone()),
            Secret::Password(_) => None,
        });
        paths.collect::<BTreeSet<_>>().into_iter().collect()
    }
}

/// Whether both are the same, with all their secrets.
pub(crate) fn is_same_credential(a: &Credential, b: &Credential) -> bool {
    a.name == b.name
        && a.user == b.user
        && a.is_own == b.is_own
        && is_same_secret(&a.secret, &b.secret)
}

pub(crate) fn is_same_secret(a: &Secret, b: &Secret) -> bool {
    match (a, b) {
        (Secret::Password(a), Secret::Password(b)) => a.expose_secret() == b.expose_secret(),
        (
            Secret::KeyFile { path, passphrase },
            Secret::KeyFile {
                path: other_path,
                passphrase: other,
            },
        ) => {
            path == other_path
                && passphrase.as_ref().map(ExposeSecret::expose_secret)
                    == other.as_ref().map(ExposeSecret::expose_secret)
        }
        _ => false,
    }
}

// Content of the file. Plain fields only: with tagged enums, serde would keep
// copies of the secrets while reading.

#[derive(Serialize)]
struct ContentRef<'a> {
    credentials: Vec<EntryRef<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tokens: Vec<TokenRef<'a>>,
}

#[derive(Serialize)]
struct TokenRef<'a> {
    server: Id,
    token: &'a str,
}

#[derive(Serialize)]
struct EntryRef<'a> {
    id: Id,
    name: &'a str,
    user: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_file: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    passphrase: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    own: bool,
}

impl EntryRef<'_> {
    /// An upper limit: escaped, a byte becomes six characters at most.
    fn max_size(&self) -> usize {
        let texts = [
            Some(self.name),
            Some(self.user),
            self.password,
            self.key_file,
            self.passphrase,
        ];
        200 + 6 * texts.into_iter().flatten().map(str::len).sum::<usize>()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    credentials: Vec<Entry>,
    #[serde(default)]
    tokens: Vec<TokenEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenEntry {
    server: Id,
    token: Text,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: Id,
    name: String,
    user: String,
    password: Option<Text>,
    key_file: Option<String>,
    passphrase: Option<Text>,
    #[serde(default)]
    own: bool,
}

/// Wiped also when reading stops half-way.
#[derive(Deserialize)]
#[serde(transparent)]
struct Text(String);

impl Drop for Text {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

pub(crate) fn write_content(secrets: &Secrets) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let entries: Vec<_> = secrets
        .credentials
        .iter()
        .map(|(id, credential)| {
            let (password, key_file, passphrase) = match &credential.secret {
                Secret::Password(password) => (Some(password.expose_secret()), None, None),
                Secret::KeyFile { path, passphrase } => (
                    None,
                    Some(path.as_str()),
                    passphrase.as_ref().map(ExposeSecret::expose_secret),
                ),
            };
            EntryRef {
                id: *id,
                name: &credential.name,
                user: &credential.user,
                password,
                key_file,
                passphrase,
                own: credential.is_own,
            }
        })
        .collect();
    // Enough room from the start, so that no copy is left behind by growing.
    let tokens: Vec<_> = secrets
        .tokens
        .iter()
        .map(|(server, token)| TokenRef {
            server: *server,
            token: token.expose_secret(),
        })
        .collect();
    let size = 100
        + entries.iter().map(EntryRef::max_size).sum::<usize>()
        + tokens
            .iter()
            .map(|t| 100 + 6 * t.token.len())
            .sum::<usize>();
    let mut content = Zeroizing::new(Vec::with_capacity(size));
    let written = serde_json::to_writer(
        &mut *content,
        &ContentRef {
            credentials: entries,
            tokens,
        },
    );
    written.map_err(|_| VaultError::System("its content could not be written".into()))?;
    Ok(content)
}

/// `None` if the content is not what we write.
pub(crate) fn read_content(bytes: &[u8]) -> Option<Secrets> {
    // The error is dropped, because it could quote the content.
    let content: Content = serde_json::from_slice(bytes).ok()?;
    let mut credentials = Credentials::new();
    for entry in content.credentials {
        let secret = |text: Text| SecretString::from(text.0.as_str());
        let credential = Credential {
            name: entry.name,
            user: entry.user,
            secret: match (entry.password, entry.key_file) {
                (Some(password), None) if entry.passphrase.is_none() => {
                    Secret::Password(secret(password))
                }
                (None, Some(path)) => Secret::KeyFile {
                    path,
                    passphrase: entry.passphrase.map(secret),
                },
                _ => return None,
            },
            is_own: entry.own,
        };
        credential.check().ok()?;
        if credentials.insert(entry.id, Arc::new(credential)).is_some() {
            return None;
        }
    }
    let mut tokens = BTreeMap::new();
    for entry in content.tokens {
        let token = SecretString::from(entry.token.0.as_str());
        check_token(&token).ok()?;
        if tokens.insert(entry.server, token).is_some() {
            return None;
        }
    }
    Some(Secrets {
        credentials,
        tokens,
    })
}

// The vault

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Created when the first credential is saved.
    Missing,
    Locked,
    Open,
}

struct Open {
    key: Key,
    secrets: Secrets,
    /// The encrypted file as we know it, to notice changes by others.
    file: Vec<u8>,
}

#[derive(Default)]
struct State {
    exists: bool,
    open: Option<Arc<Open>>,
    /// Counts how often the vault was locked, so that work which was running
    /// meanwhile does not open it again.
    locked: u64,
}

struct Shared {
    path: Option<PathBuf>,
    cost: Cost,
    /// Held for moments only, so that the window can ask at any time.
    state: Mutex<State>,
    /// Held while a file is being read or written.
    work: Mutex<()>,
}

/// Slow work runs on the runtime, never on the thread that calls it.
#[derive(Clone)]
pub struct Vault {
    runtime: tokio::runtime::Handle,
    shared: Arc<Shared>,
}

impl Vault {
    /// Without a folder, every use returns an error.
    pub fn new(runtime: tokio::runtime::Handle, folder: Option<PathBuf>) -> Self {
        Self::with_cost(runtime, folder, Cost::NORMAL)
    }

    pub(crate) fn with_cost(
        runtime: tokio::runtime::Handle,
        folder: Option<PathBuf>,
        cost: Cost,
    ) -> Self {
        let shared = Shared {
            path: folder.map(|folder| folder.join("vault.bin")),
            cost,
            state: Mutex::default(),
            work: Mutex::default(),
        };
        Self {
            runtime,
            shared: Arc::new(shared),
        }
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.shared.path.as_ref()
    }

    pub fn status(&self) -> Status {
        let state = self.shared.state();
        match (&state.open, state.exists) {
            (Some(_), _) => Status::Open,
            (None, true) => Status::Locked,
            (None, false) => Status::Missing,
        }
    }

    /// Wipes the key and the credentials from memory. A session that is just
    /// logging in keeps its credential until that is done.
    pub fn lock(&self) {
        let open = {
            let mut state = self.shared.state();
            state.locked += 1;
            state.open.take()
        };
        drop(open);
    }

    /// The credentials that can be used by every entry, sorted by name. `None` if the vault is not open.
    pub fn list(&self) -> Option<Vec<(Id, Arc<Credential>)>> {
        let open = self.shared.state().open.clone()?;
        let mut list: Vec<_> = open
            .secrets
            .credentials
            .iter()
            .filter(|(_, credential)| !credential.is_own)
            .map(|(id, credential)| (*id, credential.clone()))
            .collect();
        list.sort_by_cached_key(|(_, c)| (c.name.to_lowercase(), c.user.clone()));
        Some(list)
    }

    /// Those that belong to one entry each. `None` if the vault is not open.
    pub fn own_logins(&self) -> Option<BTreeSet<Id>> {
        let open = self.shared.state().open.clone()?;
        let all = open.secrets.credentials.iter();
        let own = all.filter(|(_, credential)| credential.is_own);
        Some(own.map(|(id, _)| *id).collect())
    }

    pub fn get(&self, id: Id) -> Result<Arc<Credential>, VaultError> {
        let state = self.shared.state();
        let open = state.open.as_ref().ok_or(VaultError::Locked)?;
        let credential = open.secrets.credentials.get(&id);
        credential.cloned().ok_or(VaultError::NoCredential)
    }

    /// Finds out whether there is a vault.
    pub async fn look(&self) -> Result<(), VaultError> {
        self.run(|shared| {
            let exists = shared.path()?.try_exists().map_err(|error| {
                VaultError::File(StorageError::Unreadable {
                    path: shared.path.clone().unwrap_or_default(),
                    reason: plain_reason(&error),
                })
            })?;
            shared.state().exists = exists;
            Ok(())
        })
        .await
    }

    pub async fn create(&self, password: SecretString) -> Result<(), VaultError> {
        check_password(&password)?;
        self.run(move |shared| {
            let locked = shared.state().locked;
            let key = Key::new(&password, shared.cost).map_err(|e| shared.explain(e))?;
            let written = shared.write(key, Secrets::default(), None);
            let open = written.map_err(|error| match error {
                VaultError::ChangedOnDisk => VaultError::Exists,
                other => other,
            });
            if matches!(open, Err(VaultError::Exists)) {
                shared.state().exists = true;
            }
            shared.keep(open?, locked);
            Ok(())
        })
        .await
    }

    pub async fn unlock(&self, password: SecretString) -> Result<(), VaultError> {
        self.run(move |shared| {
            let locked = shared.state().locked;
            let Some(file) = read(shared.path()?).map_err(VaultError::File)? else {
                shared.state().exists = false;
                return Err(VaultError::Missing);
            };
            let (key, content) =
                sealed::open(MARKER, &file, &password).map_err(|e| shared.explain(e))?;
            let secrets = read_content(&content).ok_or_else(|| {
                shared.damaged("it was decrypted, but its content is not readable")
            })?;
            let open = Open { key, secrets, file };
            shared.keep(open, locked);
            Ok(())
        })
        .await
    }

    /// Encrypts everything again with a new salt. The backup of the previous
    /// file is deleted, because it opens with the old password.
    pub async fn change_password(
        &self,
        current: SecretString,
        new: SecretString,
    ) -> Result<(), VaultError> {
        check_password(&new)?;
        self.run(move |shared| {
            let (open, locked) = shared.open()?;
            sealed::open(MARKER, &open.file, &current).map_err(|error| match error {
                SealError::NotOpened => VaultError::WrongPassword,
                other => shared.explain(other),
            })?;
            let key = Key::new(&new, shared.cost).map_err(|e| shared.explain(e))?;
            let changed = shared.write(key, open.secrets.clone(), Some(&open.file))?;
            let path = shared.path()?;
            // Before the backup goes, make sure that the new file is good.
            let file = read(path).map_err(VaultError::File)?.unwrap_or_default();
            let readable = changed.key.open(MARKER, &file).ok();
            readable
                .and_then(|content| read_content(&content))
                .ok_or_else(|| shared.damaged("it was not written correctly"))?;
            shared.keep(changed, locked);
            let mut backup = path.clone().into_os_string();
            backup.push(".bak");
            let backup = PathBuf::from(backup);
            let removed = match std::fs::remove_file(&backup) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err((backup, e)),
                _ => Ok(()),
            };
            // The copies from before an import open with it as well.
            let copies = path.parent().map_or(Ok(()), forget_copies);
            removed
                .and(copies)
                .map_err(|(path, error)| VaultError::OldBackup {
                    path,
                    reason: plain_reason(&error),
                })
        })
        .await
    }

    /// Adds a credential, or replaces the one with this ID. One that belongs to
    /// an entry is never replaced: if it is different, it gets a new ID.
    pub async fn save(&self, id: Option<Id>, credential: Credential) -> Result<Id, VaultError> {
        credential.check()?;
        self.change(move |Secrets { credentials, .. }| {
            let id = match id {
                Some(id) if credential.is_own => {
                    let old = credentials.get(&id);
                    if old.is_some_and(|old| is_same_credential(old, &credential)) {
                        return Ok(id);
                    }
                    Id::new_v4()
                }
                Some(id) if !credentials.contains_key(&id) => {
                    return Err(VaultError::NoCredential);
                }
                Some(id) => id,
                None => Id::new_v4(),
            };
            credentials.insert(id, Arc::new(credential));
            Ok(id)
        })
        .await
    }

    pub async fn remove(&self, id: Id) -> Result<(), VaultError> {
        self.change(move |Secrets { credentials, .. }| {
            let removed = credentials.remove(&id);
            removed.map(|_| ()).ok_or(VaultError::NoCredential)
        })
        .await
    }

    /// Removes these, as far as they belong to one entry.
    pub(crate) async fn remove_own(&self, ids: BTreeSet<Id>) -> Result<(), VaultError> {
        self.change(move |Secrets { credentials, .. }| {
            credentials.retain(|id, credential| !(credential.is_own && ids.contains(id)));
            Ok(())
        })
        .await
    }

    /// The API token of an inventory server.
    pub fn token(&self, server: Id) -> Result<SecretString, VaultError> {
        let state = self.shared.state();
        let open = state.open.as_ref().ok_or(VaultError::Locked)?;
        let token = open.secrets.tokens.get(&server);
        token.cloned().ok_or(VaultError::NoToken)
    }

    pub async fn save_token(&self, server: Id, token: SecretString) -> Result<(), VaultError> {
        check_token(&token).map_err(VaultError::Token)?;
        self.change(move |Secrets { tokens, .. }| {
            tokens.insert(server, token);
            Ok(())
        })
        .await
    }

    /// Also if there is none.
    pub async fn remove_token(&self, server: Id) -> Result<(), VaultError> {
        self.change(move |Secrets { tokens, .. }| {
            tokens.remove(&server);
            Ok(())
        })
        .await
    }

    // Import and export

    /// A copy of everything in it. `None` if the vault is not open.
    pub fn secrets(&self) -> Option<Secrets> {
        let open = self.shared.state().open.clone()?;
        Some(open.secrets.clone())
    }

    /// A copy of these credentials and tokens for an export. Needs the master
    /// password again, although the vault is open.
    pub async fn take_out(
        &self,
        credentials: BTreeSet<Id>,
        servers: BTreeSet<Id>,
        master: SecretString,
    ) -> Result<Secrets, VaultError> {
        self.run(move |shared| {
            let (open, _) = shared.open()?;
            sealed::open(MARKER, &open.file, &master).map_err(|error| match error {
                SealError::NotOpened => VaultError::WrongPassword,
                other => shared.explain(other),
            })?;
            let mut secrets = open.secrets.clone();
            secrets.credentials.retain(|id, _| credentials.contains(id));
            secrets.tokens.retain(|id, _| servers.contains(id));
            Ok(secrets)
        })
        .await
    }

    /// Whether this is the master password. Also works while it is locked.
    pub async fn is_master_password(&self, password: SecretString) -> Result<bool, VaultError> {
        self.run(move |shared| {
            let Some(file) = read(shared.path()?).map_err(VaultError::File)? else {
                return Ok(false);
            };
            match sealed::open(MARKER, &file, &password) {
                Ok(_) => Ok(true),
                Err(SealError::NotOpened) => Ok(false),
                Err(error) => Err(shared.explain(error)),
            }
        })
        .await
    }

    /// Replaces everything in it.
    pub(crate) async fn put(&self, new: Secrets) -> Result<(), VaultError> {
        self.change(move |secrets| {
            *secrets = new;
            Ok(())
        })
        .await
    }

    /// Reads the file again after it was put back. Without the master password
    /// this works if it is still the same one. Otherwise the vault is locked.
    pub(crate) async fn read_again(&self) -> Result<(), VaultError> {
        let result = self
            .run(|shared| {
                let file = read(shared.path()?).map_err(VaultError::File)?;
                shared.state().exists = file.is_some();
                let Ok((open, locked)) = shared.open() else {
                    return Ok(true);
                };
                let Some(file) = file else { return Ok(false) };
                let content = open.key.open(MARKER, &file).ok();
                let Some(secrets) = content.and_then(|content| read_content(&content)) else {
                    return Ok(false);
                };
                let key = open.key.clone();
                shared.keep(Open { key, secrets, file }, locked);
                Ok(true)
            })
            .await;
        if !matches!(result, Ok(true)) {
            self.lock();
        }
        result.map(drop)
    }

    /// Waits until nothing is being written.
    pub async fn finished(&self) {
        let _ = self.run(|_| Ok(())).await;
    }

    async fn change<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Secrets) -> Result<T, VaultError> + Send + 'static,
    ) -> Result<T, VaultError> {
        self.run(move |shared| {
            let (open, locked) = shared.open()?;
            let mut secrets = open.secrets.clone();
            let result = change(&mut secrets)?;
            let key = open.key.clone();
            let changed = shared.write(key, secrets, Some(&open.file))?;
            shared.keep(changed, locked);
            Ok(result)
        })
        .await
        .inspect_err(|error| {
            if *error == VaultError::ChangedOnDisk {
                self.lock();
            }
        })
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Shared) -> Result<T, VaultError> + Send + 'static,
    ) -> Result<T, VaultError> {
        let shared = self.shared.clone();
        self.runtime
            .spawn_blocking(move || {
                let _one_at_a_time = shared.work.lock().unwrap_or_else(PoisonError::into_inner);
                work(&shared)
            })
            .await
            .unwrap_or_else(|_| Err(VaultError::System("Ropewalk is closing".into())))
    }
}

fn check_password(password: &SecretString) -> Result<(), VaultError> {
    if password.expose_secret().chars().count() < MIN_PASSWORD {
        return Err(VaultError::ShortPassword);
    }
    Ok(())
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn path(&self) -> Result<&PathBuf, VaultError> {
        self.path
            .as_ref()
            .ok_or(VaultError::File(StorageError::NoHome))
    }

    fn open(&self) -> Result<(Arc<Open>, u64), VaultError> {
        let state = self.state();
        let open = state.open.clone().ok_or(VaultError::Locked)?;
        Ok((open, state.locked))
    }

    /// Unless the vault was locked in the meantime.
    fn keep(&self, open: Open, locked: u64) {
        let mut state = self.state();
        state.exists = true;
        if state.locked == locked {
            state.open = Some(Arc::new(open));
        }
    }

    /// `known` is what the file must contain now.
    fn write(&self, key: Key, secrets: Secrets, known: Option<&[u8]>) -> Result<Open, VaultError> {
        let path = self.path()?;
        let content = write_content(&secrets)?;
        let file = key.seal(MARKER, &content).map_err(|e| self.explain(e))?;
        replace(path, &file, |current| {
            if current == known {
                Ok(())
            } else {
                Err(StorageError::ChangedOnDisk { path: path.clone() })
            }
        })
        .map_err(|error| match error {
            StorageError::ChangedOnDisk { .. } => VaultError::ChangedOnDisk,
            other => VaultError::File(other),
        })?;
        Ok(Open { key, secrets, file })
    }

    fn damaged(&self, reason: &str) -> VaultError {
        VaultError::File(StorageError::Damaged {
            path: self.path.clone().unwrap_or_default(),
            reason: reason.to_owned(),
        })
    }

    fn explain(&self, error: SealError) -> VaultError {
        let path = self.path.clone().unwrap_or_default();
        match error {
            SealError::NotOpened => VaultError::NotOpened { path },
            SealError::Newer(version) => VaultError::File(StorageError::Newer { path, version }),
            SealError::OtherFormat | SealError::BadHeader => self.damaged(&error.to_string()),
            SealError::NoMemory | SealError::NoRandom => VaultError::System(error.to_string()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    pub(crate) const CHEAP: Cost = Cost {
        memory_kib: 8 * 1024,
        passes: 1,
        lanes: 1,
    };
    const MASTER: &str = "correct horse";

    struct Fixture {
        folder: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                folder: tempfile::tempdir().unwrap(),
            }
        }

        /// As after a restart.
        fn vault(&self) -> Vault {
            let folder = self.folder.path().join("ropewalk");
            Vault::with_cost(tokio::runtime::Handle::current(), Some(folder), CHEAP)
        }

        fn path(&self) -> PathBuf {
            self.folder.path().join("ropewalk/vault.bin")
        }

        fn backup(&self) -> PathBuf {
            self.path().with_extension("bin.bak")
        }
    }

    fn password(name: &str, password: &str) -> Credential {
        Credential {
            name: name.into(),
            user: "deploy".into(),
            secret: Secret::Password(password.into()),
            is_own: false,
        }
    }

    fn own_login(name: &str, text: &str) -> Credential {
        let mut credential = password(name, text);
        credential.is_own = true;
        credential
    }

    fn password_of(vault: &Vault, id: Id) -> String {
        match &vault.get(id).unwrap().secret {
            Secret::Password(password) => password.expose_secret().to_owned(),
            Secret::KeyFile { .. } => panic!("not a password"),
        }
    }

    #[tokio::test]
    async fn credentials_survive_a_restart() {
        let fixture = Fixture::new();
        let vault = fixture.vault();
        vault.look().await.unwrap();
        assert_eq!(vault.status(), Status::Missing);
        assert_eq!(vault.unlock(MASTER.into()).await, Err(VaultError::Missing));
        vault.create(MASTER.into()).await.unwrap();
        assert_eq!(vault.status(), Status::Open);
        let difficult = "a\"\\\n\u{1}ü 'x'";
        let first = vault.save(None, password("b", difficult)).await.unwrap();
        let key = Credential {
            name: "A key".into(),
            user: "root".into(),
            secret: Secret::KeyFile {
                path: "/home/me/.ssh/id".into(),
                passphrase: Some("sesame".into()),
            },
            is_own: false,
        };
        let second = vault.save(None, key).await.unwrap();

        let vault = fixture.vault();
        vault.look().await.unwrap();
        assert_eq!(vault.status(), Status::Locked);
        assert!(vault.list().is_none());
        vault.unlock(MASTER.into()).await.unwrap();
        let ids: Vec<_> = vault.list().unwrap().iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [second, first]);
        assert_eq!(password_of(&vault, first), difficult);
        let key = vault.get(second).unwrap();
        assert!(matches!(
            &key.secret,
            Secret::KeyFile { path, passphrase: Some(p) }
                if path == "/home/me/.ssh/id" && p.expose_secret() == "sesame"
        ));
        let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(fixture.path()), 0o600);
        assert_eq!(mode(fixture.backup()), 0o600);
        assert_eq!(mode(fixture.path().parent().unwrap().into()), 0o700);
    }

    #[tokio::test]
    async fn edits_and_removes() {
        let fixture = Fixture::new();
        let vault = fixture.vault();
        vault.create(MASTER.into()).await.unwrap();
        let id = vault.save(None, password("a", "one")).await.unwrap();
        vault.save(Some(id), password("a", "two")).await.unwrap();
        assert_eq!(password_of(&vault, id), "two");
        vault.remove(id).await.unwrap();
        assert_eq!(vault.get(id).unwrap_err(), VaultError::NoCredential);
        assert_eq!(vault.remove(id).await, Err(VaultError::NoCredential));
        let again = vault.save(Some(id), password("a", "x")).await;
        assert_eq!(again, Err(VaultError::NoCredential));
    }

    #[tokio::test]
    async fn logins_of_one_entry_are_kept_apart() {
        let fixture = Fixture::new();
        let vault = fixture.vault();
        vault.create(MASTER.into()).await.unwrap();
        let own = |text: &str| own_login("", text);
        let shared = vault.save(None, password("a", "one")).await.unwrap();
        let first = vault.save(None, own("two")).await.unwrap();
        // The same again changes nothing. Another one does not replace it.
        assert_eq!(vault.save(Some(first), own("two")).await, Ok(first));
        let second = vault.save(Some(first), own("three")).await.unwrap();
        assert_ne!(first, second);
        // Also if the old one is gone, for example after an import.
        vault.save(Some(Id::new_v4()), own("four")).await.unwrap();

        let vault = fixture.vault();
        assert_eq!(vault.own_logins(), None);
        vault.unlock(MASTER.into()).await.unwrap();
        let listed: Vec<_> = vault.list().unwrap().iter().map(|(id, _)| *id).collect();
        assert_eq!(listed, [shared]);
        assert_eq!(vault.own_logins().unwrap().len(), 3);
        assert_eq!(password_of(&vault, first), "two");
        assert_eq!(password_of(&vault, second), "three");
        // Never a shared one
        vault.remove_own([first, shared].into()).await.unwrap();
        assert!(vault.get(first).is_err());
        assert!(vault.get(shared).is_ok() && vault.get(second).is_ok());
    }

    #[tokio::test]
    async fn tokens_are_kept_beside_credentials() {
        let fixture = Fixture::new();
        let vault = fixture.vault();
        vault.create(MASTER.into()).await.unwrap();
        let credential = vault.save(None, password("a", "one")).await.unwrap();
        let server = Id::new_v4();
        assert_eq!(vault.token(server).unwrap_err(), VaultError::NoToken);
        for bad in ["", "a b", "a\nb"] {
            let refused = vault.save_token(server, bad.into()).await;
            assert!(matches!(refused, Err(VaultError::Token(_))), "{bad:?}");
        }
        vault.save_token(server, "nbt_a.b".into()).await.unwrap();
        let file = fs::read(fixture.path()).unwrap();
        assert!(!file.windows(7).any(|part| part == b"nbt_a.b"));

        let vault = fixture.vault();
        assert_eq!(vault.token(server).unwrap_err(), VaultError::Locked);
        vault.unlock(MASTER.into()).await.unwrap();
        assert_eq!(vault.token(server).unwrap().expose_secret(), "nbt_a.b");
        assert_eq!(password_of(&vault, credential), "one");
        vault.remove(credential).await.unwrap();
        assert!(vault.token(server).is_ok());
        vault.remove_token(server).await.unwrap();
        vault.remove_token(server).await.unwrap();
        assert_eq!(vault.token(server).unwrap_err(), VaultError::NoToken);
    }

    #[tokio::test]
    async fn wrong_password_and_damage() {
        let fixture = Fixture::new();
        let vault = fixture.vault();
        assert_eq!(
            vault.create("too short".into()).await,
            Err(VaultError::ShortPassword)
        );
        assert!(!fixture.path().exists());
        vault.create(MASTER.into()).await.unwrap();
        vault.lock();
        let path = fixture.path();
        let not_opened = Err(VaultError::NotOpened { path: path.clone() });
        assert_eq!(vault.unlock("wrong horse".into()).await, not_opened);
        assert_eq!(vault.status(), Status::Locked);

        let good = fs::read(&path).unwrap();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        fs::write(&path, &bad).unwrap();
        assert_eq!(vault.unlock(MASTER.into()).await, not_opened);
        // Nothing writes to a file that cannot be opened.
        assert_eq!(vault.create(MASTER.into()).await, Err(VaultError::Exists));
        assert_eq!(fs::read(&path).unwrap(), bad);

        bad[16] = 9;
        fs::write(&path, &bad).unwrap();
        assert!(matches!(
            vault.unlock(MASTER.into()).await,
            Err(VaultError::File(StorageError::Newer { version: 9, .. }))
        ));
        fs::write(&path, "").unwrap();
        assert!(matches!(
            vault.unlock(MASTER.into()).await,
            Err(VaultError::File(StorageError::Damaged { .. }))
        ));
        fs::write(&path, &good).unwrap();
        vault.unlock(MASTER.into()).await.unwrap();
    }

    #[tokio::test]
    async fn locking_wins_over_running_work() {
        let fixture = Fixture::new();
        let vault = fixture.vault();
        vault.create(MASTER.into()).await.unwrap();
        let open = vault.shared.state().open.clone().unwrap();
        vault.lock();
        assert_eq!(vault.status(), Status::Locked);
        assert!(matches!(vault.get(Id::new_v4()), Err(VaultError::Locked)));
        let refused = vault.save(None, password("a", "one")).await;
        assert_eq!(refused, Err(VaultError::Locked));
        // Nothing else holds the key and the credentials any more.
        assert_eq!(Arc::strong_count(&open), 1);

        // Locked while something is being saved: saved, but not open again.
        vault.unlock(MASTER.into()).await.unwrap();
        let busy = vault.shared.work.lock().unwrap();
        let task = tokio::spawn({
            let vault = vault.clone();
            async move { vault.save(None, password("a", "one")).await }
        });
        drop(busy);
        let id = task.await.unwrap().unwrap();
        let (open, locked) = vault.shared.open().unwrap();
        vault.lock();
        let late = Open {
            key: open.key.clone(),
            secrets: open.secrets.clone(),
            file: open.file.clone(),
        };
        vault.shared.keep(late, locked);
        assert_eq!(vault.status(), Status::Locked);
        vault.unlock(MASTER.into()).await.unwrap();
        assert_eq!(password_of(&vault, id), "one");
    }

    #[tokio::test]
    async fn changing_the_password() {
        let fixture = Fixture::new();
        let vault = fixture.vault();
        vault.create(MASTER.into()).await.unwrap();
        let id = vault.save(None, password("a", "one")).await.unwrap();
        assert!(fixture.backup().exists());
        let before = fs::read(fixture.path()).unwrap();
        let new = "a new password";
        assert_eq!(
            vault.change_password("wrong".into(), new.into()).await,
            Err(VaultError::WrongPassword)
        );
        assert_eq!(
            vault.change_password(MASTER.into(), "short".into()).await,
            Err(VaultError::ShortPassword)
        );
        assert_eq!(fs::read(fixture.path()).unwrap(), before);

        vault
            .change_password(MASTER.into(), new.into())
            .await
            .unwrap();
        let after = fs::read(fixture.path()).unwrap();
        assert_ne!(before[32..48], after[32..48], "the salt is the same");
        // The old file would still open with the old password.
        assert!(!fixture.backup().exists());
        // Still open and usable.
        vault.save(Some(id), password("a", "two")).await.unwrap();
        let vault = fixture.vault();
        assert!(vault.unlock(MASTER.into()).await.is_err());
        vault.unlock(new.into()).await.unwrap();
        assert_eq!(password_of(&vault, id), "two");
    }

    #[tokio::test]
    async fn changes_by_a_second_instance_are_not_overwritten() {
        let fixture = Fixture::new();
        let (first, second) = (fixture.vault(), fixture.vault());
        first.create(MASTER.into()).await.unwrap();
        second.unlock(MASTER.into()).await.unwrap();
        let id = first.save(None, password("a", "one")).await.unwrap();
        let refused = second.save(None, password("b", "two")).await;
        assert_eq!(refused, Err(VaultError::ChangedOnDisk));
        assert_eq!(second.status(), Status::Locked);
        second.unlock(MASTER.into()).await.unwrap();
        assert_eq!(password_of(&second, id), "one");
        second.save(None, password("b", "two")).await.unwrap();
    }

    #[test]
    fn checks_credentials() {
        let key = |path: &str| Credential {
            name: "k".into(),
            user: "root".into(),
            secret: Secret::KeyFile {
                path: path.into(),
                passphrase: None,
            },
            is_own: false,
        };
        assert_eq!(password("a", "x").check(), Ok(()));
        assert_eq!(password(" ", "x").check(), Err(VaultError::NoName));
        assert_eq!(password("a\nb", "x").check(), Err(VaultError::BadName));
        assert_eq!(password("a", "").check(), Err(VaultError::NoPassword));
        assert_eq!(key("/k").check(), Ok(()));
        assert_eq!(key("k").check(), Err(VaultError::BadKeyFile));
        let own = |name: &str| own_login(name, "x");
        assert_eq!(own("").check(), Ok(()));
        assert_eq!(own("a").check(), Err(VaultError::BadName));
        let mut no_user = password("a", "x");
        no_user.user.clear();
        assert_eq!(no_user.check(), Err(VaultError::NoUser));
        let text = format!("{:?}", password("name", "hidden"));
        assert_eq!(text, "Credential(..)");
    }
}
