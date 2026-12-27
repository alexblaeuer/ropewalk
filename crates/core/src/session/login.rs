//! Login with a key from a file or the SSH agent, a password or questions from
//! the server.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use russh::client::{AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, decode_secret_key};
use russh::{AgentAuthError, MethodKind, MethodSet};
use secrecy::{ExposeSecret, SecretString};
use tokio::io::AsyncReadExt;
use tokio::time::timeout;
use zeroize::Zeroizing;

use super::agent::Agent;
use super::client::{Client, EndReason};
use super::error::plain_reason;
use super::{
    AgentLogin, Context, LOGIN_REPLY_TIMEOUT, Prompt, Question, Saved, SecretKind, SessionError,
};
use crate::address::{AddressError, Target, check_user};
use crate::algorithms::{Algorithms, SSH_RSA};
use crate::text::clean;

const ATTEMPTS: u32 = 3;
const MAX_KEY_FILE_SIZE: u64 = 1024 * 1024;
/// Limits for servers that ask without end.
const MAX_ROUNDS: u32 = 20;
const MAX_QUESTIONS: usize = 16;

/// The content of a private key file. No `Debug`.
pub(super) struct KeyFile {
    path: PathBuf,
    content: Zeroizing<String>,
}

impl KeyFile {
    pub(super) async fn read(path: &Path) -> Result<Self, SessionError> {
        let unreadable = |error: io::Error| SessionError::KeyFileUnreadable {
            path: path.to_owned(),
            reason: plain_reason(&error),
        };
        let invalid = || SessionError::KeyFileInvalid {
            path: path.to_owned(),
        };
        let file = tokio::fs::File::open(path).await.map_err(unreadable)?;
        let size = file.metadata().await.map_err(unreadable)?.len();
        if size > MAX_KEY_FILE_SIZE {
            return Err(invalid());
        }
        // Enough room from the start, so that no copy is left behind by growing.
        let mut content = Zeroizing::new(String::with_capacity(size as usize + 1));
        match file
            .take(MAX_KEY_FILE_SIZE)
            .read_to_string(&mut content)
            .await
        {
            Ok(_) => Ok(Self {
                path: path.to_owned(),
                content,
            }),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(invalid()),
            Err(e) => Err(unreadable(e)),
        }
    }

    /// `saved` is the passphrase from the vault. It counts as an attempt.
    async fn unlock(
        self,
        mut saved: Option<SecretString>,
        context: &Context,
    ) -> Result<PrivateKey, SessionError> {
        match self.decode(None).await {
            Ok(key) => return Ok(key),
            Err(russh::keys::Error::KeyIsEncrypted) => {}
            Err(_) => return Err(SessionError::KeyFileInvalid { path: self.path }),
        }
        for attempt in 1..=ATTEMPTS {
            let passphrase = match saved.take() {
                Some(passphrase) => passphrase,
                None => {
                    let kind = SecretKind::Passphrase {
                        key_file: self.path.clone(),
                    };
                    let note = again("The passphrase was wrong.", attempt);
                    context
                        .ask(|reply| Prompt::Secret {
                            hop: context.hop.clone(),
                            kind,
                            note,
                            reply,
                        })
                        .await
                        .ok_or(SessionError::Cancelled)?
                }
            };
            if let Ok(key) = self.decode(Some(passphrase)).await {
                return Ok(key);
            }
        }
        Err(SessionError::WrongPassphrase { path: self.path })
    }

    /// Slow on purpose for keys with a passphrase, so not on an async thread.
    async fn decode(
        &self,
        passphrase: Option<SecretString>,
    ) -> Result<PrivateKey, russh::keys::Error> {
        let content = self.content.clone();
        tokio::task::spawn_blocking(move || {
            decode_secret_key(&content, passphrase.as_ref().map(|p| p.expose_secret()))
        })
        .await
        .unwrap_or(Err(russh::keys::Error::CouldNotReadKey))
    }
}

/// Everything there is to log in without asking.
#[derive(Default)]
pub(super) struct Auth {
    key: Option<KeyFile>,
    saved: Option<Saved>,
    agent: Option<Agent>,
}

