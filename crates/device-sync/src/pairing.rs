//! Pairing codes (PHASE5-PLAN §2.6): ten Crockford base32 symbols, 50
//! random bits. The server draws the bits; the device reads what the user
//! typed.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::Error;

/// Symbols in a code.
pub const PAIRING_CODE_LEN: usize = 10;

/// Crockford's base32: digits and letters without I, L, O and U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A pairing code in canonical form: ten uppercase symbols of
/// `0123456789ABCDEFGHJKMNPQRSTVWXYZ`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PairingCode(String);

impl PairingCode {
    /// The code of the low 50 bits of `bits`.
    #[must_use]
    pub fn from_bits(bits: u64) -> Self {
        let code = (0..PAIRING_CODE_LEN)
            .rev()
            .map(|index| {
                // Five bits at a time, most significant first; the mask keeps
                // the index below 32.
                let symbol = (bits >> (5 * index)) & 0x1f;
                char::from(ALPHABET[usize::try_from(symbol).unwrap_or(0)])
            })
            .collect();
        Self(code)
    }

    /// Reads a code as a person typed it: case, hyphens and spaces do not
    /// matter, and O reads as 0, I and L as 1 (Crockford's decoding).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPairingCode`] for any other symbol or a length other
    /// than [`PAIRING_CODE_LEN`].
    pub fn parse(input: &str) -> Result<Self, Error> {
        let mut code = String::with_capacity(PAIRING_CODE_LEN);
        for character in input.chars() {
            if character == '-' || character.is_whitespace() {
                continue;
            }
            let symbol = match character.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                other if other.is_ascii() && ALPHABET.contains(&(other as u8)) => other,
                _ => return Err(Error::InvalidPairingCode),
            };
            if code.len() == PAIRING_CODE_LEN {
                return Err(Error::InvalidPairingCode);
            }
            code.push(symbol);
        }
        if code.len() != PAIRING_CODE_LEN {
            return Err(Error::InvalidPairingCode);
        }
        Ok(Self(code))
    }

    /// The canonical form.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The form to show: two groups of five, `ABCDE-FGHJK`.
    #[must_use]
    pub fn grouped(&self) -> String {
        let (first, second) = self.0.split_at(PAIRING_CODE_LEN / 2);
        format!("{first}-{second}")
    }
}

impl fmt::Display for PairingCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Debug for PairingCode {
    /// A code is a short-lived secret: debug output does not show it.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PairingCode(…)")
    }
}

impl Serialize for PairingCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for PairingCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_spell_fifty_bits() {
        assert_eq!(PairingCode::from_bits(0).as_str(), "0000000000");
        assert_eq!(PairingCode::from_bits((1 << 50) - 1).as_str(), "ZZZZZZZZZZ");
        // Bits above the fiftieth are ignored.
        assert_eq!(
            PairingCode::from_bits(u64::MAX),
            PairingCode::from_bits((1 << 50) - 1)
        );
        assert_eq!(
            PairingCode::from_bits(0b11111 << 45 | 1).as_str(),
            "Z000000001"
        );
        assert_eq!(
            PairingCode::from_bits(0x1234_5678_9abc).grouped(),
            "0J6HB-7H6NW"
        );
    }

    #[test]
    fn typed_codes_read_back() {
        let code = PairingCode::from_bits(0x3_ffff_0000_1234);
        for typed in [
            code.as_str().to_owned(),
            code.grouped(),
            code.as_str().to_lowercase(),
            format!(" {} ", code.grouped().replace('-', " ")),
        ] {
            assert_eq!(PairingCode::parse(&typed).unwrap(), code, "{typed}");
        }
        assert_eq!(
            PairingCode::parse("oil1O-0abcd").unwrap().as_str(),
            "011100ABCD"
        );
        for typed in [
            "",
            "0000",
            "00000000000",
            "0000-0000-U",
            "0000000a0!",
            "000000000Ü",
            "０000000000",
        ] {
            assert_eq!(
                PairingCode::parse(typed),
                Err(Error::InvalidPairingCode),
                "{typed}"
            );
        }
    }

    #[test]
    fn debug_output_hides_the_code() {
        let code = PairingCode::from_bits(42);
        assert!(!format!("{code:?}").contains(code.as_str()));
        assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{code}\""));
        assert_eq!(
            serde_json::from_str::<PairingCode>("\"0j6hb-7h6nw\"")
                .unwrap()
                .as_str(),
            "0J6HB7H6NW"
        );
    }
}
