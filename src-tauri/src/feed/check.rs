//! The development feed, in debug builds only (a release build has none of this): a feed signed
//! with RFC 8032's first test key and served from this machine's loopback, so that the Android
//! background check (`scripts/android-app-check.mjs --scenario background`, B33) can bring a new
//! notice while the app is in the background and the emulator has no network (it reaches the
//! host's loopback through `adb reverse`). It is on only while the app's data folder holds
//! [`FILE`], `{"port": 7830, "interval_seconds": 60}`, which the check writes there and removes.
//! The feed then comes only from `http://127.0.0.1:<port>/` and must verify with the test key,
//! never the production one; its files are the committed fixture `scripts/fixtures/check-feed/`
//! (written by `feed::tests::write_check_feed`).
use super::transport::{self, Base, FetchError, Transport};
use std::{net::Ipv4Addr, path::Path, sync::atomic::AtomicBool, time::Duration};
use url::{Host, Url};

pub(crate) const FILE: &str = "check-feed.json";
/// RFC 8032 §7.1 TEST 1's public key: a published test vector, whose secret is published too.
pub(crate) const KEY: [u8; 32] = [
    0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07, 0x3a,
    0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a,
];
/// Between syncs of the development feed, in seconds.
const INTERVALS: std::ops::RangeInclusive<u64> = 15..=30 * 60;
const MAX_FILE_BYTES: u64 = 1024;

pub(crate) struct CheckFeed {
    pub(crate) base: Base,
    pub(crate) interval: Duration,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    port: u16,
    interval_seconds: u64,
}

/// The development feed named in `data_root`, if the check put its file there.
pub(crate) fn read(data_root: &Path) -> Option<CheckFeed> {
    let path = data_root.join(FILE);
    if std::fs::metadata(&path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    parse(&std::fs::read(path).ok()?)
}

fn parse(bytes: &[u8]) -> Option<CheckFeed> {
    let settings: Settings = serde_json::from_slice(bytes).ok()?;
    if settings.port < 1024 || !INTERVALS.contains(&settings.interval_seconds) {
        return None;
    }
    Some(CheckFeed {
        base: Base::loopback(settings.port),
        interval: Duration::from_secs(settings.interval_seconds),
    })
}

/// Plain HTTP to 127.0.0.1 and nowhere else, with the HTTPS transport's limits and checks.
pub(crate) struct LoopbackTransport;

impl Transport for LoopbackTransport {
    async fn get(&self, url: &Url, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>, FetchError> {
        if url.scheme() != "http" || url.host() != Some(Host::Ipv4(Ipv4Addr::LOCALHOST)) {
            return Err(FetchError::Failed(
                "개발용 공지 피드는 이 기기의 루프백에서만 받습니다.".into(),
            ));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(45))
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|_| {
                FetchError::Failed("개발용 공지 피드 연결을 준비하지 못했습니다.".into())
            })?;
        tokio::select! {
            result = transport::receive(&client, url, limit, cancel) => result,
            _ = transport::cancelled(cancel) => Err(FetchError::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_names_a_loopback_port_and_an_interval() {
        let feed = parse(br#"{"port": 7830, "interval_seconds": 60}"#).unwrap();
        assert_eq!(feed.base.as_str(), "http://127.0.0.1:7830/");
        assert_eq!(feed.interval, Duration::from_secs(60));
        for refused in [
            &br#"{"port": 80, "interval_seconds": 60}"#[..],
            br#"{"port": 7830, "interval_seconds": 5}"#,
            br#"{"port": 7830, "interval_seconds": 7200}"#,
            br#"{"port": 7830, "interval_seconds": 60, "host": "example.org"}"#,
            br#"{"port": 7830}"#,
            b"not json",
        ] {
            assert!(
                parse(refused).is_none(),
                "{}",
                String::from_utf8_lossy(refused)
            );
        }
    }

    #[test]
    fn without_its_file_there_is_no_development_feed() {
        let directory = tempfile::tempdir().unwrap();
        assert!(read(directory.path()).is_none());
        std::fs::write(
            directory.path().join(FILE),
            br#"{"port": 7830, "interval_seconds": 60}"#,
        )
        .unwrap();
        assert!(read(directory.path()).is_some());
        std::fs::write(directory.path().join(FILE), vec![b' '; 2048]).unwrap();
        assert!(read(directory.path()).is_none());
    }

    #[tokio::test]
    async fn the_transport_goes_nowhere_but_the_loopback() {
        let cancel = AtomicBool::new(false);
        for url in [
            "https://127.0.0.1:7830/manifest.json",
            "http://localhost:7830/manifest.json",
            "http://10.0.2.2:7830/manifest.json",
            "http://rhythm-feed.hiyabye0465.workers.dev/manifest.json",
        ] {
            let refused = LoopbackTransport
                .get(&Url::parse(url).unwrap(), 1024, &cancel)
                .await;
            assert!(matches!(refused, Err(FetchError::Failed(_))), "{url}");
        }
    }
}