impl Auth {
    /// Reads the key file and calls the agent. This comes before connecting: a
    /// wrong path should not need a connection to show.
    pub(super) async fn new(
        key_file: Option<&Path>,
        saved: Option<Saved>,
        agent: Option<&AgentLogin>,
    ) -> Result<Self, SessionError> {
        Ok(Self {
            key: match key_file {
                Some(path) => Some(KeyFile::read(path).await?),
                None => None,
            },
            saved,
            agent: match agent {
                Some(login) => Some(Agent::connect(login).await?),
                None => None,
            },
        })
    }
}

fn again(what: &str, attempt: u32) -> Option<String> {
    (attempt > 1).then(|| format!("{what} Attempt {attempt} of {ATTEMPTS}."))
}

/// Result of one login method.
enum Outcome {
    Success,
    Refused {
        remaining: MethodSet,
        /// This step was right, but the server wants another one.
        partial: bool,
        /// Whether the user had to answer something.
        asked: bool,
    },
}

impl Outcome {
    fn new(result: AuthResult, asked: bool) -> Self {
        match result {
            AuthResult::Success => Self::Success,
            AuthResult::Failure {
                remaining_methods,
                partial_success,
            } => Self::Refused {
                remaining: remaining_methods,
                partial: partial_success,
                asked,
            },
        }
    }
}

/// The hash for a login with an RSA key. `best` is the best one that the server
/// supports, if it says so, and `None` in it stands for SHA-1. Servers that say
/// nothing are often old ones that know only SHA-1.
fn rsa_hash(best: Option<Option<HashAlg>>, allows_sha1: bool) -> Option<HashAlg> {
    match best {
        Some(Some(hash)) => Some(hash),
        Some(None) | None if allows_sha1 => None,
        Some(None) | None => Some(HashAlg::Sha256),
    }
}

struct Login<'a> {
    handle: &'a mut Handle<Client>,
    user: &'a str,
    target: String,
    /// From the vault, or typed together with the user name. Used once.
    given: Option<SecretString>,
    /// Whether an RSA key may sign with SHA-1.
    allows_sha1: bool,
    context: &'a Context,
}

/// Returns the name of the user, who is asked for it if it is not known.
pub(super) async fn login(
    handle: &mut Handle<Client>,
    target: Target,
    auth: Auth,
    algorithms: &Algorithms,
    ended: &EndReason,
    context: &Context,
) -> Result<String, SessionError> {
    match log_in(handle, target, auth, algorithms, context).await {
        // The reason sent by the server says more than "connection closed".
        Err(SessionError::ConnectionLost) => Err(ended
            .wait()
            .await
            .unwrap_or(SessionError::ClosedDuringLogin)),
        result => result,
    }
}

async fn log_in(
    handle: &mut Handle<Client>,
    mut target: Target,
    auth: Auth,
    algorithms: &Algorithms,
    context: &Context,
) -> Result<String, SessionError> {
    let Auth { key, saved, agent } = auth;
    let (mut given, passphrase) = match saved {
        Some(Saved::Password(password)) => (Some(password), None),
        Some(Saved::Passphrase(passphrase)) => (None, Some(passphrase)),
        None => (None, None),
    };
    let user = match target.user.clone() {
        Some(user) => user,
        None => {
            let (user, password) = ask_user(&target, context).await?;
            given = Some(password);
            target.user = Some(user.clone());
            user
        }
    };
    let mut login = Login {
        handle,
        user: &user,
        target: target.to_string(),
        given,
        allows_sha1: algorithms.allows(SSH_RSA),
        context,
    };
    login.run(key, passphrase, agent).await?;
    Ok(user)
}

/// The password is asked for at once as well, to save a second dialog.
async fn ask_user(
    target: &Target,
    context: &Context,
) -> Result<(String, SecretString), SessionError> {
    let mut note = None;
    loop {
        let address = target.address();
        let (user, password) = context
            .ask(|reply| Prompt::Login {
                hop: context.hop.clone(),
                address,
                note: note.take(),
                reply,
            })
            .await
            .ok_or(SessionError::Cancelled)?;
        match check_user(&user) {
            Ok(()) => return Ok((user, password)),
            Err(AddressError::MissingUser) => note = Some("Enter a user name.".to_owned()),
            Err(error) => note = Some(error.to_string()),
        }
    }
}

