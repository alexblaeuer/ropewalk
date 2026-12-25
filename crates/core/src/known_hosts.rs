//! Host key check against a `known_hosts` file.
//!
//! Own implementation because the helper in russh skips `@revoked` lines and
//! wildcards, and does not report hosts known with another key type only.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use data_encoding::BASE64;
use hmac::{Hmac, KeyInit, Mac};
use russh::keys::{Algorithm, EcdsaCurve, PublicKey};
use sha1::Sha1;
use thiserror::Error;

use crate::address::DEFAULT_PORT;

/// Upper limit for the file size, so a broken file cannot use up the memory.
const MAX_FILE_SIZE: u64 = 32 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum KnownHostsError {
    #[error("The known hosts file {path} could not be read: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error("The known hosts file {path} is too large.")]
    TooLarge { path: PathBuf },
    #[error("The host key could not be saved in {path}: {source}")]
    Write { path: PathBuf, source: io::Error },
    #[error("The host key could not be encoded.")]
    Encode,
}

/// What the file says about a key that a server presented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Known,
    Unknown,
    /// The host is known, but only with keys of these other types.
    OtherTypeOnly {
        known_types: Vec<String>,
    },
    /// A different key of the same type is stored in these lines.
    Changed {
        lines: Vec<usize>,
    },
    Revoked {
        line: usize,
    },
}

/// A known-hosts file. It is read again for every question, because OpenSSH
/// and other sessions change it too.
#[derive(Debug, Clone)]
pub struct KnownHosts {
    path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    None,
    Revoked,
    /// Host certificates are not offered in v1, so these lines say nothing.
    CertAuthority,
    Unsupported,
}

struct Entry<'a> {
    line: usize,
    marker: Marker,
    hosts: &'a str,
    key: PublicKey,
}

