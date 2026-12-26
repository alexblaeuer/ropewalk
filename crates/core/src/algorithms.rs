//! The SSH methods that a session may use, how secure they are, and the
//! setting that allows them.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// What a method is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Purpose {
    KeyExchange,
    HostKey,
    Encryption,
    Integrity,
}

impl Purpose {
    pub const ALL: [Self; 4] = [
        Self::KeyExchange,
        Self::HostKey,
        Self::Encryption,
        Self::Integrity,
    ];

    /// "key exchange method"
    pub fn name(self) -> &'static str {
        match self {
            Self::KeyExchange => "key exchange method",
            Self::HostKey => "host key type",
            Self::Encryption => "encryption method",
            Self::Integrity => "integrity check method",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Strength {
    /// Allowed unless something else is set.
    Secure,
    /// Outdated, but no practical attack on a session is known.
    Weak,
    /// Within reach of a strong attacker.
    Insecure,
}

impl Strength {
    pub fn name(self) -> &'static str {
        match self {
            Self::Secure => "secure",
            Self::Weak => "weak",
            Self::Insecure => "insecure",
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Method {
    pub purpose: Purpose,
    /// As in the SSH protocol.
    pub name: &'static str,
    pub strength: Strength,
    /// What to know about it, or nothing.
    pub remark: &'static str,
}

const fn method(
    purpose: Purpose,
    name: &'static str,
    strength: Strength,
    remark: &'static str,
) -> Method {
    Method {
        purpose,
        name,
        strength,
        remark,
    }
}

pub const SSH_RSA: &str = "ssh-rsa";
pub(crate) const GROUP_EXCHANGE_SHA1: &str = "diffie-hellman-group-exchange-sha1";

/// All methods that Ropewalk supports. For each purpose, the order is the one
/// in which they are offered, so what is weak is used only if nothing better is
/// possible. "none" is missing on purpose.
#[rustfmt::skip]
pub static METHODS: &[Method] = {
    use Purpose::{Encryption, HostKey, Integrity, KeyExchange};
    use Strength::{Insecure, Secure, Weak};
    &[
        method(KeyExchange, "mlkem768x25519-sha256", Secure, "post-quantum"),
        method(KeyExchange, "mlkem768nistp256-sha256", Secure, "post-quantum"),
        method(KeyExchange, "mlkem1024nistp384-sha384", Secure, "post-quantum"),
        method(KeyExchange, "curve25519-sha256", Secure, ""),
        method(KeyExchange, "curve25519-sha256@libssh.org", Secure, ""),
        method(KeyExchange, "ecdh-sha2-nistp256", Secure, ""),
        method(KeyExchange, "ecdh-sha2-nistp384", Secure, ""),
        method(KeyExchange, "ecdh-sha2-nistp521", Secure, ""),
        method(KeyExchange, "diffie-hellman-group-exchange-sha256", Secure, ""),
        method(KeyExchange, "diffie-hellman-group16-sha512", Secure, ""),
        method(KeyExchange, "diffie-hellman-group18-sha512", Secure, "slow"),
        method(KeyExchange, "diffie-hellman-group17-sha512", Secure, "slow"),
        method(KeyExchange, "diffie-hellman-group15-sha512", Secure, ""),
        method(KeyExchange, "diffie-hellman-group14-sha256", Secure, ""),
        method(KeyExchange, GROUP_EXCHANGE_SHA1, Weak, "uses SHA-1"),
        method(KeyExchange, "diffie-hellman-group14-sha1", Weak, "uses SHA-1"),
        method(KeyExchange, "diffie-hellman-group1-sha1", Insecure, "1024 bits only, uses SHA-1"),

        method(HostKey, "ssh-ed25519", Secure, ""),
        method(HostKey, "ecdsa-sha2-nistp256", Secure, ""),
        method(HostKey, "ecdsa-sha2-nistp384", Secure, ""),
        method(HostKey, "ecdsa-sha2-nistp521", Secure, ""),
        method(HostKey, "rsa-sha2-512", Secure, ""),
        method(HostKey, "rsa-sha2-256", Secure, ""),
        method(HostKey, "ssh-mldsa44-ed25519", Secure, "post-quantum"),
        method(HostKey, "ssh-mldsa87-p384", Secure, "post-quantum"),
        method(HostKey, SSH_RSA, Weak, "uses SHA-1, also for login with an RSA key"),

        method(Encryption, "chacha20-poly1305@openssh.com", Secure, ""),
        method(Encryption, "aes256-gcm@openssh.com", Secure, ""),
        method(Encryption, "aes128-gcm@openssh.com", Secure, ""),
        method(Encryption, "aes256-ctr", Secure, ""),
        method(Encryption, "aes192-ctr", Secure, ""),
        method(Encryption, "aes128-ctr", Secure, ""),
        method(Encryption, "aes256-cbc", Weak, "outdated CBC mode"),
        method(Encryption, "aes192-cbc", Weak, "outdated CBC mode"),
        method(Encryption, "aes128-cbc", Weak, "outdated CBC mode"),

        method(Integrity, "hmac-sha2-512-etm@openssh.com", Secure, ""),
        method(Integrity, "hmac-sha2-256-etm@openssh.com", Secure, ""),
        method(Integrity, "hmac-sha2-512", Secure, ""),
        method(Integrity, "hmac-sha2-256", Secure, ""),
        method(Integrity, "hmac-sha1-etm@openssh.com", Weak, "uses SHA-1"),
        method(Integrity, "hmac-sha1", Weak, "uses SHA-1"),
    ]
};

pub fn find(purpose: Purpose, name: &str) -> Option<&'static Method> {
    METHODS
        .iter()
        .find(|method| method.purpose == purpose && method.name == name)
}

/// The methods that are allowed, in the order of [`METHODS`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Selection(Vec<&'static Method>);

impl Selection {
    pub fn new(is_allowed: impl Fn(&Method) -> bool) -> Self {
        Self(METHODS.iter().filter(|m| is_allowed(m)).collect())
    }

    pub fn contains(&self, method: &'static Method) -> bool {
        self.0.contains(&method)
    }

    pub fn secure() -> Self {
        Self::new(|method| method.strength == Strength::Secure)
    }

    /// The first purpose for which nothing is allowed. Then no session is
    /// possible.
    pub(crate) fn gap(&self) -> Option<Purpose> {
        let is_missing = |purpose: &Purpose| !self.0.iter().any(|m| m.purpose == *purpose);
        Purpose::ALL.into_iter().find(is_missing)
    }
}

/// Which methods sessions may use.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(try_from = "Stored", into = "Stored")]
pub enum Algorithms {
    /// All that count as secure, also those that later versions add.
    #[default]
    Secure,
    /// Exactly these.
    Own(Selection),
}

impl Algorithms {
    pub fn selection(&self) -> Selection {
        match self {
            Self::Secure => Selection::secure(),
            Self::Own(selection) => selection.clone(),
        }
    }

    pub fn allowed(&self) -> Vec<&'static Method> {
        self.selection().0
    }

    pub fn allows(&self, name: &str) -> bool {
        self.allowed().iter().any(|method| method.name == name)
    }

    /// How many of the allowed methods are this strong.
    pub fn count(&self, strength: Strength) -> usize {
        let allowed = self.allowed();
        allowed.iter().filter(|m| m.strength == strength).count()
    }

    pub fn is_secure(&self) -> bool {
        self.count(Strength::Secure) == self.allowed().len()
    }
}

/// As in files.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Stored {
    Secure,
    Own(Vec<String>),
}

#[derive(Debug, Error)]
#[error("“{0}” is not an SSH method that Ropewalk supports")]
struct UnknownMethod(String);

impl TryFrom<Stored> for Algorithms {
    type Error = UnknownMethod;

