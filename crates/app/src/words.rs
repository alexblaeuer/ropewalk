//! Settings in words.

use ropewalk_core::settings::{Effective, Logging, Login, Origin};
use ropewalk_core::tree::Tree;

/// To be shown wherever logging can be switched on. Goes away with M5.
pub const NO_LOGS_YET: &str = "Logs are not written yet";

pub fn login(login: &Login) -> String {
    match login {
        Login::Ask { user: Some(user) } => format!("{user}, asks for the password"),
        Login::Ask { user: None } => "asks for user name and password".into(),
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