impl KnownHosts {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `~/.ssh/known_hosts`, shared with OpenSSH.
    pub fn default_path() -> Option<PathBuf> {
        std::env::home_dir()
            .filter(|home| home.is_absolute())
            .map(|home| home.join(".ssh").join("known_hosts"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn check(
        &self,
        host: &str,
        port: u16,
        key: &PublicKey,
    ) -> Result<Verdict, KnownHostsError> {
        Ok(check(&self.read()?, host, port, key))
    }

    /// The key types stored for a host, so that they can be offered first.
    pub fn stored_types(&self, host: &str, port: u16) -> Result<Vec<Algorithm>, KnownHostsError> {
        let name = lookup_name(host, port);
        let mut types = Vec::new();
        for entry in entries(&self.read()?) {
            if entry.marker == Marker::None && matches_hosts(entry.hosts, &name) {
                let algorithm = entry.key.algorithm();
                if !types.contains(&algorithm) {
                    types.push(algorithm);
                }
            }
        }
        Ok(types)
    }

    /// Adds a key at the end of the file and leaves all other lines alone.
    pub fn add(&self, host: &str, port: u16, key: &PublicKey) -> Result<(), KnownHostsError> {
        let new = format_line(host, port, key)?;
        let old = self.read()?;
        let gap = if old.is_empty() || old.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        self.create_folder()
            .and_then(|()| {
                let mut file = OpenOptions::new()
                    .append(true)
                    .create(true)
                    .mode(0o600)
                    .open(&self.path)?;
                file.write_all(format!("{gap}{new}\n").as_bytes())?;
                file.sync_all()
            })
            .map_err(|source| self.write_error(source))
    }

    /// Replaces the stored keys of the same type for this host.
    ///
    /// Only this host is taken out of a line that names several. Returns the
    /// lines that still trust an old key because they use a wildcard; they are
    /// valid for other hosts too and are left alone.
    pub fn replace(
        &self,
        host: &str,
        port: u16,
        key: &PublicKey,
    ) -> Result<Vec<usize>, KnownHostsError> {
        let new = format_line(host, port, key)?;
        let bytes = self.read_bytes()?;
        let name = lookup_name(host, port);
        let mut out = Vec::with_capacity(bytes.len() + new.len() + 2);
        let mut still_trusted = Vec::new();

        for (index, raw) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
            let text = String::from_utf8_lossy(raw);
            let outdated = parse_line(index + 1, &text).filter(|e| {
                e.marker == Marker::None
                    && matches_hosts(e.hosts, &name)
                    && e.key.algorithm() == key.algorithm()
                    && e.key.key_data() != key.key_data()
            });
            let Some(entry) = outdated else {
                out.extend_from_slice(raw);
                continue;
            };
            let kept: Vec<&str> = entry
                .hosts
                .split(',')
                .filter(|pattern| !names_exactly(pattern, &name))
                .collect();
            if kept.is_empty() {
                continue;
            }
            let kept = kept.join(",");
            if matches_hosts(&kept, &name) {
                still_trusted.push(entry.line);
            }
            // The host list is the first field of a line without a marker.
            out.extend_from_slice(text.trim_start().replacen(entry.hosts, &kept, 1).as_bytes());
        }
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.push(b'\n');
        }
        out.extend_from_slice(new.as_bytes());
        out.push(b'\n');

        self.create_folder()
            .and_then(|()| write_atomically(&self.path, &out))
            .map_err(|source| self.write_error(source))?;
        Ok(still_trusted)
    }

    fn read(&self) -> Result<String, KnownHostsError> {
        Ok(String::from_utf8_lossy(&self.read_bytes()?).into_owned())
    }

    /// A missing file is empty. Any other problem is an error: treating an
    /// unreadable file as empty would hide a changed or revoked key.
    fn read_bytes(&self) -> Result<Vec<u8>, KnownHostsError> {
        let error = |source| KnownHostsError::Read {
            path: self.path.clone(),
            source,
        };
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(error(e)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE_SIZE + 1)
            .read_to_end(&mut bytes)
            .map_err(error)?;
        if bytes.len() as u64 > MAX_FILE_SIZE {
            return Err(KnownHostsError::TooLarge {
                path: self.path.clone(),
            });
        }
        Ok(bytes)
    }

    fn create_folder(&self) -> io::Result<()> {
        match self.path.parent() {
            Some(folder) if !folder.exists() => fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder),
            _ => Ok(()),
        }
    }

    fn write_error(&self, source: io::Error) -> KnownHostsError {
        KnownHostsError::Write {
            path: self.path.clone(),
            source,
        }
    }
}

fn check(text: &str, host: &str, port: u16, key: &PublicKey) -> Verdict {
    let name = lookup_name(host, port);
    let plain_name = lookup_name(host, DEFAULT_PORT);
    let mut known = false;
    let mut changed = Vec::new();
    let mut known_types = Vec::new();

    for entry in entries(text) {
        let same_key = entry.key.key_data() == key.key_data();
        match entry.marker {
            // A key revoked for the host is refused on every port.
            Marker::Revoked
                if same_key
                    && (matches_hosts(entry.hosts, &name)
                        || matches_hosts(entry.hosts, &plain_name)) =>
            {
                return Verdict::Revoked { line: entry.line };
            }
            Marker::None if matches_hosts(entry.hosts, &name) => {
                let algorithm = entry.key.algorithm();
                if same_key {
                    known = true;
                } else if algorithm == key.algorithm() {
                    changed.push(entry.line);
                } else {
                    let name = type_name(&algorithm);
                    if !known_types.contains(&name) {
                        known_types.push(name);
                    }
                }
            }
            _ => {}
        }
    }

    if known {
        Verdict::Known
    } else if !changed.is_empty() {
        Verdict::Changed { lines: changed }
    } else if !known_types.is_empty() {
        Verdict::OtherTypeOnly { known_types }
    } else {
        Verdict::Unknown
    }
}