    fn try_from(stored: Stored) -> Result<Self, UnknownMethod> {
        let names = match stored {
            Stored::Secure => return Ok(Self::Secure),
            Stored::Own(names) => names,
        };
        let is_known = |name: &String| METHODS.iter().any(|method| method.name == name);
        if let Some(unknown) = names.iter().find(|name| !is_known(name)) {
            return Err(UnknownMethod(crate::text::clean(unknown, 64)));
        }
        Ok(Self::Own(Selection::new(|method| {
            names.iter().any(|name| name == method.name)
        })))
    }
}

impl From<Algorithms> for Stored {
    fn from(algorithms: Algorithms) -> Self {
        match algorithms {
            Algorithms::Secure => Self::Secure,
            Algorithms::Own(Selection(methods)) => {
                Self::Own(methods.iter().map(|m| m.name.to_owned()).collect())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct File {
        algorithms: Algorithms,
    }

    #[test]
    fn names_are_unique_and_the_weak_ones_come_last() {
        let names: HashSet<_> = METHODS.iter().map(|method| method.name).collect();
        assert_eq!(names.len(), METHODS.len());
        for purpose in Purpose::ALL {
            let of = METHODS.iter().filter(|m| m.purpose == purpose);
            let strengths: Vec<_> = of.map(|m| m.strength as u8).collect();
            assert!(strengths.is_sorted(), "{purpose:?}");
        }
    }

    #[test]
    fn nothing_outdated_is_allowed_by_default() {
        let default = Algorithms::default();
        assert!(default.is_secure());
        assert_eq!(default.selection().gap(), None);
        for method in default.allowed() {
            let name = method.name;
            assert!(!name.ends_with("sha1") && !name.contains("sha1-"), "{name}");
            assert!(!name.ends_with("-cbc") && name != SSH_RSA, "{name}");
        }
    }

    #[test]
    fn survives_a_file_in_any_order() {
        let own = Algorithms::Own(Selection::new(|m| m.strength != Strength::Insecure));
        for algorithms in [Algorithms::Secure, own] {
            let file = File { algorithms };
            let text = toml::to_string(&file).unwrap();
            assert_eq!(toml::from_str::<File>(&text).unwrap(), file, "{text}");
        }
        let mixed = "algorithms = { own = [\"hmac-sha1\", \"ssh-rsa\", \"hmac-sha1\"] }";
        let file: File = toml::from_str(mixed).unwrap();
        let names: Vec<_> = file.algorithms.allowed().iter().map(|m| m.name).collect();
        assert_eq!(names, [SSH_RSA, "hmac-sha1"]);
        for wrong in ["{ own = [\"none\"] }", "\"all\"", "{ own = \"ssh-rsa\" }"] {
            let text = format!("algorithms = {wrong}");
            assert!(toml::from_str::<File>(&text).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_purpose_without_a_method_is_found() {
        let without = Selection::new(|m| m.purpose != Purpose::Encryption);
        assert_eq!(without.gap(), Some(Purpose::Encryption));
    }
}
