use std::fmt;

/// Why a record, a message or a pairing code was refused.
///
/// The text is English and meant for logs and tests; the app words what the
/// user sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A record type that is not `[a-z][a-z0-9_]*` of at most 64 bytes.
    InvalidType(String),
    /// A record key that is not the canonical JSON array of strings.
    InvalidKey(String),
    /// A body that is not a JSON object, or a JSON text that does not parse.
    InvalidBody(String),
    /// A body whose canonical text is longer than [`crate::record::MAX_BODY_BYTES`].
    BodyTooLarge {
        /// The canonical text's length in bytes.
        bytes: usize,
    },
    /// A record whose `deleted` flag and `body` disagree.
    InvalidRecord(String),
    /// A message that breaks a rule of the protocol.
    InvalidMessage(String),
    /// A pairing code that is not ten Crockford base32 symbols.
    InvalidPairingCode,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidType(reason) => write!(formatter, "invalid record type: {reason}"),
            Self::InvalidKey(reason) => write!(formatter, "invalid record key: {reason}"),
            Self::InvalidBody(reason) => write!(formatter, "invalid record body: {reason}"),
            Self::BodyTooLarge { bytes } => write!(
                formatter,
                "record body of {bytes} bytes exceeds {} bytes",
                crate::record::MAX_BODY_BYTES
            ),
            Self::InvalidRecord(reason) => write!(formatter, "invalid record: {reason}"),
            Self::InvalidMessage(reason) => write!(formatter, "invalid message: {reason}"),
            Self::InvalidPairingCode => formatter.write_str("invalid pairing code"),
        }
    }
}

impl std::error::Error for Error {}