/// Short name of a key type for people, for example "ED25519".
pub fn type_name(algorithm: &Algorithm) -> String {
    match algorithm {
        Algorithm::Ed25519 => "ED25519".into(),
        Algorithm::Ecdsa { curve } => match curve {
            EcdsaCurve::NistP256 => "ECDSA P-256".into(),
            EcdsaCurve::NistP384 => "ECDSA P-384".into(),
            EcdsaCurve::NistP521 => "ECDSA P-521".into(),
        },
        Algorithm::Rsa { .. } => "RSA".into(),
        other => other.as_str().to_owned(),
    }
}

/// The name OpenSSH uses for a host in the file.
fn lookup_name(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == DEFAULT_PORT {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

fn format_line(host: &str, port: u16, key: &PublicKey) -> Result<String, KnownHostsError> {
    let mut key = key.clone();
    key.set_comment("");
    let key = key.to_openssh().map_err(|_| KnownHostsError::Encode)?;
    Ok(format!("{} {}", lookup_name(host, port), key.trim()))
}

fn entries(text: &str) -> impl Iterator<Item = Entry<'_>> {
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| parse_line(index + 1, line))
}

/// Returns nothing for blank lines, comments and lines that make no sense.
fn parse_line(line: usize, text: &str) -> Option<Entry<'_>> {
    let mut fields = text.split_whitespace();
    let mut hosts = fields.next()?;
    if hosts.starts_with('#') {
        return None;
    }
    let mut marker = Marker::None;
    if hosts.starts_with('@') {
        marker = match hosts {
            "@revoked" => Marker::Revoked,
            "@cert-authority" => Marker::CertAuthority,
            _ => Marker::Unsupported,
        };
        hosts = fields.next()?;
    }
    let (key_type, key) = (fields.next()?, fields.next()?);
    let key = PublicKey::from_openssh(&format!("{key_type} {key}")).ok()?;
    Some(Entry {
        line,
        marker,
        hosts,
        key,
    })
}

fn matches_hosts(hosts: &str, name: &str) -> bool {
    let mut found = false;
    for pattern in hosts.split(',') {
        if let Some(negated) = pattern.strip_prefix('!') {
            if matches_wildcard(&negated.to_ascii_lowercase(), name) {
                return false;
            }
        } else if names_exactly(pattern, name)
            || matches_wildcard(&pattern.to_ascii_lowercase(), name)
        {
            found = true;
        }
    }
    found
}

/// Whether the pattern stands for this one name, in plain or hashed form.
fn names_exactly(pattern: &str, name: &str) -> bool {
    match pattern.strip_prefix("|1|") {
        Some(hashed) => matches_hash(hashed, name).unwrap_or(false),
        None => pattern.eq_ignore_ascii_case(name),
    }
}

fn matches_hash(hashed: &str, name: &str) -> Option<bool> {
    let (salt, hash) = hashed.split_once('|')?;
    let salt = BASE64.decode(salt.as_bytes()).ok()?;
    let hash = BASE64.decode(hash.as_bytes()).ok()?;
    let mac = Hmac::<Sha1>::new_from_slice(&salt).ok()?;
    Some(
        mac.chain_update(name.as_bytes())
            .verify_slice(&hash)
            .is_ok(),
    )
}

