use std::{fmt, str::FromStr};

pub const LOGICAL_VERSION: u16 = 1;
pub const BLOB_KIND: u8 = 1;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ObjectId(pub(crate) [u8; 32]);

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidObjectId;

impl fmt::Display for InvalidObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected exactly 64 lowercase hexadecimal digits")
    }
}

impl std::error::Error for InvalidObjectId {}

impl FromStr for ObjectId {
    type Err = InvalidObjectId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() != 64 {
            return Err(InvalidObjectId);
        }
        fn digit(byte: u8) -> Result<u8, InvalidObjectId> {
            match byte {
                b'0'..=b'9' => Ok(byte - b'0'),
                b'a'..=b'f' => Ok(byte - b'a' + 10),
                _ => Err(InvalidObjectId),
            }
        }
        let mut raw = [0; 32];
        for (field, pair) in raw.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
            *field = (digit(pair[0])? << 4) | digit(pair[1])?;
        }
        Ok(Self(raw))
    }
}

pub(crate) fn object_hasher(kind: u8, len: u64) -> blake3::Hasher {
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL-OBJECT\0");
    h.update(&LOGICAL_VERSION.to_le_bytes());
    h.update(&[kind]);
    h.update(&len.to_le_bytes());
    h
}

pub(crate) fn blob_hasher(len: u64) -> blake3::Hasher {
    object_hasher(BLOB_KIND, len)
}

pub fn blob_id(payload: &[u8]) -> ObjectId {
    let mut h = blob_hasher(payload.len() as u64);
    h.update(payload);
    ObjectId(*h.finalize().as_bytes())
}
