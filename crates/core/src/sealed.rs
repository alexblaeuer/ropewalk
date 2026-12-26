//! Encrypted files: Argon2id makes a key from a password, XChaCha20-Poly1305
//! encrypts the content. The header is not secret, but it is authenticated.
//!
//! Layout: marker (16 bytes), version, memory in KiB, passes, lanes (4 bytes
//! each, little endian), salt (16), nonce (24), then the encrypted content.

use argon2::{Algorithm, Argon2, Block};
use chacha20poly1305::aead::Generate;
use chacha20poly1305::{AeadInOut, KeyInit, XChaCha20Poly1305, XNonce};
use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

const VERSION: u32 = 1;
const SALT: usize = 16;
const NONCE: usize = 24;
const TAG: usize = 16;
const MARKER: usize = 16;
const HEADER: usize = MARKER + 4 * 4 + SALT + NONCE;

/// Says what kind of file it is.
pub(crate) type Marker = [u8; MARKER];

/// How much work it is to try a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cost {
    pub memory_kib: u32,
    pub passes: u32,
    pub lanes: u32,
}

impl Cost {
    pub const NORMAL: Self = Self {
        memory_kib: 64 * 1024,
        passes: 3,
        lanes: 4,
    };

    /// Checked before any memory is reserved: the file may be forged.
    fn is_sane(self) -> bool {
        (8 * 1024..=1024 * 1024).contains(&self.memory_kib)
            && (1..=16).contains(&self.passes)
            && (1..=16).contains(&self.lanes)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(crate) enum SealError {
    #[error("the file has another format")]
    OtherFormat,
    #[error("the file has version {0}")]
    Newer(u32),
    #[error("the header contains values that are not allowed")]
    BadHeader,
    #[error("wrong password or damaged content")]
    NotOpened,
    #[error("there is not enough memory")]
    NoMemory,
    #[error("the system provides no random numbers")]
    NoRandom,
}

/// A key and what is needed to make it again. No `Debug`.
#[derive(Clone)]
pub(crate) struct Key {
    bytes: Zeroizing<[u8; 32]>,
    cost: Cost,
    salt: [u8; SALT],
}

impl Key {
    /// With a new salt. Slow on purpose.
    pub fn new(password: &SecretString, cost: Cost) -> Result<Self, SealError> {
        let salt = <[u8; SALT]>::try_generate().map_err(|_| SealError::NoRandom)?;
        Self::derive(password, cost, salt)
    }

    fn derive(password: &SecretString, cost: Cost, salt: [u8; SALT]) -> Result<Self, SealError> {
        if !cost.is_sane() {
            return Err(SealError::BadHeader);
        }
        let mut bytes = Zeroizing::new([0; 32]);
        let params = argon2::Params::new(cost.memory_kib, cost.passes, cost.lanes, Some(32))
            .map_err(|_| SealError::BadHeader)?;
        // Our own memory, to be able to wipe it.
        let mut memory = Vec::new();
        let blocks = params.block_count();
        memory
            .try_reserve_exact(blocks)
            .map_err(|_| SealError::NoMemory)?;
        memory.resize(blocks, Block::new());
        let result = Argon2::new(Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password_into_with_memory(
                password.expose_secret().as_bytes(),
                &salt,
                bytes.as_mut(),
                &mut memory,
            );
        memory.iter_mut().for_each(Zeroize::zeroize);
        result.map_err(|_| SealError::BadHeader)?;
        Ok(Self { bytes, cost, salt })
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&*self.bytes).into())
    }

    /// Encrypts with a new nonce.
    pub fn seal(&self, marker: &Marker, content: &[u8]) -> Result<Vec<u8>, SealError> {
        let nonce = XNonce::try_generate().map_err(|_| SealError::NoRandom)?;
        let mut file = Vec::with_capacity(HEADER + content.len() + TAG);
        file.extend_from_slice(marker);
        let Cost {
            memory_kib,
            passes,
            lanes,
        } = self.cost;
        for number in [VERSION, memory_kib, passes, lanes] {
            file.extend_from_slice(&number.to_le_bytes());
        }
        file.extend_from_slice(&self.salt);
        file.extend_from_slice(&nonce);
        // Room for the tag from the start, so that growing leaves no copy.
        let mut body = Zeroizing::new(Vec::with_capacity(content.len() + TAG));
        body.extend_from_slice(content);
        self.cipher()
            .encrypt_in_place(&nonce, &file, &mut *body)
            .map_err(|_| SealError::NotOpened)?;
        file.extend_from_slice(&body);
        Ok(file)
    }

    /// Decrypts a file that was written with this key.
    pub fn open(&self, marker: &Marker, file: &[u8]) -> Result<Zeroizing<Vec<u8>>, SealError> {
        let header = Header::read(marker, file)?;
        let (head, body) = file.split_at(HEADER);
        let mut content = Zeroizing::new(body.to_vec());
        self.cipher()
            .decrypt_in_place(&header.nonce, head, &mut *content)
            .map_err(|_| SealError::NotOpened)?;
        Ok(content)
    }
}

/// Makes the key from the password and decrypts the file.
pub(crate) fn open(
    marker: &Marker,
    file: &[u8],
    password: &SecretString,
) -> Result<(Key, Zeroizing<Vec<u8>>), SealError> {
    let header = Header::read(marker, file)?;
    let key = Key::derive(password, header.cost, header.salt)?;
    let content = key.open(marker, file)?;
    Ok((key, content))
}

struct Header {
    cost: Cost,
    salt: [u8; SALT],
    nonce: XNonce,
}

impl Header {
    fn read(marker: &Marker, file: &[u8]) -> Result<Self, SealError> {
        let rest = file
            .strip_prefix(marker.as_slice())
            .ok_or(SealError::OtherFormat)?;
        let (version, rest) = number(rest)?;
        // First, because a newer header may look different.
        if version > VERSION {
            return Err(SealError::Newer(version));
        }
        let (memory_kib, rest) = number(rest)?;
        let (passes, rest) = number(rest)?;
        let (lanes, rest) = number(rest)?;
        let (salt, rest) = rest.split_first_chunk().ok_or(SealError::BadHeader)?;
        let (nonce, _) = rest
            .split_first_chunk::<NONCE>()
            .ok_or(SealError::BadHeader)?;
        let cost = Cost {
            memory_kib,
            passes,
            lanes,
        };
        if version == 0 || !cost.is_sane() {
            return Err(SealError::BadHeader);
        }
        Ok(Self {
            cost,
            salt: *salt,
            nonce: (*nonce).into(),
        })
    }
}

fn number(bytes: &[u8]) -> Result<(u32, &[u8]), SealError> {
    let (first, rest) = bytes.split_first_chunk().ok_or(SealError::BadHeader)?;
    Ok((u32::from_le_bytes(*first), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: &Marker = b"Ropewalk test\n\0\0";
    const CHEAP: Cost = Cost {
        memory_kib: 8 * 1024,
        passes: 1,
        lanes: 1,
    };

    fn fails(file: &[u8], password: &str) -> SealError {
        match open(KIND, file, &password.into()) {
            Ok(_) => panic!("the file was opened"),
            Err(error) => error,
        }
    }

    #[test]
    fn round_trip_with_new_nonce_and_salt() {
        let key = Key::new(&"right".into(), CHEAP).unwrap();
        let file = key.seal(KIND, b"content").unwrap();
        assert_eq!(*open(KIND, &file, &"right".into()).unwrap().1, b"content");
        assert_eq!(*key.open(KIND, &file).unwrap(), b"content");
        assert_eq!(fails(&file, "wrong"), SealError::NotOpened);
        let again = key.seal(KIND, b"content").unwrap();
        assert_ne!(file[HEADER - NONCE..], again[HEADER - NONCE..]);
        let other = Key::new(&"right".into(), CHEAP).unwrap();
        assert_ne!(key.salt, other.salt);
        assert_ne!(key.bytes, other.bytes);
    }

    #[test]
    fn every_changed_byte_is_noticed() {
        let key = Key::new(&"right".into(), CHEAP).unwrap();
        let file = key.seal(KIND, b"content").unwrap();
        for at in 0..file.len() {
            let mut changed = file.clone();
            changed[at] ^= 1;
            // With the known key, to be fast. The next test covers the rest.
            assert!(key.open(KIND, &changed).is_err(), "byte {at}");
        }
        for length in 0..file.len() {
            assert!(key.open(KIND, &file[..length]).is_err(), "{length} bytes");
        }
    }

    #[test]
    fn header_values_are_limited() {
        let key = Key::new(&"right".into(), CHEAP).unwrap();
        let file = key.seal(KIND, b"content").unwrap();
        let with = |field: usize, value: u32| {
            let mut changed = file.clone();
            let at = MARKER + field * 4;
            changed[at..at + 4].copy_from_slice(&value.to_le_bytes());
            fails(&changed, "right")
        };
        assert_eq!(with(0, 0), SealError::BadHeader);
        assert_eq!(with(0, 2), SealError::Newer(2));
        for (field, values) in [
            (1, [0, 1024 * 1024 + 1, u32::MAX]),
            (2, [0, 17, u32::MAX]),
            (3, [0, 17, u32::MAX]),
        ] {
            for value in values {
                assert_eq!(with(field, value), SealError::BadHeader, "{field}: {value}");
            }
        }
        // Allowed, but not what the file was made with.
        assert_eq!(with(2, 2), SealError::NotOpened);
        assert_eq!(fails(b"something else", "right"), SealError::OtherFormat);
    }
}
