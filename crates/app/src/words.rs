//! Settings in words.

use ropewalk_core::settings::{Effective, Logging, Login, Origin};
use ropewalk_core::tree::Tree;
use ropewalk_core::vault::{Vault, VaultError};

/// To be shown where logging can be switched on.
pub const LOGS_ARE_PRIVATE: &str = "Logs contain everything the server shows, which can include \
                                    sensitive data. What you type is not logged, unless the \
                                    server repeats it.";

pub const NO_CREDENTIAL: &str = "credential that no longer exists";
pub const LOCKED_CREDENTIAL: &str = "saved credential (vault locked)";

/// The names of credentials are secret too, so they need an open vault.
pub fn login(login: &Login, vault: &Vault) -> String {
    match login {
        Login::Ask { user: Some(user) } => format!("{user}, asks for the password"),
        Login::Ask { user: None } => "asks for user name and password".into(),
        Login::Credential { id } => match vault.get(*id) {
            Ok(credential) => format!("credential {} ({})", credential.name, credential.user),
            Err(VaultError::NoCredential) => NO_CREDENTIAL.into(),
            Err(_) => LOCKED_CREDENTIAL.into(),
        },
    }
}

pub fn logging(logging: Logging) -> &'static str {
    match logging {
        Logging::Off => "off",
        Logging::Plain => "plain text",
        Logging::Raw => "raw",
    }
}

/// ", from folder Production", or nothing.
pub fn origin<T>(tree: &Tree, setting: &Effective<T>) -> String {
    match setting.origin {
        Origin::Folder(id) => match tree.get(id) {
            Some(folder) => format!(", from folder {}", folder.name),
            None => String::new(),
        },
        Origin::Own | Origin::Default => String::new(),
    }
}

/// "1 connection", "3 connections"
pub fn count(count: usize, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        _ => format!("{count} {one}s"),
    }
}
