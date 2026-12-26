//! The part of the session that russh calls: host key check and messages.

use std::borrow::Cow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use russh::client::{self, DisconnectReason, GexParams, Handle};
use russh::keys::{Algorithm, HashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{Preferred, SshId, cipher, kex, mac};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::time::timeout;

use super::{
    Closed, Context, Event, HostKeyChoice, HostKeyProblem, HostKeyPrompt, Options, Prompt,
    RECEIVE_WINDOW, SessionError,
};
use crate::address::Target;
use crate::algorithms::{Algorithms, GROUP_EXCHANGE_SHA1, Purpose};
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
    pub(super) algorithms: &'a Algorithms,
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
        algorithms,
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
    config.preferred = preferred(algorithms, &stored);
    if algorithms.allows(GROUP_EXCHANGE_SHA1) {
        // Devices that need this often have no larger group. It is the size of
        // group 14, and russh accepts nothing smaller.
        config.gex = GexParams::new(2048, 8192, 8192)?;
    }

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

/// What to offer to the server, most wanted first.
fn preferred(algorithms: &Algorithms, stored: &[Algorithm]) -> Preferred {
    let allowed = algorithms.allowed();
    let names = |purpose| {
        let of = allowed.iter().filter(move |m| m.purpose == purpose);
        of.map(|method| method.name)
    };
    // A test makes sure that russh knows all names.
    let mut kex: Vec<_> = names(Purpose::KeyExchange)
        .filter_map(|name| kex::Name::try_from(name).ok())
        .collect();
    // Not methods, but what else we support. Strict mode protects the start of
    // a connection against removed packets.
    kex.extend([
        kex::EXTENSION_SUPPORT_AS_CLIENT,
        kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
    ]);
    let keys: Vec<_> = names(Purpose::HostKey)
        .filter_map(|name| name.parse().ok())
        .collect();
    Preferred {
        kex: kex.into(),
        key: stored_first(&keys, stored).into(),
        cipher: names(Purpose::Encryption)
            .filter_map(|name| cipher::Name::try_from(name).ok())
            .collect(),
        mac: names(Purpose::Integrity)
            .filter_map(|name| mac::Name::try_from(name).ok())
            .collect(),
        // Checking a host certificate would be up to us, so ask for none.
        host_key_certificates: Cow::Borrowed(&[]),
        ..Preferred::DEFAULT
    }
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
    use super::*;
    use crate::algorithms::{METHODS, Selection};

    #[test]
    fn russh_knows_all_methods() {
        let all = preferred(&Algorithms::Own(Selection::new(|_| true)), &[]);
        let mut names: Vec<String> = Vec::new();
        names.extend(all.kex.iter().map(|name| name.as_ref().to_owned()));
        names.retain(|name| !name.starts_with("ext-info") && !name.starts_with("kex-strict"));
        assert_eq!(names.len() + 2, all.kex.len());
        names.extend(all.key.iter().map(ToString::to_string));
        names.extend(all.cipher.iter().map(|name| name.as_ref().to_owned()));
        names.extend(all.mac.iter().map(|name| name.as_ref().to_owned()));
        let expected: Vec<_> = METHODS.iter().map(|method| method.name).collect();
        assert_eq!(names, expected);
    }

    /// Fails when an update of russh brings something new to be listed.
    #[test]
    fn all_methods_of_russh_are_listed() {
        let kex = kex::ALL_KEX_ALGORITHMS.iter().map(|name| name.as_ref());
        let ciphers = cipher::ALL_CIPHERS.iter().map(|name| name.as_ref());
        let macs = mac::ALL_MAC_ALGORITHMS.iter().map(|name| name.as_ref());
        for name in kex.chain(ciphers).chain(macs) {
            let is_listed = METHODS.iter().any(|method| method.name == name);
            assert!(is_listed != matches!(name, "none" | "clear"), "{name}");
        }
        for key in Preferred::default().key.iter() {
            let name = key.to_string();
            assert!(METHODS.iter().any(|method| method.name == name), "{name}");
        }
    }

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
