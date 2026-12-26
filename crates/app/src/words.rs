//! Settings in words.

use ropewalk_core::settings::{Effective, Jump, Logging, Login, Origin};
use ropewalk_core::tree::Tree;
use ropewalk_core::vault::{Vault, VaultError};

/// To be shown where logging can be switched on.
pub const LOGS_ARE_PRIVATE: &str = "Logs contain everything the server shows, which can include \
                                    sensitive data. What you type is not logged, unless the \
                                    server repeats it.";

pub const NO_CREDENTIAL: &str = "credential that no longer exists";
pub const NO_JUMP_HOST: &str = "connection that no longer exists";
pub const COMMANDS_ARE_READABLE: &str = "These lines are stored unencrypted. Do not put \
                                         passwords in them.";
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
        Login::Agent { user, key: None } => format!("{user}, SSH agent"),
        Login::Agent { user, key: Some(_) } => format!("{user}, SSH agent with a chosen key"),
    }
}

pub fn logging(logging: Logging) -> &'static str {
    match logging {
        Logging::Off => "off",
        Logging::Plain => "plain text",
        Logging::Raw => "raw",
    }
}

pub fn jump(tree: &Tree, jump: Jump) -> String {
    match jump.host() {
        None => "none".into(),
        Some(id) => match tree.get(id) {
            Some(item) => item.name.clone(),
            None => NO_JUMP_HOST.into(),
        },
    }
}

pub fn commands(lines: &[String]) -> String {
    match lines.len() {
        0 => "none".into(),
        lines => count(lines, "line"),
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
