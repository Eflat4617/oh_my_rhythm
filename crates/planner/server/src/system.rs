//! Adapters to the operating system that only the server binary needs: the
//! test clock, the launch token, the data directory and the locale.
//!
//! The wall clock, randomness and the system time zone are in
//! `ohmydate_store::system`, where an app that embeds the planner finds them
//! without this crate.

use std::path::PathBuf;

use ohmydate_domain::RandomSource;
#[cfg(feature = "test-clock")]
use ohmydate_domain::{Clock, Instant};
#[cfg(feature = "test-clock")]
use ohmydate_store::system::SystemClock;

/// The wall clock moved by a fixed number of milliseconds. **Tests only.**
///
/// End-to-end tests need "now" to be a chosen moment (a Monday morning, the
/// night before a time-zone change) while every tier — core, browser, test —
/// agrees on it. The offset is fixed for the life of the process, like the
/// reference's `E2E_FAKE_NOW`.
///
/// The type exists only with the cargo feature `test-clock`, which is off by
/// default. A build without it — every build that is packaged — has no way
/// to run on any clock but the system's.
#[cfg(feature = "test-clock")]
#[derive(Debug, Clone, Copy)]
pub struct ShiftedClock {
    offset_ms: i64,
}

#[cfg(feature = "test-clock")]
impl ShiftedClock {
    #[must_use]
    pub fn new(offset_ms: i64) -> Self {
        Self { offset_ms }
    }
}

#[cfg(feature = "test-clock")]
impl Clock for ShiftedClock {
    fn now(&self) -> Instant {
        // Past either end of 1970..9999 the clock stops at that end.
        SystemClock
            .now()
            .checked_add_ms(self.offset_ms)
            .unwrap_or(if self.offset_ms < 0 {
                Instant::MIN
            } else {
                Instant::MAX
            })
    }
}

/// A fresh launch token: 256 random bits as 64 hex characters.
#[must_use]
pub fn new_launch_token(random: &dyn RandomSource) -> String {
    use std::fmt::Write as _;
    let mut bytes = [0_u8; 32];
    random.fill(&mut bytes);
    let mut token = String::with_capacity(64);
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(token, "{byte:02x}");
    }
    token
}

/// Where the data file lives when `--data-dir` is not given:
/// `$XDG_DATA_HOME/ohmydate`, else `$HOME/.local/share/ohmydate`.
#[must_use]
pub fn default_data_dir(xdg_data_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let absolute = |value: &&str| value.starts_with('/');
    xdg_data_home
        .filter(absolute)
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(absolute)
                .map(|home| PathBuf::from(home).join(".local/share"))
        })
        .map(|base| base.join("ohmydate"))
}

/// A BCP 47 tag from a POSIX locale value (`ko_KR.UTF-8` → `ko-KR`), or
/// `None` for `C`, `POSIX` and values that are not a language tag.
#[must_use]
pub fn locale_from_posix(value: &str) -> Option<String> {
    let tag = value
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .replace('_', "-");
    let valid = (2..=35).contains(&tag.len())
        && tag
            .split('-')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()))
        && tag.split('-').next().is_some_and(|language| {
            (2..=3).contains(&language.len()) && language.chars().all(|c| c.is_ascii_lowercase())
        });
    valid.then_some(tag)
}

#[cfg(test)]
mod tests {
    use ohmydate_store::system::OsRandom;

    use super::*;

    #[cfg(feature = "test-clock")]
    #[test]
    fn a_shifted_clock_is_the_wall_clock_plus_its_offset() {
        const DAY_MS: i64 = 24 * 60 * 60 * 1000;
        for offset_ms in [0, 1, 90 * DAY_MS, -400 * DAY_MS] {
            let before = SystemClock.now().epoch_ms();
            let shifted = ShiftedClock::new(offset_ms).now().epoch_ms();
            let after = SystemClock.now().epoch_ms();
            assert!(
                (before + offset_ms..=after + offset_ms).contains(&shifted),
                "{offset_ms}: {shifted} is not between {before} and {after} plus the offset"
            );
        }
    }

    #[cfg(feature = "test-clock")]
    #[test]
    fn a_shifted_clock_stops_at_the_ends_of_the_supported_range() {
        assert_eq!(ShiftedClock::new(i64::MAX).now(), Instant::MAX);
        assert_eq!(ShiftedClock::new(i64::MIN).now(), Instant::MIN);
        assert_eq!(
            ShiftedClock::new(Instant::MAX.epoch_ms()).now(),
            Instant::MAX
        );
        assert_eq!(
            ShiftedClock::new(-Instant::MAX.epoch_ms()).now(),
            Instant::MIN
        );
    }

    #[test]
    fn launch_tokens_are_64_hex_characters_and_differ() {
        let first = new_launch_token(&OsRandom);
        let second = new_launch_token(&OsRandom);
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn the_data_dir_follows_xdg_and_ignores_relative_values() {
        assert_eq!(
            default_data_dir(Some("/data"), Some("/home/u")),
            Some(PathBuf::from("/data/ohmydate"))
        );
        assert_eq!(
            default_data_dir(None, Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/share/ohmydate"))
        );
        assert_eq!(
            default_data_dir(Some("relative"), Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/share/ohmydate"))
        );
        assert_eq!(default_data_dir(None, None), None);
        assert_eq!(default_data_dir(Some(""), Some("")), None);
    }

    #[test]
    fn posix_locales_become_language_tags() {
        assert_eq!(locale_from_posix("ko_KR.UTF-8").as_deref(), Some("ko-KR"));
        assert_eq!(locale_from_posix("en_US").as_deref(), Some("en-US"));
        assert_eq!(locale_from_posix("de").as_deref(), Some("de"));
        assert_eq!(locale_from_posix("sr_RS@latin").as_deref(), Some("sr-RS"));
        for value in ["C", "POSIX", "", "C.UTF-8", "x", "ko_KR/../etc"] {
            assert_eq!(locale_from_posix(value), None, "{value}");
        }
    }
}
