//! Settings in words.

use ropewalk_core::algorithms::{Algorithms, Purpose, Strength};
use ropewalk_core::highlight::{HighlightSet, Ink};
use ropewalk_core::inventory::{Changes, Summary};
use ropewalk_core::settings::{
    Commands, Field, Highlight, Jump, Label, LabelColor, Logging, Login, Scheme, Settings,
};
use ropewalk_core::tree::{Id, Tree};
use ropewalk_core::vault::{Secret, Vault, VaultError};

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
pub const WEAK_IS_RISKY: &str = "With weak or insecure methods, somebody on the network may be \
                                 able to read or change a session. Allow them only for servers \
                                 that support nothing better.";
pub const OWN_LOGIN: &str = "Only this entry and what inherits from it can use this login. It is \
                             kept encrypted in the vault.";
pub const NO_OWN_LOGIN: &str = "own login that is not in the vault";
pub const LOCKED_OWN_LOGIN: &str = "own login (vault locked)";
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
        Login::Own { id } => match vault.get(*id) {
            Ok(own) => match &own.secret {
                Secret::Password(_) => format!("{}, saved password", own.user),
                Secret::KeyFile { path, .. } => format!("{}, key file {path}", own.user),
            },
            Err(VaultError::NoCredential) => NO_OWN_LOGIN.into(),
            Err(_) => LOCKED_OWN_LOGIN.into(),
        },
        Login::Agent { user, key: None } => format!("{user}, SSH agent"),
        Login::Agent { user, key: Some(_) } => format!("{user}, SSH agent with a chosen key"),
    }
}

pub fn purpose(purpose: Purpose) -> &'static str {
    match purpose {
        Purpose::KeyExchange => "Key exchange",
        Purpose::HostKey => "Host keys",
        Purpose::Encryption => "Encryption",
        Purpose::Integrity => "Integrity check",
    }
}

/// ", 2 weak, 1 insecure", or nothing.
pub fn outdated(weak: usize, insecure: usize) -> String {
    let counts = [(weak, Strength::Weak), (insecure, Strength::Insecure)];
    let counts = counts.into_iter().filter(|(count, _)| *count > 0);
    counts
        .map(|(count, strength)| format!(", {count} {}", strength.name()))
        .collect()
}

/// All methods down to this strength, as a choice.
pub fn weakest_allowed(strength: Strength) -> &'static str {
    match strength {
        Strength::Strong => "Strong only",
        Strength::Acceptable => "Strong and acceptable",
        Strength::Weak => "Also weak",
        Strength::Insecure => "All, also insecure",
    }
}

pub fn algorithms(algorithms: &Algorithms) -> String {
    let count = |strength| algorithms.count(strength);
    match algorithms {
        Algorithms::From(weakest) => weakest_allowed(*weakest).to_lowercase(),
        Algorithms::Own(_) if algorithms.is_secure() => "own selection, nothing weak".into(),
        Algorithms::Own(_) => {
            let outdated = outdated(count(Strength::Weak), count(Strength::Insecure));
            format!("own selection{outdated}")
        }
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
        LabelColor::Gray => "Gray",
    }
}

pub fn scheme(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::RopewalkDark => "Ropewalk dark",
        Scheme::RopewalkLight => "Ropewalk light",
        Scheme::BlackAndWhite => "Black and white",
        Scheme::BlackAndGreen => "Black and green",
        Scheme::BlackAndYellow => "Black and yellow",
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

pub fn commands(commands: &Commands) -> String {
    match commands.lines.len() {
        0 => "none".into(),
        lines if commands.off => format!("{}, switched off", count(lines, "line")),
        lines => count(lines, "line"),
    }
}

/// The name of a setting as in the dialogs.
pub fn field(field: Field) -> &'static str {
    match field {
        Field::Login => "Login",
        Field::Jump => "Jump host",
        Field::Algorithms => "Algorithms",
        Field::Logging => "Logging",
        Field::Commands => "After login",
        Field::Label => "Label",
        Field::Colors => "Colors",
        Field::Highlight => "Highlighting",
    }
}

/// The value of one setting.
pub fn setting(field: Field, settings: &Settings, tree: &Tree, safe: &Safe) -> String {
    let value = match field {
        Field::Login => settings.login.as_ref().map(|l| login(l, &safe.vault)),
        Field::Jump => settings.jump.map(|j| jump(tree, j)),
        Field::Algorithms => settings.algorithms.as_ref().map(algorithms),
        Field::Logging => settings.logging.map(|l| logging(l).to_owned()),
        Field::Commands => settings.commands.as_ref().map(commands),
        Field::Label => settings.label.as_ref().map(|l| label(l).to_owned()),
        Field::Colors => settings.colors.map(|s| scheme(s).to_owned()),
        Field::Highlight => settings
            .highlight
            .map(|h| highlight(&safe.library.highlight_sets(), h)),
    };
    value.unwrap_or_else(|| "from folder".into())
}

/// The same, but what is not set has its usual value.
pub fn setting_or_default(field: Field, settings: Settings, tree: &Tree, safe: &Safe) -> String {
    let scheme = safe.library.default_scheme();
    let all = Settings {
        commands: settings.commands.or(Some(Commands::default())),
        logging: settings.logging.or(Some(Logging::default())),
        colors: settings.colors.or(Some(scheme)),
        highlight: settings.highlight.or(Some(Highlight::None)),
        label: settings.label.or(Some(Label::None)),
        jump: settings.jump.or(Some(Jump::None)),
        login: settings.login.or(Some(Login::default())),
        algorithms: settings.algorithms.or(Some(Algorithms::default())),
    };
    setting(field, &all, tree, safe)
}