impl Login<'_> {
    async fn run(
        &mut self,
        key: Option<KeyFile>,
        passphrase: Option<SecretString>,
        agent: Option<Agent>,
    ) -> Result<(), SessionError> {
        // Asking for "none" is how a client learns which methods there are.
        let first = reply(self.handle.authenticate_none(self.user)).await?;
        let Outcome::Refused {
            remaining: mut methods,
            ..
        } = Outcome::new(first, false)
        else {
            return Ok(());
        };

        let mut note = None;
        let key_given = key.is_some() || agent.is_some();
        if let Some(key) = key {
            let path = key.path.display().to_string();
            match self.with_key(key, passphrase).await? {
                Outcome::Success => return Ok(()),
                Outcome::Refused {
                    remaining, partial, ..
                } => {
                    if !partial {
                        note = Some(format!("The server did not accept the key {path}."));
                    }
                    methods = remaining;
                }
            }
        }

        if let Some(agent) = agent {
            match self.with_agent(agent).await? {
                Outcome::Success => return Ok(()),
                Outcome::Refused {
                    remaining, partial, ..
                } => {
                    if !partial {
                        note = Some("The server did not accept a key from the SSH agent.".into());
                    }
                    methods = remaining;
                }
            }
        }

        let mut failed = 0;
        let mut skip_questions = false;
        for _ in 0..MAX_ROUNDS {
            let questions = methods.contains(&MethodKind::KeyboardInteractive) && !skip_questions;
            let outcome = if questions {
                self.with_questions(note.take()).await?
            } else if methods.contains(&MethodKind::Password) {
                self.with_password(note.take()).await?
            } else if failed > 0 {
                return Err(SessionError::LoginFailed { attempts: failed });
            } else if !methods.contains(&MethodKind::PublicKey) {
                return Err(SessionError::NoLoginMethod);
            } else if key_given {
                return Err(SessionError::KeyRefused);
            } else {
                return Err(SessionError::KeyNeeded);
            };
            let Outcome::Refused {
                remaining,
                partial,
                asked,
            } = outcome
            else {
                return Ok(());
            };
            methods = remaining;
            if partial {
                skip_questions = false;
            } else if asked {
                failed += 1;
                if failed == ATTEMPTS {
                    break;
                }
                note = again("The login was not accepted.", failed + 1);
            } else {
                // Refused without a question: this method is not really there.
                skip_questions = true;
            }
        }
        Err(SessionError::LoginFailed { attempts: failed })
    }

    async fn with_key(
        &mut self,
        key: KeyFile,
        passphrase: Option<SecretString>,
    ) -> Result<Outcome, SessionError> {
        let key = Arc::new(key.unlock(passphrase, self.context).await?);
        let hash = self.hash_for(key.algorithm()).await?;
        let key = PrivateKeyWithHashAlg::new(key, hash);
        let result = reply(self.handle.authenticate_publickey(self.user, key)).await?;
        Ok(Outcome::new(result, false))
    }

    /// The hash to sign with. Only RSA keys leave a choice.
    async fn hash_for(&self, algorithm: Algorithm) -> Result<Option<HashAlg>, SessionError> {
        if !algorithm.is_rsa() {
            return Ok(None);
        }
        let best = reply(self.handle.best_supported_rsa_hash()).await?;
        Ok(rsa_hash(best, self.allows_sha1))
    }

    /// Tries one key after the other.
    async fn with_agent(&mut self, mut agent: Agent) -> Result<Outcome, SessionError> {
        let mut last = Outcome::Refused {
            remaining: MethodSet::empty(),
            partial: false,
            asked: false,
        };
        let mut unsigned = 0;
        let keys = agent.keys(self.handle).await?;
        let count = keys.len();
        for key in keys {
            let hash = self.hash_for(key.algorithm()).await?;
            let request =
                self.handle
                    .authenticate_publickey_with(self.user, key, hash, &mut agent.client);
            // Some agents ask the user before they sign, which takes time.
            match timeout(LOGIN_REPLY_TIMEOUT, request).await {
                Ok(Ok(result)) => {
                    // russh reports a closed connection like a refusal.
                    if self.handle.is_closed() {
                        return Err(SessionError::ConnectionLost);
                    }
                    last = Outcome::new(result, false);
                }
                Ok(Err(AgentAuthError::Send(_))) => return Err(SessionError::ConnectionLost),
                // The user said no, or the key is gone. The next one may work.
                Ok(Err(AgentAuthError::Key(_))) => {
                    unsigned += 1;
                    continue;
                }
                Err(_) => return Err(SessionError::LoginTimeout),
            }
            let done = match &last {
                Outcome::Success => true,
                Outcome::Refused {
                    remaining, partial, ..
                } => *partial || !remaining.contains(&MethodKind::PublicKey),
            };
            if done {
                break;
            }
        }
        if unsigned == count {
            return Err(SessionError::AgentRefused);
        }
        Ok(last)
    }

    async fn with_password(&mut self, note: Option<String>) -> Result<Outcome, SessionError> {
        let password = match self.given.take() {
            Some(password) => password,
            None => {
                let kind = SecretKind::Password {
                    target: self.target.clone(),
                };
                self.context
                    .ask(|reply| Prompt::Secret {
                        hop: self.context.hop.clone(),
                        kind,
                        note,
                        reply,
                    })
                    .await
                    .ok_or(SessionError::Cancelled)?
            }
        };
        // russh takes an ordinary string. This copy cannot be wiped by us.
        let request = self
            .handle
            .authenticate_password(self.user, password.expose_secret());
        Ok(Outcome::new(reply(request).await?, true))
    }

    async fn with_questions(&mut self, mut note: Option<String>) -> Result<Outcome, SessionError> {
        use KeyboardInteractiveAuthResponse as Response;
        let start = self
            .handle
            .authenticate_keyboard_interactive_start(self.user, None);
        let mut response = reply(start).await?;
        let mut asked = false;
        for _ in 0..MAX_ROUNDS {
            let answers = match response {
                Response::Success => return Ok(Outcome::Success),
                Response::Failure {
                    remaining_methods,
                    partial_success,
                } => {
                    return Ok(Outcome::Refused {
                        remaining: remaining_methods,
                        partial: partial_success,
                        asked,
                    });
                }
                Response::InfoRequest { prompts, .. } if prompts.is_empty() => Vec::new(),
                Response::InfoRequest { prompts, .. } if prompts.len() > MAX_QUESTIONS => {
                    return Err(SessionError::NoLoginMethod);
                }
                Response::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => {
                    asked = true;
                    if let [only] = prompts.as_slice()
                        && !only.echo
                        && only.prompt.to_lowercase().contains("password")
                        && let Some(password) = self.given.take()
                    {
                        // Just the password, which was typed already.
                        let answers = vec![password.expose_secret().to_owned()];
                        let request = self
                            .handle
                            .authenticate_keyboard_interactive_respond(answers);
                        response = reply(request).await?;
                        continue;
                    }
                    let questions = prompts
                        .into_iter()
                        .map(|p| Question {
                            text: clean(&p.prompt, 500),
                            visible: p.echo,
                        })
                        .collect();
                    let (target, note) = (self.target.clone(), note.take());
                    self.context
                        .ask(|reply| Prompt::Questions {
                            hop: self.context.hop.clone(),
                            target,
                            title: clean(&name, 200),
                            instructions: clean(&instructions, 2000),
                            questions,
                            note,
                            reply,
                        })
                        .await
                        .ok_or(SessionError::Cancelled)?
                }
            };
            let answers = answers
                .iter()
                .map(|a| a.expose_secret().to_owned())
                .collect();
            let request = self
                .handle
                .authenticate_keyboard_interactive_respond(answers);
            response = reply(request).await?;
        }
        Err(SessionError::NoLoginMethod)
    }
}

async fn reply<T>(
    request: impl Future<Output = Result<T, russh::Error>>,
) -> Result<T, SessionError> {
    match timeout(LOGIN_REPLY_TIMEOUT, request).await {
        Ok(result) => result.map_err(SessionError::from),
        Err(_) => Err(SessionError::LoginTimeout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsa_keys_sign_with_sha1_only_if_allowed() {
        let (sha256, sha512) = (Some(HashAlg::Sha256), Some(HashAlg::Sha512));
        for allows_sha1 in [false, true] {
            assert_eq!(rsa_hash(Some(sha512), allows_sha1), sha512);
        }
        for best in [None, Some(None)] {
            assert_eq!(rsa_hash(best, false), sha256);
            assert_eq!(rsa_hash(best, true), None);
        }
    }
}
