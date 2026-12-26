//! Keys from the SSH agent. The private keys stay there, we only ask it to
//! sign.

use std::path::PathBuf;
use std::time::Duration;

use russh::client::Handle;
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::{HashAlg, PublicKey};
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::SessionError;
use super::client::Client;
use super::error::plain_reason;
use crate::text::clean;

/// Servers stop after a few failed attempts.
const MAX_KEYS: usize = 5;
/// For answers that need nobody to confirm anything.
const PATIENCE: Duration = Duration::from_secs(10);

/// Log in with a key from the agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AgentLogin {
    /// Where the agent listens, usually from `SSH_AUTH_SOCK`.
    pub socket: Option<PathBuf>,
    /// The fingerprint of the only key to try.
    pub key: Option<String>,
}

/// A key to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentKey {
    /// `SHA256:...`
    pub fingerprint: String,
    /// Usually a file name or an address, cleaned.
    pub comment: String,
}

pub(super) struct Agent {
    pub(super) client: AgentClient<UnixStream>,
    wanted: Option<String>,
}

impl Agent {
    pub(super) async fn connect(login: &AgentLogin) -> Result<Self, SessionError> {
        let socket = login.socket.as_ref().ok_or(SessionError::NoAgent)?;
        let stream = match timeout(PATIENCE, UnixStream::connect(socket)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                return Err(SessionError::AgentUnreachable {
                    reason: plain_reason(&error),
                });
            }
            Err(_) => return Err(SessionError::AgentFailed),
        };
        Ok(Self {
            client: AgentClient::connect(stream),
            wanted: login.key.clone(),
        })
    }

    async fn list(&mut self) -> Result<Vec<(PublicKey, String)>, SessionError> {
        let list = timeout(PATIENCE, self.client.request_identities()).await;
        let Ok(Ok(identities)) = list else {
            return Err(SessionError::AgentFailed);
        };
        // An agent lists the key of a certificate on its own as well.
        Ok(identities
            .into_iter()
            .filter_map(|identity| match identity {
                AgentIdentity::PublicKey { key, comment } => Some((key, comment)),
                AgentIdentity::Certificate { .. } => None,
            })
            .collect())
    }

    /// The keys to try on this server.
    pub(super) async fn keys(
        &mut self,
        handle: &Handle<Client>,
    ) -> Result<Vec<PublicKey>, SessionError> {
        // Keys that are limited to certain servers only show up after this.
        // Agents that do not know it refuse, which does no harm.
        if let Some(binding) = handle.agent_session_binding() {
            let _ = timeout(PATIENCE, self.client.bind_session(binding, false)).await;
        }
        let keys = self.list().await?;
        if keys.is_empty() {
            return Err(SessionError::AgentEmpty);
        }
        let mut keys: Vec<_> = keys.into_iter().map(|(key, _)| key).collect();
        if let Some(wanted) = &self.wanted {
            keys.retain(|key| fingerprint(key) == *wanted);
            if keys.is_empty() {
                return Err(SessionError::AgentKeyMissing {
                    fingerprint: wanted.clone(),
                });
            }
        }
        keys.truncate(MAX_KEYS);
        Ok(keys)
    }
}

fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

pub(super) async fn list_keys(socket: Option<PathBuf>) -> Result<Vec<AgentKey>, SessionError> {
    let login = AgentLogin { socket, key: None };
    let keys = Agent::connect(&login).await?.list().await?;
    Ok(keys
        .iter()
        .map(|(key, comment)| AgentKey {
            fingerprint: fingerprint(key),
            comment: clean(comment, 100).replace('\n', " "),
        })
        .collect())
}
