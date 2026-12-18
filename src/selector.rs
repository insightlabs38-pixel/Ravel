use std::{fmt, str::FromStr};

/// A hexadecimal prefix of a 256-bit object identity, not an object reference.
/// Resolution must still check uniqueness in the selected repository or pool.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectPrefix(String);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidObjectPrefix;

impl fmt::Display for InvalidObjectPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object selector needs 4 to 64 lowercase hexadecimal digits")
    }
}

impl std::error::Error for InvalidObjectPrefix {}

impl FromStr for ObjectPrefix {
    type Err = InvalidObjectPrefix;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if !(4..=64).contains(&s.len())
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(InvalidObjectPrefix);
        }
        Ok(Self(s.to_owned()))
    }
}

impl ObjectPrefix {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_full(&self) -> bool {
        self.0.len() == 64
    }
}
