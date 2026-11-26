//! The crate is pure (docs/SYNC.md): no files, sockets, processes,
//! environment, clock or randomness, so the app, the server and the
//! simulation tests compute the same thing from the same inputs.

// Helpers outside #[test] functions unwrap too.
#![allow(clippy::unwrap_used)]

use std::path::Path;

fn sources(dir: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push((
                path.display().to_string(),
                std::fs::read_to_string(&path).unwrap(),
            ));
        }
    }
}

#[test]
fn the_crate_reaches_no_io_clock_or_randomness() {
    let mut found = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(found.len() >= 8, "{found:?}");
    let forbidden = [
        concat!("std::", "fs"),
        concat!("std::", "net"),
        concat!("std::", "process"),
        concat!("std::", "env"),
        concat!("std::", "time"),
        concat!("System", "Time"),
        concat!("Instant", "::now"),
        concat!("Timestamp", "::now"),
        concat!("ran", "d::"),
        concat!("get", "random"),
        concat!("unsafe", " "),
    ];
    for (path, source) in found {
        for token in forbidden {
            assert!(!source.contains(token), "{path} uses {token}");
        }
    }
    let manifest = include_str!("../Cargo.toml");
    let dependencies = manifest
        .split("[dependencies]")
        .nth(1)
        .unwrap()
        .split("[dev-dependencies]")
        .next()
        .unwrap();
    let names: Vec<&str> = dependencies
        .lines()
        .filter_map(|line| line.split_once(" = ").map(|(name, _)| name.trim()))
        .collect();
    assert_eq!(
        names,
        [
            "argon2",
            "jiff",
            "ring",
            "serde",
            "serde_json",
            "sha2",
            "zeroize"
        ]
    );
}