/// "Set here: Login, Jump host", or nothing.
pub fn set_here(own: &[Field]) -> Option<String> {
    let names: Vec<_> = own.iter().map(|own| field(*own)).collect();
    (!names.is_empty()).then(|| format!("Set here: {}", names.join(", ")))
}

/// "Affects 5 connections, 1 has its own". `one` is a connection or a device.
pub fn affected(connections: usize, others: usize, one: &str) -> String {
    let affects = match connections {
        0 => format!("Affects no {one}s"),
        connections => format!("Affects {}", count(connections, one)),
    };
    match others {
        0 => affects,
        1 => format!("{affects}, 1 has its own"),
        others => format!("{affects}, {others} have their own"),
    }
}

/// "Production / DC1 / web-01"
pub fn full_path(tree: &Tree, id: Id) -> String {
    let mut path = tree.path(id);
    path.extend(tree.get(id).map(|item| item.name.as_str()));
    path.join(" / ")
}

/// One line for each place where something is used, up to a limit.
pub fn uses(tree: &Tree, ids: &[Id], templates: &[String], servers: &[String]) -> String {
    let items = ids.iter().map(|id| full_path(tree, *id));
    let templates = templates.iter().map(|name| format!("Template “{name}”"));
    let servers = servers.iter().map(|name| format!("Inventory {name}"));
    let mut text: String = items
        .chain(templates.clone())
        .chain(servers.clone())
        .take(USES_SHOWN)
        .map(|line| line + "\n")
        .collect();
    let all = ids.len() + templates.len() + servers.len();
    if all > USES_SHOWN {
        text += &format!("and {} more\n", all - USES_SHOWN);
    }
    text
}

/// Cuts off the end if it is longer.
pub fn shortened(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let start: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", start.trim_end())
}

/// "10.0.0.1:22" or "[2001:db8::1]:22"
pub fn address(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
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

/// "3 new, 1 removed, 2 changed", or `None` if nothing is different.
pub fn changes(changes: Changes) -> Option<String> {
    let counts = [
        (changes.new, "new"),
        (changes.removed, "removed"),
        (changes.changed, "changed"),
    ];
    let counts = counts.into_iter().filter(|(count, _)| *count > 0);
    let parts: Vec<_> = counts.map(|(n, word)| format!("{n} {word}")).collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// "less than a minute", "3 hours"
pub fn duration(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => return "less than a minute".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    self::count(count as usize, unit)
}

fn local(seconds: u64) -> Option<gtk::glib::DateTime> {
    let time = i64::try_from(seconds).ok()?;
    gtk::glib::DateTime::from_unix_local(time).ok()
}

/// As short as possible: "22:40" for today, otherwise the day.
pub fn short_time(seconds: u64, now: u64) -> String {
    let (Some(time), Some(now)) = (local(seconds), local(now)) else {
        return "at an unknown time".into();
    };
    let is_today = time.ymd() == now.ymd();
    let text = time.format(if is_today { "%H:%M" } else { "%Y-%m-%d" });
    text.map_or("at an unknown time".into(), Into::into)
}

/// Day and time in the local time zone.
pub fn time(seconds: u64) -> String {
    let time = local(seconds);
    let text = time.and_then(|time| time.format("%Y-%m-%d %H:%M").ok());
    text.map_or("at an unknown time".into(), Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_who_is_affected() {
        assert_eq!(affected(6, 0, "connection"), "Affects 6 connections");
        assert_eq!(affected(1, 1, "device"), "Affects 1 device, 1 has its own");
        let none = "Affects no connections, 3 have their own";
        assert_eq!(affected(0, 3, "connection"), none);
    }

    #[test]
    fn changes_in_words() {
        let of = |new, removed, changed| {
            changes(Changes {
                new,
                removed,
                changed,
            })
        };
        assert_eq!(of(3, 1, 2).as_deref(), Some("3 new, 1 removed, 2 changed"));
        assert_eq!(of(0, 1, 0).as_deref(), Some("1 removed"));
        assert_eq!(of(0, 0, 0), None);
    }

    #[test]
    fn long_names_are_cut() {
        assert_eq!(shortened("Zürich", 6), "Zürich");
        assert_eq!(shortened("Zürich HB", 8), "Zürich…");
    }

    #[test]
    fn algorithms_in_words() {
        use ropewalk_core::algorithms::Selection;
        let own = |is_allowed: fn(Strength) -> bool| {
            algorithms(&Algorithms::Own(Selection::new(|m| is_allowed(m.strength))))
        };
        let from = |strength| algorithms(&Algorithms::From(strength));
        assert_eq!(from(Strength::Acceptable), "strong and acceptable");
        assert_eq!(from(Strength::Insecure), "all, also insecure");
        assert_eq!(
            own(|s| s == Strength::Strong),
            "own selection, nothing weak"
        );
        assert!(own(|_| true).ends_with(" weak, 1 insecure"));
    }

    #[test]
    fn durations_in_words() {
        for (seconds, text) in [
            (59, "less than a minute"),
            (60, "1 minute"),
            (7300, "2 hours"),
            (86_400, "1 day"),
            (400_000, "4 days"),
        ] {
            assert_eq!(duration(seconds), text);
        }
    }
}
