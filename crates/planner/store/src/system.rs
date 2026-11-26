//! Adapters to the operating system: the wall clock, randomness and the
//! system's time zone.
//!
//! The only place in the planner that reads the system clock, the OS random
//! source or the system time zone; everything else takes [`Clock`],
//! [`RandomSource`] and [`ohmydate_domain::IdGenerator`]. They live in the
//! store crate, not the HTTP one, so an app that embeds the planner gets them
//! without the server (PHASE2-PLAN §2.2).

use std::time::{SystemTime, UNIX_EPOCH};

use ohmydate_domain::{Clock, Instant, RandomSource};

/// The wall clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        let epoch_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
            .unwrap_or(0);
        // A clock outside 1970..9999 is clamped rather than trusted.
        Instant::from_epoch_ms(epoch_ms).unwrap_or(if epoch_ms < 0 {
            Instant::MIN
        } else {
            Instant::MAX
        })
    }
}

/// The operating system's random number generator.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsRandom;

impl RandomSource for OsRandom {
    fn fill(&self, buffer: &mut [u8]) {
        // Without OS randomness ids would collide and the launch token would
        // be guessable; there is no safe way to continue.
        if getrandom::fill(buffer).is_err() {
            tracing::error!(target: "ohmydate::system", "the operating system has no randomness source");
            std::process::abort();
        }
    }
}

/// The contract's custom `iana-time-zone` format: a name of the bundled tz
/// database, spelled exactly as the database spells it.
///
/// The reference accepts the names its JavaScript runtime lists
/// (`Intl.supportedValuesOf('timeZone')`, plus `UTC` and `Etc/UTC`), compared
/// as written. The core keeps "compared as written" — `asia/seoul` is not a
/// zone name, and a stored name must be one every client can echo — and
/// takes the list from the tz database instead of from one runtime's ICU.
/// ICU lists its own canonical spellings (`Asia/Calcutta`, `Europe/Kiev`),
/// so the reference refuses the names the database now uses
/// (`Asia/Kolkata`, `Europe/Kyiv`), every `Etc/…` zone but one and the old
/// link names (`US/Pacific`); all of those are zones here. Everything the
/// reference accepts, the core accepts (blueprint 15 §2.4 S3; the schema
/// comparison checks that direction).
#[must_use]
pub fn is_iana_time_zone(name: &str) -> bool {
    // `Factory` is in the database as the zone of a machine nobody has
    // configured; it is nobody's time zone.
    name != "Factory"
        // The lookup itself ignores case; the zone it finds knows its spelling.
        && jiff::tz::TimeZone::get(name).is_ok_and(|zone| zone.iana_name() == Some(name))
}

/// The system's IANA time zone, or `None` when it cannot be determined or is
/// not a zone [`is_iana_time_zone`] accepts. The caller picks the fallback
/// (the server uses `UTC`).
#[must_use]
pub fn system_time_zone() -> Option<String> {
    jiff::tz::TimeZone::system()
        .iana_name()
        .filter(|name| is_iana_time_zone(name))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_clock_is_inside_the_supported_range_and_moves_forward() {
        let first = SystemClock.now();
        let second = SystemClock.now();
        assert!(first > Instant::from_epoch_ms(1_700_000_000_000).unwrap());
        assert!(second >= first);
    }

    #[test]
    fn os_randomness_fills_the_whole_buffer_differently_each_time() {
        let mut first = [0_u8; 32];
        let mut second = [0_u8; 32];
        OsRandom.fill(&mut first);
        OsRandom.fill(&mut second);
        assert_ne!(first, second);
        assert_ne!(first, [0_u8; 32]);
    }

    #[test]
    fn the_system_time_zone_is_a_known_zone_when_there_is_one() {
        if let Some(zone) = system_time_zone() {
            assert!(is_iana_time_zone(&zone), "{zone}");
        }
    }

    #[test]
    fn time_zone_names_are_those_of_the_database_as_it_spells_them() {
        for name in ["Asia/Seoul", "UTC", "Etc/UTC", "Asia/Kolkata", "US/Pacific"] {
            assert!(is_iana_time_zone(name), "{name}");
        }
        for name in ["Factory", "asia/seoul", "Mars/Olympus", "", "+09:00"] {
            assert!(!is_iana_time_zone(name), "{name:?}");
        }
    }
}
