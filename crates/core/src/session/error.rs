use std::io;
use std::path::PathBuf;

use thiserror::Error;

use crate::address::Target;
use crate::text::clean;

/// Why a session could not start or ended early. The texts are shown to the
/// user as they are and never contain a secret.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SessionError {
    #[error("Cancelled.")]
    Cancelled,
    #[error("The host “{host}” was not found. Check the name and your network.")]
    NameNotFound { host: String },
    #[error("{address} refused the connection. Check the port and whether SSH is running there.")]
    Refused { address: String },
    #[error("{address} cannot be reached: {reason}.")]
    Unreachable { address: String, reason: String },
    #[error("No answer after {seconds} seconds.")]
    Timeout { seconds: u64 },
    #[error("The server did not reply during login.")]
    LoginTimeout,
    #[error("The other side does not answer like an SSH server.")]
    NotSsh,
    #[error("The server closed the connection before login.")]
    ClosedBeforeLogin,
    #[error("The server closed the connection during login.")]
    ClosedDuringLogin,
    #[error("Ropewalk and the server have no {what} in common. The server may be too old.")]
    NothingInCommon { what: &'static str },

    #[error("{0}")]
    KnownHosts(String),
    #[error("The host key was not accepted.")]
    HostKeyNotAccepted,
    #[error(
        "The host key of {address} is revoked in {}, line {line}. The connection was refused.",
        file.display()
    )]
    HostKeyRevoked {
        address: String,
        file: PathBuf,
        line: usize,
    },
    #[error("The server sent a host certificate, which Ropewalk does not support.")]
    HostCertificate,

    #[error("The key file {} could not be read: {reason}.", path.display())]
    KeyFileUnreadable { path: PathBuf, reason: String },
    #[error("The key file {} has no private key in a supported format.", path.display())]
    KeyFileInvalid { path: PathBuf },
    #[error("The key file {} could not be opened: wrong passphrase or damaged file.", path.display())]
    WrongPassphrase { path: PathBuf },
    #[error("The server did not accept the login after {attempts} attempts.")]
    LoginFailed { attempts: u32 },
    #[error("The server did not accept the key, and offers no login with a password.")]
    KeyRefused,
    #[error(
        "The server only accepts a key. Use the SSH agent or a credential with a key file, or start \
         Ropewalk with -i and the path of the file."
    )]
    KeyNeeded,
    #[error("The server offers no login method that Ropewalk supports.")]
    NoLoginMethod,

    #[error(
        "No SSH agent was found: SSH_AUTH_SOCK is not set. Start an agent, or choose another login."
    )]
    NoAgent,
    #[error("The SSH agent cannot be reached: {reason}.")]
    AgentUnreachable { reason: String },
    #[error("The SSH agent did not give a usable answer.")]
    AgentFailed,
    #[error("The SSH agent did not sign with any of its keys.")]
    AgentRefused,
    #[error("The SSH agent has no keys. Add one with ssh-add, or choose another login.")]
    AgentEmpty,
    #[error("The SSH agent does not have the chosen key {fingerprint}. Add it with ssh-add.")]
    AgentKeyMissing { fingerprint: String },
    #[error("The vault is locked, so the saved login cannot be used.")]
    VaultLocked,

    /// Something went wrong at a certain host on the way.
    #[error("{place}: {reason}")]
    At { place: String, reason: Box<Self> },
    #[error("The jump host “{jump}” could not connect to {address}: {reason}.")]
    NotForwarded {
        jump: String,
        address: String,
        reason: &'static str,
    },

    #[error("The server did not provide a terminal.")]
    NoTerminal,
    #[error("The server did not start a shell.")]
    NoShell,
    #[error("The connection was lost.")]
    ConnectionLost,
    #[error("The connection was lost: the server stopped answering.")]
    NotResponding,
    #[error("The server closed the connection: {0}")]
    ClosedByServer(String),
    #[error("The connection failed: {0}.")]
    Protocol(String),
}

impl SessionError {
    /// Says where it happened, unless that is known already.
    pub(super) fn at(self, place: &str) -> Self {
        match self {
            Self::Cancelled | Self::At { .. } => self,
            reason => Self::At {
                place: place.to_owned(),
                reason: Box::new(reason),
            },
        }
    }

    pub(super) fn unreachable(target: &Target, error: &io::Error) -> Self {
        let address = target.address();
        let reason = match error.kind() {
            io::ErrorKind::ConnectionRefused => return Self::Refused { address },
            io::ErrorKind::HostUnreachable => "no route to the host".to_owned(),
            io::ErrorKind::NetworkUnreachable => "the network is not available".to_owned(),
            io::ErrorKind::TimedOut => "no answer".to_owned(),
            _ => plain_reason(error),
        };
        Self::Unreachable { address, reason }
    }
}

/// The system's text without the "(os error 13)" at the end.
pub(super) fn plain_reason(error: &io::Error) -> String {
    let text = error.to_string();
    text.split(" (os error")
        .next()
        .unwrap_or_default()
        .to_owned()
}

impl From<russh::Error> for SessionError {
    fn from(error: russh::Error) -> Self {
        use russh::{AlgorithmKind, Error};
        match error {
            Error::HUP | Error::Disconnect | Error::SendError | Error::RecvError | Error::IO(_) => {
                Self::ConnectionLost
            }
            Error::KeepaliveTimeout | Error::InactivityTimeout | Error::ConnectionTimeout => {
                Self::NotResponding
            }
            Error::Version => Self::NotSsh,
            Error::NoAuthMethod => Self::NoLoginMethod,
            Error::NoCommonAlgo { kind, .. } => Self::NothingInCommon {
                what: match kind {
                    AlgorithmKind::Kex => "key exchange method",
                    AlgorithmKind::Key => "host key type",
                    AlgorithmKind::Cipher => "encryption method",
                    AlgorithmKind::Compression => "compression method",
                    AlgorithmKind::Mac => "integrity check method",
                },
            },
            other => Self::Protocol(clean(&other.to_string(), 200)),
        }
    }
}
