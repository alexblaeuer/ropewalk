//! Settings of folders and connections, and how they are inherited.

use serde::{Deserialize, Serialize};

use crate::address::{AddressError, check_user};
use crate::tree::Id;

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
        }
    }

    /// The user name, if it is known without the vault.
    pub fn user(&self) -> Option<&str> {
        match self {
            Self::Ask { user } => user.as_deref(),
            Self::Credential { .. } => None,
        }
    }

    pub fn credential(&self) -> Option<Id> {
        match self {
            Self::Ask { .. } => None,
            Self::Credential { id } => Some(*id),
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logging: Option<Logging>,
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
