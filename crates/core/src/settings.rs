//! Settings of folders and connections, and how they are inherited.

use serde::{Deserialize, Serialize};

use crate::address::{AddressError, check_user};
use crate::algorithms::Algorithms;
use crate::text::is_plain;
use crate::tree::{Id, TreeError};

const MAX_COMMANDS: usize = 100;
const MAX_COMMAND_BYTES: usize = 4096;
pub const MAX_LABEL_CHARS: usize = 30;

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
    /// The same, but entered for this entry only and offered nowhere else.
    /// Whoever changes it gets a new ID, so copies of the entry and undone
    /// changes can refer to the old one.
    Own { id: Id },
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
            Self::Ask { user: None } | Self::Credential { .. } | Self::Own { .. } => Ok(()),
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
            Self::Credential { .. } | Self::Own { .. } => None,
        }
    }

    /// Adds the name that was typed when logging in, if it asks for one.
    pub fn with_user(self, typed: Option<String>) -> Self {
        match self {
            Self::Ask { user } => Self::Ask {
                user: user.or(typed),
            },
            other => other,
        }
    }

    /// What it needs from the vault.
    pub fn credential(&self) -> Option<Id> {
        match self {
            Self::Ask { .. } | Self::Agent { .. } => None,
            Self::Credential { id } | Self::Own { id } => Some(*id),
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
fn are_commands(lines: &[String]) -> bool {
    lines.len() <= MAX_COMMANDS
        && lines
            .iter()
            .all(|line| line.len() <= MAX_COMMAND_BYTES && is_plain(line))
}

/// Lines to send after the login. No lines means "none".
///
/// In files this is a plain list, except while it is switched off.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "CommandsEntry", into = "CommandsEntry")]
pub struct Commands {
    pub lines: Vec<String>,
    /// They came with an import and were not confirmed yet. Then nothing is
    /// sent, also nothing from a folder further up.
    pub off: bool,
}

impl Commands {
    /// What a session really sends.
    pub fn to_send(self) -> Vec<String> {
        if self.off { Vec::new() } else { self.lines }
    }
}

impl From<Vec<String>> for Commands {
    fn from(lines: Vec<String>) -> Self {
        Self { lines, off: false }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum CommandsEntry {
    On(Vec<String>),
    Off(SwitchedOff),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchedOff {
    switched_off: Vec<String>,
}

impl From<CommandsEntry> for Commands {
    fn from(entry: CommandsEntry) -> Self {
        match entry {
            CommandsEntry::On(lines) => lines.into(),
            CommandsEntry::Off(SwitchedOff { switched_off }) => Self {
                off: !switched_off.is_empty(),
                lines: switched_off,
            },
        }
    }
}

impl From<Commands> for CommandsEntry {
    fn from(commands: Commands) -> Self {
        if commands.off {
            Self::Off(SwitchedOff {
                switched_off: commands.lines,
            })
        } else {
            Self::On(commands.lines)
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

/// Yellow is missing on purpose: in Ropewalk it means "receives commands".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LabelColor {
    Red,
    Orange,
    Green,
    Teal,
    Blue,
    Purple,
    Gray,
}

impl LabelColor {
    pub const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Green,
        Self::Teal,
        Self::Blue,
        Self::Purple,
        Self::Gray,
    ];
}

/// A short text that marks sessions, for example "PRODUCTION" in red.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Label {
    #[default]
    None,
    Shown {
        text: String,
        color: LabelColor,
    },
}

impl Label {
    /// The text is required, so that the meaning never depends on the color.
    fn is_valid(&self) -> bool {
        match self {
            Self::None => true,
            Self::Shown { text, .. } => {
                !text.trim().is_empty() && text.chars().count() <= MAX_LABEL_CHARS && is_plain(text)
            }
        }
    }
}

/// Colors of the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scheme {
    #[default]
    RopewalkDark,
    RopewalkLight,
    /// Also stands in for the former high-contrast scheme in older files.
    #[serde(alias = "high-contrast")]
    BlackAndWhite,
    BlackAndGreen,
    BlackAndYellow,
}

impl Scheme {
    pub const ALL: [Self; 5] = [
        Self::RopewalkDark,
        Self::RopewalkLight,
        Self::BlackAndWhite,
        Self::BlackAndGreen,
        Self::BlackAndYellow,
    ];
}

/// Which words are colored in the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Highlight {
    #[default]
    None,
    /// A highlight set.
    Set(Id),
}

impl Highlight {
    pub fn set(self) -> Option<Id> {
        match self {
            Self::None => None,
            Self::Set(id) => Some(id),
        }
    }
}

/// The same set for folders and connections. `None` means "from the folder".
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<Commands>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logging: Option<Logging>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<Scheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<Highlight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<Label>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<Jump>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<Login>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algorithms: Option<Algorithms>,
}

impl Settings {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Those with a value of their own, in the order of the dialogs.
    pub fn own_fields(&self) -> Vec<Field> {
        let all = Field::ALL.into_iter();
        all.filter(|field| field.is_set(self)).collect()
    }

    pub fn uses_credential(&self, id: Id) -> bool {
        self.login.as_ref().and_then(Login::credential) == Some(id)
    }

    pub fn uses_highlight(&self, id: Id) -> bool {
        self.highlight.and_then(Highlight::set) == Some(id)
    }

    /// Whether one of these connections is its jump host.
    pub fn uses_as_jump(&self, hosts: &[Id]) -> bool {
        let host = self.jump.and_then(Jump::host);
        host.is_some_and(|host| hosts.contains(&host))
    }

    pub fn check(&self) -> Result<(), TreeError> {
        if let Some(login) = &self.login {
            login.check()?;
        }
        if let Some(commands) = &self.commands
            && !are_commands(&commands.lines)
        {
            return Err(TreeError::BadCommands);
        }
        if let Some(label) = &self.label
            && !label.is_valid()
        {
            return Err(TreeError::BadLabel);
        }
        if let Some(Algorithms::Own(selection)) = &self.algorithms
            && let Some(purpose) = selection.gap()
        {
            return Err(TreeError::NoMethod(purpose.name()));
        }
        Ok(())
    }
}

/// One of the [`Settings`], in the order of the dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Login,
    Jump,
    Algorithms,
    Logging,
    Commands,
    Label,
    Colors,
    Highlight,
}

impl Field {
    pub const ALL: [Self; 8] = [
        Self::Login,
        Self::Jump,
        Self::Algorithms,
        Self::Logging,
        Self::Commands,
        Self::Label,
        Self::Colors,
        Self::Highlight,
    ];

    /// Whether it has a value of its own, also "none" or "off".
    pub(crate) fn is_set(self, settings: &Settings) -> bool {
        self.copy(settings, &mut Settings::default())
    }

    /// Copies only this setting. Returns whether it was different.
    pub(crate) fn copy(self, from: &Settings, to: &mut Settings) -> bool {
        fn set<T: Clone + PartialEq>(from: &T, to: &mut T) -> bool {
            let differs = from != to;
            if differs {
                to.clone_from(from);
            }
            differs
        }
        match self {
            Self::Login => set(&from.login, &mut to.login),
            Self::Jump => set(&from.jump, &mut to.jump),
            Self::Algorithms => set(&from.algorithms, &mut to.algorithms),
            Self::Logging => set(&from.logging, &mut to.logging),
            Self::Commands => set(&from.commands, &mut to.commands),
            Self::Label => set(&from.label, &mut to.label),
            Self::Colors => set(&from.colors, &mut to.colors),
            Self::Highlight => set(&from.highlight, &mut to.highlight),
        }
    }
}

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The item itself.
    Own,
    Folder(Id),
    /// An inventory server or one of its groups, by name.
    Inventory(String),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_name_is_added_only_where_one_is_missing() {
        let ask = |user: Option<&str>| Login::Ask {
            user: user.map(Into::into),
        };
        let typed = || Some("typed".to_owned());
        assert_eq!(ask(None).with_user(typed()), ask(Some("typed")));
        assert_eq!(ask(None).with_user(None), ask(None));
        assert_eq!(ask(Some("known")).with_user(typed()), ask(Some("known")));
        let saved = Login::Credential { id: Id::new_v4() };
        assert_eq!(saved.clone().with_user(typed()), saved);
    }
}
