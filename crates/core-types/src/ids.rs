use std::{error::Error, fmt, fmt::Write, str::FromStr};

const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// Invalid opaque ID. Errors deliberately contain no untrusted input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdParseError {
    Length,
    Character,
    NonCanonical,
}

impl fmt::Display for IdParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Length => "invalid ID length",
            Self::Character => "invalid ID character",
            Self::NonCanonical => "noncanonical ID",
        })
    }
}

impl Error for IdParseError {}

struct Base32<'a>(&'a [u8]);

impl fmt::Display for Base32<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (mut buffer, mut bits) = (0_u16, 0_u8);
        for byte in self.0 {
            buffer = (buffer << 8) | u16::from(*byte);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                let index = usize::from((buffer >> bits) & 31);
                f.write_char(char::from(ALPHABET[index]))?;
            }
        }
        if bits > 0 {
            let index = usize::from((buffer << (5 - bits)) & 31);
            f.write_char(char::from(ALPHABET[index]))?;
        }
        Ok(())
    }
}

// RFC 4648 §3.5: spare bits must be zero for a unique canonical encoding.
// https://datatracker.ietf.org/doc/html/rfc4648#section-3.5
fn parse_bytes<const N: usize>(s: &str) -> Result<[u8; N], IdParseError> {
    if s.len() != (N * 8).div_ceil(5) {
        return Err(IdParseError::Length);
    }
    let (mut buffer, mut bits, mut count) = (0_u16, 0_u8, 0_usize);
    let mut bytes = [0; N];
    for c in s.bytes() {
        let value = match c {
            b'a'..=b'z' => c - b'a',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return Err(IdParseError::Character),
        };
        buffer = (buffer << 5) | u16::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            if let Some(byte) = bytes.get_mut(count) {
                *byte = (buffer >> bits) as u8;
                count += 1;
            }
        }
    }
    if buffer & ((1 << bits) - 1) != 0 {
        return Err(IdParseError::NonCanonical);
    }
    Ok(bytes)
}

macro_rules! opaque_id {
    ($name:ident, $size:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Eq, PartialEq, Hash)]
        pub struct $name([u8; $size]);

        impl $name {
            /// Accept caller-provided bytes; generation belongs to identity-crypto.
            pub const fn from_bytes(bytes: [u8; $size]) -> Self {
                Self(bytes)
            }

            /// Borrow the fixed-width identity without serialization or allocation.
            pub const fn as_bytes(&self) -> &[u8; $size] {
                &self.0
            }

            /// Parse only lowercase, unpadded, canonical RFC 4648 base32.
            pub fn parse(s: &str) -> Result<Self, IdParseError> {
                parse_bytes(s).map(Self)
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                Base32(&self.0).fmt(f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(self, f)
            }
        }
    };
}

opaque_id!(
    DeviceId,
    32,
    "Opaque 32-byte device identity (CT2, ADR-005)."
);
opaque_id!(
    SyncItemId,
    16,
    "Opaque 16-byte sync item identity (CT3, D8)."
);
opaque_id!(
    CorrelationId,
    8,
    "Opaque 8-byte operation identity for cross-device logs (CT3)."
);

impl DeviceId {
    /// First eight base32 characters for UI. Never use this truncated value as identity.
    pub fn short(self) -> String {
        Base32(&self.0[..5]).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_python_base64_fixtures() {
        // Python 3.14 stdlib base64.b32encode(bytes(range(size))), no shared algorithm.
        let device = DeviceId::from_bytes(std::array::from_fn(|i| i as u8));
        let item = SyncItemId::from_bytes(std::array::from_fn(|i| i as u8));
        let correlation = CorrelationId::from_bytes(std::array::from_fn(|i| i as u8));
        assert_eq!(
            device.to_string(),
            "aaaqeayeaudaocajbifqydiob4ibceqtcqkrmfyydenbwha5dypq"
        );
        assert_eq!(item.to_string(), "aaaqeayeaudaocajbifqydiob4");
        assert_eq!(correlation.to_string(), "aaaqeayeaudao");
        assert_eq!(device.to_string().parse::<DeviceId>(), Ok(device));
        assert_eq!(item.to_string().parse::<SyncItemId>(), Ok(item));
        assert_eq!(
            correlation.to_string().parse::<CorrelationId>(),
            Ok(correlation)
        );
        assert_eq!(device.as_bytes(), &std::array::from_fn(|i| i as u8));
        assert_eq!(item.as_bytes(), &std::array::from_fn(|i| i as u8));
        assert_eq!(correlation.as_bytes(), &std::array::from_fn(|i| i as u8));
        assert_eq!(format!("{device:?}"), device.to_string());
        assert_eq!(format!("{item:?}"), item.to_string());
        assert_eq!(format!("{correlation:?}"), correlation.to_string());
    }

    #[test]
    fn all_spare_bit_patterns_are_checked() {
        for (index, c) in ALPHABET.iter().enumerate() {
            let d = format!("{}{}", "a".repeat(51), char::from(*c));
            let s = format!("{}{}", "a".repeat(25), char::from(*c));
            let r = format!("{}{}", "a".repeat(12), char::from(*c));
            assert_eq!(DeviceId::parse(&d).is_ok(), index % 16 == 0);
            assert_eq!(SyncItemId::parse(&s).is_ok(), index % 4 == 0);
            assert_eq!(CorrelationId::parse(&r).is_ok(), index % 2 == 0);
        }
    }

    #[test]
    fn reject_noncanonical_input_without_echoing_it() {
        assert_eq!(DeviceId::parse(""), Err(IdParseError::Length));
        assert_eq!(DeviceId::parse(&"a".repeat(53)), Err(IdParseError::Length));
        for c in ['A', '=', '/', '\n', '0', '1', '8'] {
            let text = format!("{}{}", "a".repeat(51), c);
            assert_eq!(DeviceId::parse(&text), Err(IdParseError::Character));
        }
        assert_eq!(IdParseError::Length.to_string(), "invalid ID length");
        assert_eq!(IdParseError::Character.to_string(), "invalid ID character");
        assert_eq!(IdParseError::NonCanonical.to_string(), "noncanonical ID");
    }

    #[test]
    fn ids_are_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<DeviceId>();
        check::<SyncItemId>();
        check::<CorrelationId>();
        check::<IdParseError>();
    }
}
