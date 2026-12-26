//! Settings in words.

use ropewalk_core::highlight::{HighlightSet, Ink};
use ropewalk_core::inventory::Summary;
use ropewalk_core::settings::{
    Effective, Field, Highlight, Jump, Label, LabelColor, Logging, Login, Origin, Scheme, Settings,
};
use ropewalk_core::tree::{Id, Tree};
use ropewalk_core::vault::{Vault, VaultError};

use crate::safe::Safe;

/// So many places are named when something in use is deleted.
const USES_SHOWN: usize = 8;

/// To be shown where logging can be switched on.
pub const LOGS_ARE_PRIVATE: &str = "Logs contain everything the server shows, which can include \
                                    sensitive data. What you type is not logged, unless the \
                                    server repeats it.";

pub const NO_CREDENTIAL: &str = "credential that no longer exists";
pub const NO_JUMP_HOST: &str = "connection that no longer exists";
pub const NO_HIGHLIGHT_SET: &str = "set that no longer exists";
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

pub fn label(label: &Label) -> &str {
    match label {
        Label::None => "none",
        Label::Shown { text, .. } => text,
    }
}

pub fn label_color(color: LabelColor) -> &'static str {
    match color {
        LabelColor::Red => "Red",
        LabelColor::Orange => "Orange",
        LabelColor::Green => "Green",
        LabelColor::Teal => "Teal",
        LabelColor::Blue => "Blue",
        LabelColor::Purple => "Purple",
        LabelColor::Grey => "Grey",
    }
}

pub fn scheme(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::RopewalkDark => "Ropewalk dark",
        Scheme::RopewalkLight => "Ropewalk light",
        Scheme::HighContrast => "High contrast",
    }
}

pub fn highlight(sets: &[HighlightSet], highlight: Highlight) -> String {
    match highlight.set() {
        None => "none".into(),
        Some(id) => match sets.iter().find(|set| set.id == id) {
            Some(set) => set.name.clone(),
            None => NO_HIGHLIGHT_SET.into(),
        },
    }
}

pub fn ink(ink: Ink) -> &'static str {
    match ink {
        Ink::Black => "Black",
        Ink::Red => "Red",
        Ink::Green => "Green",
        Ink::Yellow => "Yellow",
        Ink::Blue => "Blue",
        Ink::Magenta => "Magenta",
        Ink::Cyan => "Cyan",
        Ink::White => "White",
        Ink::BrightBlack => "Bright black",
        Ink::BrightRed => "Bright red",
        Ink::BrightGreen => "Bright green",
        Ink::BrightYellow => "Bright yellow",
        Ink::BrightBlue => "Bright blue",
        Ink::BrightMagenta => "Bright magenta",
        Ink::BrightCyan => "Bright cyan",
        Ink::BrightWhite => "Bright white",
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

/// The name of a setting as in the dialogs.
pub fn field(field: Field) -> &'static str {
    match field {
        Field::Login => "Login",
        Field::Jump => "Jump host",
        Field::Logging => "Logging",
        Field::Commands => "After login",
        Field::Label => "Label",
        Field::Colors => "Colours",
        Field::Highlight => "Highlighting",
    }
}

/// The value of one setting.
pub fn setting(field: Field, settings: &Settings, tree: &Tree, safe: &Safe) -> String {
    let value = match field {
        Field::Login => settings.login.as_ref().map(|l| login(l, &safe.vault)),
        Field::Jump => settings.jump.map(|j| jump(tree, j)),
        Field::Logging => settings.logging.map(|l| logging(l).to_owned()),
        Field::Commands => settings.commands.as_deref().map(commands),
        Field::Label => settings.label.as_ref().map(|l| label(l).to_owned()),
        Field::Colors => settings.colors.map(|s| scheme(s).to_owned()),
        Field::Highlight => settings
            .highlight
            .map(|h| highlight(&safe.library.highlight_sets(), h)),
    };
    value.unwrap_or_else(|| "from folder".into())
}

/// "Production / DC1 / web-01"
pub fn full_path(tree: &Tree, id: Id) -> String {
    let mut path = tree.path(id);
    path.extend(tree.get(id).map(|item| item.name.as_str()));
    path.join(" / ")
}

/// One line for each place where something is used, up to a limit.
pub fn uses(tree: &Tree, ids: &[Id], templates: &[String]) -> String {
    let items = ids.iter().map(|id| full_path(tree, *id));
    let templates = templates.iter().map(|name| format!("Template “{name}”"));
    let mut text: String = items
        .chain(templates.clone())
        .take(USES_SHOWN)
        .map(|line| line + "\n")
        .collect();
    let all = ids.len() + templates.len();
    if all > USES_SHOWN {
        text += &format!("and {} more\n", all - USES_SHOWN);
    }
    text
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

// Inventories

/// "a, b and c"
pub fn list(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// "142 devices and 38 virtual machines in 12 groups"
pub fn summary(summary: &Summary) -> String {
    let devices = summary.devices.iter();
    let devices: Vec<_> = devices.map(|(n, word)| format!("{n} {word}")).collect();
    format!("{} in {}", list(&devices), count(summary.groups, "group"))
}

/// Day and time in the local time zone.
pub fn time(seconds: u64) -> String {
    let time = i64::try_from(seconds).ok();
    let time = time.and_then(|time| gtk::glib::DateTime::from_unix_local(time).ok());
    let text = time.and_then(|time| time.format("%Y-%m-%d %H:%M").ok());
    text.map_or("at an unknown time".into(), Into::into)
}
