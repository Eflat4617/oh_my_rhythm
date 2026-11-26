//! The category prototypes' vectors (`rhythm_embed::prototype_inputs`),
//! kept on disk per model and classification contract: the engine embeds
//! them once, and a restarted supervisor reads them instead of embedding
//! them again.
//!
//! A file is `<data>/embedding/prototypes/<model sha256>-<config hash>.json`
//! (owner-only), written whole and renamed into place. One that does not
//! read as the prototypes of that model and contract, in their order, is
//! ignored and made again.

use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::files;

/// Each prototype's category and unit vector, in `prototype_inputs`'s order.
pub type Prototypes = Arc<Vec<(&'static str, Vec<f32>)>>;

#[derive(Serialize, Deserialize)]
struct Stored {
    model: String,
    config_hash: String,
    prototypes: Vec<(String, Vec<f32>)>,
}

/// Where the prototypes of `model` under `config` are kept.
#[must_use]
pub fn path(embedding: &Path, model: &str, config: &str) -> PathBuf {
    embedding
        .join("prototypes")
        .join(format!("{model}-{config}.json"))
}

/// The kept prototypes of `model` under `config`, when there are any and
/// they read as such.
#[must_use]
pub fn load(embedding: &Path, model: &str, config: &str) -> Option<Prototypes> {
    let text = std::fs::read(path(embedding, model, config)).ok()?;
    let stored: Stored = serde_json::from_slice(&text).ok()?;
    if stored.model != model || stored.config_hash != config {
        return None;
    }
    let expected = rhythm_embed::prototype_inputs();
    if stored.prototypes.len() != expected.len() {
        return None;
    }
    let dimension = stored.prototypes.first()?.1.len();
    let mut prototypes = Vec::with_capacity(expected.len());
    for ((category, _), (stored_category, vector)) in expected.into_iter().zip(stored.prototypes) {
        if stored_category != category || !usable(&vector, dimension) {
            return None;
        }
        prototypes.push((category, vector));
    }
    Some(Arc::new(prototypes))
}

/// A vector of `dimension` finite values of unit length.
fn usable(vector: &[f32], dimension: usize) -> bool {
    if vector.is_empty() || vector.len() != dimension || !vector.iter().all(|v| v.is_finite()) {
        return false;
    }
    let norm: f64 = vector.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
    (norm.sqrt() - 1.0).abs() < 1e-3
}

/// Keeps the prototypes of `model` under `config`.
///
/// # Errors
///
/// When the file cannot be written.
pub fn save(
    embedding: &Path,
    model: &str,
    config: &str,
    prototypes: &Prototypes,
) -> io::Result<()> {
    let final_path = path(embedding, model, config);
    let directory = final_path
        .parent()
        .ok_or_else(|| io::Error::other("no prototypes directory"))?;
    files::create_private_dir(directory)?;
    let stored = Stored {
        model: model.to_owned(),
        config_hash: config.to_owned(),
        prototypes: prototypes
            .iter()
            .map(|(category, vector)| ((*category).to_owned(), vector.clone()))
            .collect(),
    };
    let bytes = serde_json::to_vec(&stored).map_err(io::Error::other)?;
    let partial = final_path.with_extension("json.partial");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    let mut file = files::owner_only(&mut options).open(&partial)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&partial, &final_path)?;
    files::sync_dir(directory)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn prototypes() -> Prototypes {
        Arc::new(
            rhythm_embed::prototype_inputs()
                .into_iter()
                .enumerate()
                .map(|(index, (category, _))| {
                    let angle = index as f32;
                    (category, vec![angle.cos(), angle.sin()])
                })
                .collect(),
        )
    }

    #[test]
    fn prototypes_are_kept_per_model_and_contract() {
        let directory =
            std::env::temp_dir().join(format!("rhythm-sync-prototypes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let (model, config) = ("06".repeat(32), "ab".repeat(32));
        assert!(load(&directory, &model, &config).is_none());
        let kept = prototypes();
        save(&directory, &model, &config, &kept).unwrap();
        assert_eq!(load(&directory, &model, &config).unwrap(), kept);
        // Another model or contract has none.
        assert!(load(&directory, &"07".repeat(32), &config).is_none());
        assert!(load(&directory, &model, &"ac".repeat(32)).is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(path(&directory, &model, &config))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A file that does not read as these prototypes is ignored.
        let file = path(&directory, &model, &config);
        let mut stored: Stored = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        for broken in [
            {
                let mut copy = serde_json::to_value(&stored).unwrap();
                copy["prototypes"].as_array_mut().unwrap().pop();
                copy
            },
            {
                let mut copy = serde_json::to_value(&stored).unwrap();
                copy["prototypes"][0][0] = "기타".into();
                copy
            },
            {
                let mut copy = serde_json::to_value(&stored).unwrap();
                copy["prototypes"][3][1] = serde_json::json!([3.0, 4.0]);
                copy
            },
            {
                let mut copy = serde_json::to_value(&stored).unwrap();
                copy["model"] = "07".repeat(32).into();
                copy
            },
        ] {
            std::fs::write(&file, broken.to_string()).unwrap();
            assert!(load(&directory, &model, &config).is_none(), "{broken}");
        }
        stored.prototypes[1].1 = vec![1.0];
        std::fs::write(&file, serde_json::to_vec(&stored).unwrap()).unwrap();
        assert!(load(&directory, &model, &config).is_none());
        std::fs::write(&file, b"not json").unwrap();
        assert!(load(&directory, &model, &config).is_none());
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
