//! Parsing of `user@host[:port]`.

use std::fmt;
use std::net::Ipv6Addr;
use std::str::FromStr;

use thiserror::Error;

pub const DEFAULT_PORT: u16 = 22;

/// Where to connect to, and as whom.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    /// `None` if it still has to be asked for.
    pub user: Option<String>,
    /// Host name or IP address, without brackets.
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum AddressError {
    #[error("The user name is missing. Use the form user@host.")]
    MissingUser,
    #[error("The host is missing. Use the form user@host.")]
    MissingHost,
    #[error("The user name contains characters that are not allowed.")]
    BadUser,
    #[error("The host name contains characters that are not allowed.")]
    BadHost,
    #[error("The port must be a number from 1 to 65535.")]
    BadPort,
    #[error("Put an IPv6 address in brackets, for example user@[2001:db8::1]:22.")]
    UnbracketedIpv6,
    #[error("A key fingerprint has the form SHA256:… as ssh-add -l shows it.")]
    BadFingerprint,
}

pub fn check_user(user: &str) -> Result<(), AddressError> {
    if user.is_empty() {
        return Err(AddressError::MissingUser);
    }
    if user.len() > 256 || user.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(AddressError::BadUser);
    }
    Ok(())
}

/// A host name or IP address, without brackets and port.
pub fn check_host(host: &str) -> Result<(), AddressError> {
    if host.is_empty() {
        return Err(AddressError::MissingHost);
    }
    // Strict on purpose: the name is written to known_hosts, where spaces,
    // commas, wildcards and brackets have a meaning.
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%');
    if host.len() > 255 || host.starts_with('-') || !host.chars().all(allowed) {
        return Err(AddressError::BadHost);
    }
    let address = host.split_once('%').map_or(host, |(address, _)| address);
    if host.contains([':', '%']) && address.parse::<Ipv6Addr>().is_err() {
        return Err(AddressError::BadHost);
    }
    Ok(())
}

impl FromStr for Target {
    type Err = AddressError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let target = Self::with_optional_user(text)?;
        match target.user {
            Some(_) => Ok(target),
            None => Err(AddressError::MissingUser),
        }
    }
}

impl Target {
    /// Like parsing, but the user name may be missing.
    pub fn with_optional_user(text: &str) -> Result<Self, AddressError> {
        // The last @ separates: some systems use names like user@domain.
        let (user, rest) = match text.rsplit_once('@') {
            Some((user, rest)) => {
                check_user(user)?;
                (Some(user), rest)
            }
            None => (None, text),
        };

        let (host, port) = if let Some(rest) = rest.strip_prefix('[') {
            let (host, after) = rest.split_once(']').ok_or(AddressError::BadHost)?;
            let address = host.split_once('%').map_or(host, |(address, _)| address);
            if address.parse::<Ipv6Addr>().is_err() {
                return Err(AddressError::BadHost);
            }
            match after {
                "" => (host, None),
                _ => (
                    host,
                    Some(after.strip_prefix(':').ok_or(AddressError::BadPort)?),
                ),
            }
        } else if rest.matches(':').count() > 1 {
            return Err(AddressError::UnbracketedIpv6);
        } else {
            match rest.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (rest, None),
            }
        };

        check_host(host)?;
        let port = match port {
            None => DEFAULT_PORT,
            Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => match p.parse() {
                Ok(0) | Err(_) => return Err(AddressError::BadPort),
                Ok(port) => port,
            },
            Some(_) => return Err(AddressError::BadPort),
        };

        Ok(Self {
            user: user.map(str::to_owned),
            host: host.to_owned(),
            port,
        })
    }

    /// `host`, or `host:port` if the port is not the usual one.
    pub fn address(&self) -> String {
        match (self.port, self.host.contains(':')) {
            (DEFAULT_PORT, _) => self.host.clone(),
            (port, true) => format!("[{}]:{port}", self.host),
            (port, false) => format!("{}:{port}", self.host),
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(user) = &self.user {
            write!(f, "{user}@")?;
        }
        f.write_str(&self.address())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<(String, String, u16), AddressError> {
        text.parse::<Target>()
            .map(|t| (t.user.unwrap(), t.host, t.port))
    }

    #[test]
    fn accepts_the_usual_forms() {
        let ok = |u: &str, h: &str, p| Ok((u.to_owned(), h.to_owned(), p));
        assert_eq!(parse("deploy@web-01"), ok("deploy", "web-01", 22));
        assert_eq!(parse("a@10.0.0.1:2222"), ok("a", "10.0.0.1", 2222));
        assert_eq!(parse("a@[2001:db8::1]"), ok("a", "2001:db8::1", 22));
        assert_eq!(parse("a@[fe80::1%eth0]:23"), ok("a", "fe80::1%eth0", 23));
        assert_eq!(parse("me@corp@host"), ok("me@corp", "host", 22));
    }

    #[test]
    fn refuses_everything_else() {
        use AddressError::*;
        for (text, error) in [
            ("host", MissingUser),
            ("@host", MissingUser),
            ("a@", MissingHost),
            ("a@:22", MissingHost),
            ("a b@host", BadUser),
            ("a@ho st", BadHost),
            ("a@host,other", BadHost),
            ("a@*", BadHost),
            ("a@-oProxy", BadHost),
            ("a@[nonsense]", BadHost),
            ("a@h:0", BadPort),
            ("a@h:", BadPort),
            ("a@h:+22", BadPort),
            ("a@h:65536", BadPort),
            ("a@2001:db8::1", UnbracketedIpv6),
        ] {
            assert_eq!(parse(text), Err(error), "{text}");
        }
    }

    #[test]
    fn the_user_can_be_optional() {
        let parse = |text| Target::with_optional_user(text).map(|t| t.to_string());
        assert_eq!(parse("web-01:2222").as_deref(), Ok("web-01:2222"));
        assert_eq!(parse("[::1]:2222").as_deref(), Ok("[::1]:2222"));
        assert_eq!(parse("a@web-01").as_deref(), Ok("a@web-01"));
        assert_eq!(parse("@web-01"), Err(AddressError::MissingUser));
        assert_eq!(parse(""), Err(AddressError::MissingHost));
    }

    #[test]
    fn checks_a_host_without_port() {
        for host in [
            "web-01.example.net",
            "10.0.0.1",
            "2001:db8::1",
            "fe80::1%eth0",
        ] {
            assert_eq!(check_host(host), Ok(()), "{host}");
        }
        for host in ["", "web:22", "[::1]", "a b", "me@web"] {
            assert!(check_host(host).is_err(), "{host}");
        }
    }

    #[test]
    fn shows_the_port_only_when_unusual() {
        for text in ["a@h", "a@h:2222", "a@[::1]:2222"] {
            assert_eq!(text.parse::<Target>().unwrap().to_string(), text);
        }
    }
}