/// `*` stands for any text and `?` for one character. Runs in at most
/// pattern length times name length steps.
fn matches_wildcard(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.as_bytes(), name.as_bytes());
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(c) if *c == b'?' || *c == name[n] => {
                p += 1;
                n += 1;
            }
            _ => match star {
                Some((at, covered)) => {
                    star = Some((at, covered + 1));
                    p = at + 1;
                    n = covered + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

/// Temporary file in the same folder, `fsync`, rename.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Follow a symbolic link, so that it is not replaced by a plain file.
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let mode = fs::metadata(path).map_or(0o600, |m| m.permissions().mode() & 0o777);
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let temporary = folder.join(format!(".known_hosts.ropewalk-{}", std::process::id()));
    let result = (|| {
        let _ = fs::remove_file(&temporary);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.set_permissions(Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(folder)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // Throwaway public keys.
    const A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const B: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";
    // Host example.com, from the russh test suite.
    const HASHED: &str = "|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";

    fn key(text: &str) -> PublicKey {
        PublicKey::from_openssh(text).unwrap()
    }

    fn ecdsa() -> PublicKey {
        use russh::keys::{PrivateKey, key::safe_rng};
        let algorithm = Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        };
        PrivateKey::random(&mut safe_rng(), algorithm)
            .unwrap()
            .public_key()
            .clone()
    }

    fn verdict(file: &str, host: &str, port: u16, presented: &str) -> Verdict {
        check(file, host, port, &key(presented))
    }

    #[test]
    fn known_and_unknown() {
        let file = format!("# comment\n\nweb,10.0.0.1 {A} a comment\n[web]:2222 {B}\n");
        assert_eq!(verdict(&file, "web", 22, A), Verdict::Known);
        assert_eq!(verdict(&file, "WEB", 22, A), Verdict::Known);
        assert_eq!(verdict(&file, "10.0.0.1", 22, A), Verdict::Known);
        assert_eq!(verdict(&file, "web", 2222, B), Verdict::Known);
        assert_eq!(verdict(&file, "web", 2223, A), Verdict::Unknown);
        assert_eq!(verdict(&file, "web2", 22, A), Verdict::Unknown);
        assert_eq!(verdict("", "web", 22, A), Verdict::Unknown);
    }

    #[test]
    fn changed_key_names_the_real_line() {
        let file = format!("# comment\n\nweb {A}\n");
        assert_eq!(
            verdict(&file, "web", 22, B),
            Verdict::Changed { lines: vec![3] }
        );
        // Several keys of one type are allowed, any of them may match.
        let file = format!("web {A}\nweb {B}\n");
        assert_eq!(verdict(&file, "web", 22, B), Verdict::Known);
    }

    #[test]
    fn hashed_names() {
        let stored = HASHED.split_once(' ').unwrap().1;
        assert_eq!(verdict(HASHED, "example.com", 22, stored), Verdict::Known);
        assert_eq!(
            verdict(HASHED, "example.com", 22, A),
            Verdict::Changed { lines: vec![1] }
        );
        assert_eq!(verdict(HASHED, "example.org", 22, stored), Verdict::Unknown);
        assert_eq!(
            verdict(&format!("|1|x|y {A}"), "x", 22, A),
            Verdict::Unknown
        );
    }

    #[test]
    fn wildcards_and_negation() {
        let file = format!("*.example.net,!db?.example.net {A}\n");
        assert_eq!(verdict(&file, "web.example.net", 22, A), Verdict::Known);
        assert_eq!(
            verdict(&file, "web.example.net", 22, B),
            Verdict::Changed { lines: vec![1] }
        );
        assert_eq!(verdict(&file, "db1.example.net", 22, A), Verdict::Unknown);
        assert_eq!(verdict(&file, "example.net", 22, A), Verdict::Unknown);
        assert!(matches_wildcard("a*b*c", "a--b--b-c"));
        assert!(!matches_wildcard("a*b?", "ab"));
        assert!(matches_wildcard("*", ""));
    }

    #[test]
    fn revoked_always_wins() {
        for file in [
            format!("web {A}\n@revoked * {A}\n"),
            format!("@revoked web {A}\nweb {A}\n"),
        ] {
            assert!(matches!(
                verdict(&file, "web", 22, A),
                Verdict::Revoked { .. }
            ));
        }
        let file = format!("@revoked web {A}\n");
        assert_eq!(verdict(&file, "web", 2222, A), Verdict::Revoked { line: 1 });
        // A revoked key says nothing about another key.
        assert_eq!(verdict(&file, "web", 22, B), Verdict::Unknown);
    }

    #[test]
    fn other_type_only() {
        let file = format!("web {A}\n");
        assert_eq!(
            check(&file, "web", 22, &ecdsa()),
            Verdict::OtherTypeOnly {
                known_types: vec!["ED25519".into()]
            }
        );
    }

    #[test]
    fn certificate_and_damaged_lines_are_skipped() {
        let file =
            format!("@cert-authority * {A}\n@future * {A}\nweb nonsense\nweb ssh-ed25519 AAAA\n");
        assert_eq!(verdict(&file, "web", 22, A), Verdict::Unknown);
    }

    fn temporary(content: &str) -> (tempfile::TempDir, KnownHosts) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(".ssh").join("known_hosts");
        if !content.is_empty() {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
        }
        (folder, KnownHosts::new(path))
    }

    #[test]
    fn add_creates_a_private_file() {
        let (_folder, hosts) = temporary("");
        hosts.add("Web", 2222, &key(A)).unwrap();
        assert_eq!(
            fs::read_to_string(hosts.path()).unwrap(),
            format!("[web]:2222 {A}\n")
        );
        assert_eq!(hosts.check("web", 2222, &key(A)).unwrap(), Verdict::Known);
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(hosts.path()), 0o600);
        assert_eq!(mode(hosts.path().parent().unwrap()), 0o700);
    }

    #[test]
    fn add_keeps_existing_lines() {
        let (_folder, hosts) = temporary("# no line break at the end");
        hosts.add("web", 22, &key(A)).unwrap();
        let expected = format!("# no line break at the end\nweb {A}\n");
        assert_eq!(fs::read_to_string(hosts.path()).unwrap(), expected);
    }

    #[test]
    fn replace_touches_only_this_host() {
        let before =
            format!("# mine\nweb {A}\nweb,10.0.0.1 {A} note\nother {A}\n@revoked web {A}\n");
        let (_folder, hosts) = temporary(&before);
        fs::set_permissions(hosts.path(), Permissions::from_mode(0o640)).unwrap();
        assert!(hosts.replace("web", 22, &key(B)).unwrap().is_empty());
        let after = format!("# mine\n10.0.0.1 {A} note\nother {A}\n@revoked web {A}\nweb {B}\n");
        assert_eq!(fs::read_to_string(hosts.path()).unwrap(), after);
        assert_eq!(hosts.check("web", 22, &key(B)).unwrap(), Verdict::Known);
        let mode = fs::metadata(hosts.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        assert_eq!(
            fs::read_dir(hosts.path().parent().unwrap())
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn replace_reports_wildcards_and_removes_hashed_names() {
        let (_folder, hosts) = temporary(&format!("{HASHED}\n*.com {A}\n"));
        assert_eq!(hosts.replace("example.com", 22, &key(B)).unwrap(), vec![2]);
        let after = format!("*.com {A}\nexample.com {B}\n");
        assert_eq!(fs::read_to_string(hosts.path()).unwrap(), after);
        assert_eq!(
            hosts.check("example.com", 22, &key(B)).unwrap(),
            Verdict::Known
        );
    }

    #[test]
    fn replace_follows_a_symbolic_link() {
        let (folder, hosts) = temporary("");
        let real = folder.path().join("real");
        fs::write(&real, format!("web {A}\n")).unwrap();
        fs::create_dir(hosts.path().parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, hosts.path()).unwrap();
        hosts.replace("web", 22, &key(B)).unwrap();
        assert!(fs::symlink_metadata(hosts.path()).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), format!("web {B}\n"));
    }

    #[test]
    fn an_unreadable_file_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let hosts = KnownHosts::new(folder.path());
        assert!(matches!(
            hosts.check("web", 22, &key(A)),
            Err(KnownHostsError::Read { .. })
        ));
    }

    #[test]
    fn stored_types_ignore_revoked_keys() {
        let (_folder, hosts) = temporary(&format!("web {A}\n@revoked web {B}\n"));
        assert_eq!(
            hosts.stored_types("web", 22).unwrap(),
            vec![Algorithm::Ed25519]
        );
        assert!(hosts.stored_types("other", 22).unwrap().is_empty());
    }
}
