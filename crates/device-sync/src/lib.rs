//! The shared core of device sync (docs/SYNC.md).
//!
//! The sync server is a record store that never reads what it keeps; devices
//! pull the server's head, merge field by field and push only when the head
//! has not moved. Everything both ends must compute alike lives here:
//!
//! * [`record`]: record types, keys and bodies, and their limits;
//! * [`canonical`]: the one JSON text of a value, over which bodies and
//!   digests are defined;
//! * [`digest`]: a record's hash and the order-free digest of a set of
//!   records, which shows two replicas hold the same state;
//! * [`policy`] and [`merge`]: what wins when two devices changed the same
//!   record, the three-way merge of a sync round and the two-way merges of
//!   a first enable and a restore;
//! * [`wire`] and [`pairing`]: the messages of protocol v1;
//! * [`account`]: account mode's derivations on the device (Argon2id and
//!   HKDF from the password, the account key's commitment) and the values
//!   the account server keeps;
//! * [`push`]: server push's payload and its sealing under the key a phone
//!   registered.
//!
//! The crate has no I/O, clock or randomness: callers pass times and random
//! bits in. It knows no tables; the app's registry maps rows to records.

pub mod account;
pub mod canonical;
pub mod digest;
mod error;
pub mod merge;
pub mod pairing;
pub mod policy;
pub mod push;
pub mod record;
pub mod wire;

pub use digest::{Digest, record_hash};
pub use error::Error;
pub use merge::{Conflict, Merged, merge, merge_first, merge_restored};
pub use pairing::PairingCode;
pub use policy::{Policies, Policy};
pub use record::{Body, Record, RecordKey, RecordType, State};
