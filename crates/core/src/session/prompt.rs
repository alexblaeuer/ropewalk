use std::path::PathBuf;
use std::sync::Arc;

use secrecy::SecretString;
use tokio::sync::oneshot;

use crate::tree::Id;
use crate::vault::Credential;

/// Carries the answer back. Dropping it without an answer means "cancel".
pub struct Reply<T>(oneshot::Sender<T>);

impl<T> Reply<T> {
    pub fn send(self, answer: T) {
        // The session may have ended in the meantime. Nothing to do then.
        let _ = self.0.send(answer);
    }
}

pub(super) fn reply<T>() -> (Reply<T>, oneshot::Receiver<T>) {
    let (sender, receiver) = oneshot::channel();
    (Reply(sender), receiver)
}

/// A question that only the user can answer.
pub enum Prompt {
    HostKey(HostKeyPrompt, Reply<HostKeyChoice>),
    /// Not a question by itself: the login of a jump host from the vault, which
    /// may have to be unlocked. `None` if it does not exist.
    Credential {
        id: Id,
        reply: Reply<Option<Arc<Credential>>>,
    },
    Secret {
        /// Which host on the way asks, if there are jump hosts.
        hop: Option<String>,
        kind: SecretKind,
        /// Why it is asked again, for example after a wrong password.
        note: Option<String>,
        reply: Reply<SecretString>,
    },
    /// User name and password, for a connection without a user name.
    Login {
        hop: Option<String>,
        /// The host, and the port if it is unusual.
        address: String,
        note: Option<String>,
        reply: Reply<(String, SecretString)>,
    },
    /// Questions from the server, such as a one-time code.
    Questions {
        hop: Option<String>,
        /// `user@host`, to say who is asking.
        target: String,
        title: String,
        instructions: String,
        questions: Vec<Question>,
        note: Option<String>,
        reply: Reply<Vec<SecretString>>,
    },
}

pub enum SecretKind {
    Password { target: String },
    Passphrase { key_file: PathBuf },
}

pub struct Question {
    /// Text from the server, cleaned.
    pub text: String,
    /// Whether the answer may be visible while typing.
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyPrompt {
    /// Which host on the way this is, if there are jump hosts.
    pub hop: Option<String>,
    pub address: String,
    pub key_type: String,
    /// `SHA256:...`, as OpenSSH shows it.
    pub fingerprint: String,
    pub problem: HostKeyProblem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyProblem {
    Unknown,
    /// The host is known, but only with keys of other types.
    OtherTypeOnly {
        known_types: Vec<String>,
    },
    /// A different key is stored for this host.
    Changed {
        file: PathBuf,
        lines: Vec<usize>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyChoice {
    /// Save the key. For a changed key, this replaces the stored one.
    AcceptAndSave,
    AcceptOnce,
    Cancel,
}
