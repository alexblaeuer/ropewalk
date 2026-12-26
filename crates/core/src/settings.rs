//! Settings of folders and connections, and how they are inherited.

use serde::{Deserialize, Serialize};

use crate::address::{AddressError, check_user};
use crate::text::is_plain;
use crate::tree::Id;

const MAX_COMMANDS: usize = 100;
const MAX_COMMAND_BYTES: usize = 4096;

/// How to log in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Login {
    /// Ask at each connect.
    Ask {
        /// Without it, the user name is asked for as well.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user: Option<String>,
    },
    /// User name and password or key from the vault. Only the ID is stored here.
    Credential { id: Id },
    /// A key from the SSH agent.
    Agent {
        user: String,
        /// `SHA256:...` of the only key to try. Without it, any of the first few.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
}

impl Default for Login {
    fn default() -> Self {
        Self::Ask { user: None }
    }
}

impl Login {
    pub fn check(&self) -> Result<(), AddressError> {
        match self {
            Self::Ask { user: Some(user) } => check_user(user),
            Self::Ask { user: None } | Self::Credential { .. } => Ok(()),
            Self::Agent { user, key } => {
                check_user(user)?;
                match key {
                    Some(key) if !is_fingerprint(key) => Err(AddressError::BadFingerprint),
                    _ => Ok(()),
                }
            }
        }
    }

    /// The user name, if it is known without the vault.
    pub fn user(&self) -> Option<&str> {
        match self {
            Self::Ask { user } => user.as_deref(),
            Self::Agent { user, .. } => Some(user),
            Self::Credential { .. } => None,
        }
    }

    pub fn credential(&self) -> Option<Id> {
        match self {
            Self::Ask { .. } | Self::Agent { .. } => None,
            Self::Credential { id } => Some(*id),
        }
    }
}

/// Whether this is a SHA-256 fingerprint as OpenSSH shows it.
fn is_fingerprint(text: &str) -> bool {
    text.strip_prefix("SHA256:")
        .and_then(|hash| data_encoding::BASE64_NOPAD.decode(hash.as_bytes()).ok())
        .is_some_and(|hash| hash.len() == 32)
}

/// What a connection goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Jump {
    #[default]
    None,
    /// Another connection in the tree.
    Via(Id),
}

impl Jump {
    pub fn host(self) -> Option<Id> {
        match self {
            Self::None => None,
            Self::Via(id) => Some(id),
        }
    }
}

/// Lines to send after the login. Each has to be a single line that can be
/// typed.
pub(crate) fn are_commands(lines: &[String]) -> bool {
    lines.len() <= MAX_COMMANDS
        && lines
            .iter()
            .all(|line| line.len() <= MAX_COMMAND_BYTES && is_plain(line))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Logging {
    #[default]
    Off,
    Plain,
    Raw,
}

/// The same set for folders and connections. `None` means "from the folder".
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Lines to send after the login. An empty list means "none".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logging: Option<Logging>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<Jump>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<Login>,
}

impl Settings {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Where a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The item itself.
    Own,
    Folder(Id),
    /// It is set nowhere.
    Default,
}

/// A value as it applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective<T> {
    pub value: T,
    pub origin: Origin,
}

/// The nearest value wins. `chain` starts with the item itself and goes up.
/// Values are never merged, and "off" or "none" are values like all others.
pub fn nearest<T: Clone + Default>(
    chain: impl IntoIterator<Item = (Origin, Option<T>)>,
) -> Effective<T> {
    chain
        .into_iter()
        .find_map(|(origin, value)| value.map(|value| Effective { value, origin }))
        .unwrap_or_else(|| Effective {
            value: T::default(),
            origin: Origin::Default,
        })
}
