//! The interface between Ropewalk and the systems it reads devices from. To add
//! one, implement [`Source`] and name it in [`Sources::new`]. Everything after
//! reading works the same for all of them.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::error::Error;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use secrecy::SecretString;
use thiserror::Error;
use tokio::task::JoinHandle;

use super::{
    Choice, Device, Groups, Inventory, MAX_NAME, Server, Shape, check_token, clean_line, is_key,
};
use crate::netbox::NetBox;

const PAUSE: Duration = Duration::from_secs(1);

/// Its text is shown to the user. It must never contain the token.
pub type ReadError = Box<dyn Error + Send + Sync>;

pub type Answer<T> = Pin<Box<dyn Future<Output = Result<T, ReadError>> + Send>>;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SourceError {
    #[error("This version of Ropewalk cannot read from servers of the kind “{0}”.")]
    Unknown(String),
    #[error("Ropewalk is closing.")]
    Closing,
}

/// What is needed to read from a server. The token only goes to the scheme,
/// host and port of its address.
#[derive(Clone)]
pub struct Access {
    pub server: Server,
    pub token: SecretString,
    /// The time before the first retry.
    pub pause: Duration,
}

/// A system that devices can be read from. It must never change anything there.
pub trait Source: Send + Sync {
    /// In files, so it must stay the same.
    fn key(&self) -> &'static str;

    /// For the user.
    fn name(&self) -> &'static str;

    /// A new server with the usual settings.
    fn new_server(&self) -> Server;

    /// What is known about every server before connecting to it.
    fn shape(&self) -> Shape;

    /// Checks address, certificate, token and version, and reads the groups.
    /// Without `everything`, it can leave out what is only needed for making a
    /// choice and for groups without devices.
    fn catalog(&self, access: Access, everything: bool) -> Answer<Catalog>;

    /// Reads all devices that match the filters of the server, or fails.
    fn devices(&self, access: Access, catalog: Arc<Catalog>) -> Answer<Found>;

    /// The address of a device for the web browser of the user, if it has one.
    fn web_page(&self, _server: &Server, _device: &Device) -> Option<String> {
        None
    }
}

/// The groups of a server and other values to choose from.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub version: String,
    pub shape: Shape,
    pub groups: Groups,
    /// For filters without a level.
    pub labels: BTreeMap<String, Vec<Choice>>,
    /// The filters whose values the token may not read.
    pub missing: BTreeSet<String>,
}

impl Catalog {
    /// The values for a filter, sorted by name. `None` if the token may not
    /// read them.
    pub fn choices(&self, filter: &str) -> Option<Vec<Choice>> {
        let filter = self.shape.filter(filter)?;
        if self.missing.contains(&filter.key) {
            return None;
        }
        if !filter.fixed.is_empty() {
            return Some(filter.fixed.clone());
        }
        let mut choices: Vec<_> = match &filter.level {
            None => self.labels.get(&filter.key).cloned().unwrap_or_default(),
            Some(key) => {
                let level = self.shape.levels.iter().find(|level| level.key == *key)?;
                let groups = self.groups.of(key);
                groups
                    .map(|(id, _)| Choice::new(id, self.groups.path(level, id)))
                    .collect()
            }
        };
        choices.sort_by_cached_key(|choice| (choice.name.to_lowercase(), choice.id.clone()));
        Some(choices)
    }
}

/// What a source has read.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub groups: Groups,
    pub devices: Vec<Device>,
}

impl Found {
    /// The same safety for every source: clean names, no device twice, and only
    /// those that match, in case the server has ignored a filter.
    fn finish(mut self, server: &Server, catalog: &Catalog) -> Inventory {
        for group in self.groups.0.values_mut().flat_map(BTreeMap::values_mut) {
            group.name = clean_line(&group.name, MAX_NAME);
        }
        let mut seen = HashSet::new();
        self.devices.retain_mut(|device| {
            device.name = clean_line(&device.name, MAX_NAME);
            is_key(&device.id)
                && server.filters.accept(device, &catalog.shape, &self.groups)
                && seen.insert((device.kind.clone(), device.id.clone()))
        });
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        Inventory {
            version: catalog.version.clone(),
            read_at: now.map_or(0, |now| now.as_secs()),
            shape: catalog.shape.clone(),
            groups: self.groups,
            devices: self.devices,
        }
    }
}

/// All sources. Reads on the runtime, never on the thread that calls it.
/// Dropping a call before it is done stops it.
#[derive(Clone)]
pub struct Sources {
    runtime: tokio::runtime::Handle,
    pause: Duration,
    all: Arc<[Arc<dyn Source>]>,
}

struct Task<T>(JoinHandle<Result<T, ReadError>>);

impl<T> Task<T> {
    async fn result(mut self) -> Result<T, ReadError> {
        let result = (&mut self.0).await;
        result.unwrap_or_else(|_| Err(SourceError::Closing.into()))
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Sources {
    pub fn new(runtime: tokio::runtime::Handle) -> Self {
        Self::with(runtime, PAUSE, vec![Arc::new(NetBox)])
    }

    pub fn with(
        runtime: tokio::runtime::Handle,
        pause: Duration,
        all: Vec<Arc<dyn Source>>,
    ) -> Self {
        Self {
            runtime,
            pause,
            all: all.into(),
        }
    }

    pub fn all(&self) -> &[Arc<dyn Source>] {
        &self.all
    }

    pub fn get(&self, key: &str) -> Result<Arc<dyn Source>, SourceError> {
        let source = self.all.iter().find(|source| source.key() == key);
        let source = source.cloned();
        source.ok_or_else(|| SourceError::Unknown(key.to_owned()))
    }

    fn access(&self, server: Server, token: SecretString) -> Result<Access, ReadError> {
        check_token(&token)?;
        Ok(Access {
            server,
            token,
            pause: self.pause,
        })
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, ReadError>> + Send + 'static,
    ) -> Result<T, ReadError> {
        Task(self.runtime.spawn(work)).result().await
    }

    /// Tests the connection and reads everything that can be chosen.
    pub async fn catalog(&self, server: Server, token: SecretString) -> Result<Catalog, ReadError> {
        let source = self.get(&server.source)?;
        let access = self.access(server, token)?;
        self.run(source.catalog(access, true)).await
    }

    /// Reads the devices that match, with a catalog that was read before.
    pub async fn preview(
        &self,
        server: Server,
        token: SecretString,
        catalog: Arc<Catalog>,
    ) -> Result<Inventory, ReadError> {
        let source = self.get(&server.source)?;
        let access = self.access(server, token)?;
        self.run(read(source, access, catalog)).await
    }

    /// Reads the complete state. There is no result unless all of it was read.
    pub async fn sync(&self, server: Server, token: SecretString) -> Result<Inventory, ReadError> {
        let source = self.get(&server.source)?;
        let access = self.access(server, token)?;
        self.run(async move {
            let everything = !access.server.hide_empty;
            let catalog = source.catalog(access.clone(), everything).await?;
            read(source, access, catalog.into()).await
        })
        .await
    }
}

async fn read(
    source: Arc<dyn Source>,
    access: Access,
    catalog: Arc<Catalog>,
) -> Result<Inventory, ReadError> {
    let server = access.server.clone();
    catalog.shape.check(&server)?;
    let found = source.devices(access, catalog.clone()).await?;
    Ok(found.finish(&server, &catalog))
}
