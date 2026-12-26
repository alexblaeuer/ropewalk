//! The part of the session that russh calls: host key check and messages.

use std::borrow::Cow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use russh::SshId;
use russh::client::{self, DisconnectReason, Handle};
use russh::keys::{Algorithm, HashAlg, PublicKey, PublicKeyOrCertificate};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::time::timeout;

use super::{
    Closed, Context, Event, HostKeyChoice, HostKeyProblem, HostKeyPrompt, Options, Prompt,
    RECEIVE_WINDOW, SessionError,
};
use crate::address::Target;
use crate::known_hosts::{KnownHosts, KnownHostsError, Verdict, type_name};
use crate::text::clean;

/// Why the connection ended, as far as russh knows.
#[derive(Clone)]
pub(super) struct EndReason(Arc<watch::Sender<Option<SessionError>>>);

impl Default for EndReason {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(None)))
    }
}

impl EndReason {
    fn set(&self, error: SessionError) {
        self.0.send_replace(Some(error));
    }

    /// The reason can arrive slightly after the channel has closed.
    pub(super) async fn wait(&self) -> Option<SessionError> {
        let mut receiver = self.0.subscribe();
        let reason = receiver.wait_for(Option::is_some);
        let reason = timeout(Duration::from_millis(500), reason)
            .await
            .ok()?
            .ok()?;
        reason.clone()
    }
}

/// The session that a connection can talk to the user through. A connection to
/// a jump host has none after the login, because it may outlive the session.
#[derive(Clone)]
pub(super) struct Speaker(Arc<Mutex<Option<Context>>>);

impl Speaker {
    pub(super) fn new(context: Context) -> Self {
        Self(Arc::new(Mutex::new(Some(context))))
    }

    fn get(&self) -> Option<Context> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn release(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}

/// Whom to connect to.
pub(super) struct Host<'a> {
    pub(super) target: &'a Target,
    pub(super) options: &'a Options,
    pub(super) speaker: Speaker,
    pub(super) ended: EndReason,
}

pub(super) struct Client {
    host: String,
    port: u16,
    address: String,
    known_hosts: KnownHosts,
    speaker: Speaker,
    ended: EndReason,
    /// Dropped together with the connection.
    _alive: async_channel::Sender<()>,
}

/// Also returns what resolves when the connection is gone.
pub(super) async fn connect(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    host: Host<'_>,
) -> Result<(Handle<Client>, Closed), SessionError> {
    let Host {
        target,
        options,
        speaker,
        ended,
    } = host;
    let hosts = options.known_hosts.clone();
    let (host, port) = (target.host.clone(), target.port);
    let stored = blocking(move || hosts.stored_types(&host, port)).await?;

    let mut config = client::Config::default();
    config.client_id = SshId::Standard(Cow::Borrowed(concat!(
        "SSH-2.0-Ropewalk_",
        env!("CARGO_PKG_VERSION")
    )));
    config.window_size = RECEIVE_WINDOW;
    config.keepalive_interval = Some(options.keepalive_interval);
    config.keepalive_max = 3;
    config.nodelay = true;
    config.preferred.key = Cow::Owned(stored_first(&config.preferred.key, &stored));
    // Checking a host certificate would be up to us, so ask for none.
    config.preferred.host_key_certificates = Cow::Borrowed(&[]);

    let (alive, gone) = async_channel::bounded(1);
    let client = Client {
        host: target.host.clone(),
        port,
        address: target.address(),
        known_hosts: options.known_hosts.clone(),
        speaker,
        ended,
        _alive: alive,
    };
    client::connect_stream(Arc::new(config), stream, client)
        .await
        .map(|handle| (handle, Closed(gone)))
        .map_err(|error| match error {
            SessionError::ConnectionLost => SessionError::ClosedBeforeLogin,
            other => other,
        })
}

/// Moves the key types that are stored for a host to the front, so that the
/// server presents a key we can compare.
fn stored_first(all: &[Algorithm], stored: &[Algorithm]) -> Vec<Algorithm> {
    // One RSA key works with several signature types, which count as one here.
    let is_rsa = |algorithm: &Algorithm| matches!(algorithm, Algorithm::Rsa { .. });
    let is_stored = |algorithm: &Algorithm| {
        stored
            .iter()
            .any(|s| s == algorithm || (is_rsa(s) && is_rsa(algorithm)))
    };
    let (mut first, rest): (Vec<_>, Vec<_>) = all.iter().cloned().partition(is_stored);
    first.extend(rest);
    first
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, KnownHostsError> + Send + 'static,
) -> Result<T, SessionError> {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(SessionError::KnownHosts(error.to_string())),
        Err(_) => Err(SessionError::Cancelled),
    }
}

