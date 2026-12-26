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

/// From the best to the worst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Strength {
    /// State of the art.
    Strong,
    /// No practical attack is known, but it is older or has less margin. Up to
    /// here, methods are allowed unless something else is set.
    #[default]
    Acceptable,
    /// Outdated, but no practical attack on a session is known.
    Weak,
    /// Within reach of a strong attacker.
    Insecure,
}

impl Strength {
    pub const ALL: [Self; 4] = [Self::Strong, Self::Acceptable, Self::Weak, Self::Insecure];

    pub fn name(self) -> &'static str {
        match self {
            Self::Strong => "strong",
            Self::Acceptable => "acceptable",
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
    use Strength::{Acceptable, Insecure, Strong, Weak};
    &[
        method(KeyExchange, "mlkem768x25519-sha256", Strong, "post-quantum"),
        method(KeyExchange, "mlkem768nistp256-sha256", Strong, "post-quantum"),
        method(KeyExchange, "mlkem1024nistp384-sha384", Strong, "post-quantum"),
        method(KeyExchange, "curve25519-sha256", Strong, ""),
        method(KeyExchange, "curve25519-sha256@libssh.org", Strong, ""),
        method(KeyExchange, "ecdh-sha2-nistp256", Strong, ""),
        method(KeyExchange, "ecdh-sha2-nistp384", Strong, ""),
        method(KeyExchange, "ecdh-sha2-nistp521", Strong, ""),
        method(KeyExchange, "diffie-hellman-group16-sha512", Strong, ""),
        method(KeyExchange, "diffie-hellman-group18-sha512", Strong, "slow"),
        method(KeyExchange, "diffie-hellman-group17-sha512", Strong, "slow"),
        method(KeyExchange, "diffie-hellman-group15-sha512", Strong, ""),
        method(KeyExchange, "diffie-hellman-group-exchange-sha256", Acceptable, "the server chooses the group"),
        method(KeyExchange, "diffie-hellman-group14-sha256", Acceptable, "2048 bits only"),
        method(KeyExchange, GROUP_EXCHANGE_SHA1, Weak, "uses SHA-1"),
        method(KeyExchange, "diffie-hellman-group14-sha1", Weak, "uses SHA-1"),
        method(KeyExchange, "diffie-hellman-group1-sha1", Insecure, "1024 bits only, uses SHA-1"),

        method(HostKey, "ssh-ed25519", Strong, ""),
        method(HostKey, "ecdsa-sha2-nistp256", Strong, ""),
        method(HostKey, "ecdsa-sha2-nistp384", Strong, ""),
        method(HostKey, "ecdsa-sha2-nistp521", Strong, ""),
        method(HostKey, "ssh-mldsa44-ed25519", Strong, "post-quantum"),
        method(HostKey, "ssh-mldsa87-p384", Strong, "post-quantum"),
        method(HostKey, "rsa-sha2-512", Acceptable, "as strong as the size of the key"),
        method(HostKey, "rsa-sha2-256", Acceptable, "as strong as the size of the key"),
        method(HostKey, SSH_RSA, Weak, "uses SHA-1, also for login with an RSA key"),

        method(Encryption, "chacha20-poly1305@openssh.com", Strong, ""),
        method(Encryption, "aes256-gcm@openssh.com", Strong, ""),
        method(Encryption, "aes128-gcm@openssh.com", Strong, ""),
        method(Encryption, "aes256-ctr", Strong, ""),
        method(Encryption, "aes192-ctr", Strong, ""),
        method(Encryption, "aes128-ctr", Strong, ""),
        method(Encryption, "aes256-cbc", Weak, "outdated CBC mode"),
        method(Encryption, "aes192-cbc", Weak, "outdated CBC mode"),
        method(Encryption, "aes128-cbc", Weak, "outdated CBC mode"),

        method(Integrity, "hmac-sha2-512-etm@openssh.com", Strong, ""),
        method(Integrity, "hmac-sha2-256-etm@openssh.com", Strong, ""),
        method(Integrity, "hmac-sha2-512", Acceptable, "older construction"),
        method(Integrity, "hmac-sha2-256", Acceptable, "older construction"),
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

    /// This strong or stronger.
    pub fn from_strength(weakest: Strength) -> Self {
        Self::new(|method| method.strength <= weakest)
    }

    /// The first purpose for which nothing is allowed. Then no session is
    /// possible.
    pub(crate) fn gap(&self) -> Option<Purpose> {
        let is_missing = |purpose: &Purpose| !self.0.iter().any(|m| m.purpose == *purpose);
        Purpose::ALL.into_iter().find(is_missing)
    }
}

/// Which methods sessions may use.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "Stored", into = "Stored")]
pub enum Algorithms {
    /// All that are this strong or stronger, also those that later versions add.
    From(Strength),
    /// Exactly these.
    Own(Selection),
}

impl Default for Algorithms {
    fn default() -> Self {
        Self::From(Strength::default())
    }
}

impl Algorithms {
    pub fn selection(&self) -> Selection {
        match self {
            Self::From(weakest) => Selection::from_strength(*weakest),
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

    /// Whether nothing weak or insecure is allowed.
    pub fn is_secure(&self) -> bool {
        let allowed = self.allowed();
        allowed.iter().all(|m| m.strength <= Strength::Acceptable)
    }
}

/// As in files.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Stored {
    Strong,
    /// The other name was only used before the first release with this setting.
    #[serde(alias = "secure")]
    Acceptable,
    Weak,
    Insecure,
    Own(Vec<String>),
}

#[derive(Debug, Error)]
#[error("“{0}” is not an SSH method that Ropewalk supports")]
struct UnknownMethod(String);

impl TryFrom<Stored> for Algorithms {
    type Error = UnknownMethod;

    fn try_from(stored: Stored) -> Result<Self, UnknownMethod> {
        let names = match stored {
            Stored::Strong => return Ok(Self::From(Strength::Strong)),
            Stored::Acceptable => return Ok(Self::From(Strength::Acceptable)),
            Stored::Weak => return Ok(Self::From(Strength::Weak)),
            Stored::Insecure => return Ok(Self::From(Strength::Insecure)),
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
            Algorithms::From(Strength::Strong) => Self::Strong,
            Algorithms::From(Strength::Acceptable) => Self::Acceptable,
            Algorithms::From(Strength::Weak) => Self::Weak,
            Algorithms::From(Strength::Insecure) => Self::Insecure,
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
            let strengths: Vec<_> = of.map(|m| m.strength).collect();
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
        let levels = Strength::ALL.map(Algorithms::From);
        for algorithms in levels.into_iter().chain([own]) {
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
    fn each_level_works_and_adds_to_the_one_before() {
        let levels = Strength::ALL.map(Selection::from_strength);
        for (level, strength) in levels.iter().zip(Strength::ALL) {
            assert_eq!(level.gap(), None, "{strength:?}");
            let weakest = level.0.iter().map(|m| m.strength).max();
            assert_eq!(weakest, Some(strength));
        }
        assert!(levels.is_sorted_by_key(|level| level.0.len()));
        assert_eq!(levels[3].0.len(), METHODS.len());
        let is_secure = Strength::ALL.map(|strength| Algorithms::From(strength).is_secure());
        assert_eq!(is_secure, [true, true, false, false]);
    }

    #[test]
    fn a_purpose_without_a_method_is_found() {
        let without = Selection::new(|m| m.purpose != Purpose::Encryption);
        assert_eq!(without.gap(), Some(Purpose::Encryption));
    }
}