impl Client {
    async fn check(&self, key: &PublicKey) -> Result<(), SessionError> {
        let context = self.speaker.get().ok_or(SessionError::HostKeyNotAccepted)?;
        let (hosts, host, presented) = (self.known_hosts.clone(), self.host.clone(), key.clone());
        let port = self.port;
        let verdict = blocking(move || hosts.check(&host, port, &presented)).await?;

        let problem = match verdict {
            Verdict::Known => return Ok(()),
            Verdict::Revoked { line } => {
                return Err(SessionError::HostKeyRevoked {
                    address: self.address.clone(),
                    file: self.known_hosts.path().to_owned(),
                    line,
                });
            }
            Verdict::Unknown => HostKeyProblem::Unknown,
            Verdict::OtherTypeOnly { known_types } => HostKeyProblem::OtherTypeOnly { known_types },
            Verdict::Changed { lines } => HostKeyProblem::Changed {
                file: self.known_hosts.path().to_owned(),
                lines,
            },
        };
        let changed = matches!(problem, HostKeyProblem::Changed { .. });
        let prompt = HostKeyPrompt {
            hop: context.hop.clone(),
            address: self.address.clone(),
            key_type: type_name(&key.algorithm()),
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            problem,
        };
        match context.ask(|reply| Prompt::HostKey(prompt, reply)).await {
            Some(HostKeyChoice::AcceptAndSave) => self.save(key, changed).await,
            Some(HostKeyChoice::AcceptOnce) => {}
            Some(HostKeyChoice::Cancel) | None => return Err(SessionError::HostKeyNotAccepted),
        }
        Ok(())
    }

    /// The user has accepted the key, so a problem here does not stop the
    /// session. It is reported, and the question comes again next time.
    async fn save(&self, key: &PublicKey, replace: bool) {
        let (hosts, host, port, key) = (
            self.known_hosts.clone(),
            self.host.clone(),
            self.port,
            key.clone(),
        );
        let saved = blocking(move || {
            if replace {
                hosts.replace(&host, port, &key)
            } else {
                hosts.add(&host, port, &key).map(|()| Vec::new())
            }
        })
        .await;
        let notice = match saved {
            Ok(lines) => match lines.first() {
                Some(line) => format!(
                    "The new host key was saved. The old one is still trusted through a wildcard in {}, line {line}.",
                    self.known_hosts.path().display()
                ),
                None => return,
            },
            Err(error) => error.to_string(),
        };
        if let Some(context) = self.speaker.get() {
            context.emit(Event::Notice(notice)).await;
        }
    }
}

impl client::Handler for Client {
    type Error = SessionError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => self.check(key).await.map(|()| true),
            PublicKeyOrCertificate::Certificate(_) => Err(SessionError::HostCertificate),
        }
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let text = clean(banner, 16 * 1024).replace('\n', "\r\n");
        if let Some(context) = self.speaker.get() {
            context.output(text.as_bytes()).await;
        }
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        match reason {
            DisconnectReason::ReceivedDisconnect(info) => {
                let message = clean(&info.message, 200).replace('\n', " ");
                self.ended.set(if message.trim().is_empty() {
                    SessionError::ClosedByServer("no reason given.".into())
                } else {
                    SessionError::ClosedByServer(message)
                });
                Ok(())
            }
            DisconnectReason::Error(error) => {
                self.ended.set(error.clone());
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use russh::Preferred;

    use super::*;

    #[test]
    fn stored_key_types_come_first() {
        let all = Preferred::default().key;
        let rsa = Algorithm::Rsa { hash: None };
        let order = stored_first(&all, std::slice::from_ref(&rsa));
        assert!(
            order[..2]
                .iter()
                .all(|a| matches!(a, Algorithm::Rsa { .. }))
        );
        assert_eq!(order.len(), all.len());
        assert_eq!(stored_first(&all, &[]), all.to_vec());
    }
}
