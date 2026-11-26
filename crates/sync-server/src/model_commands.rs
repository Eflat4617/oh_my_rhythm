//! The binary's `model` commands (a module of `src/main.rs`, not of the
//! library): the shared embedding's model on a server with accounts
//! (`rhythm_sync_server::embedding`, PHASE8-PLAN §2.7).
//!
//! * `model status`: whether the pinned model is installed and its whole
//!   file matches its pin; without it notices are not classified.
//! * `model install`: downloads the pinned model into
//!   `<data>/embedding/models/`.
//! * `model check --llama <FILE>`: runs the engine once on synthetic
//!   notices, as `serve` would, and prints the times and its peak memory.
//!   The prototypes' vectors it embeds are kept for `serve`.

use std::path::{Path, PathBuf};

use super::ModelCommand;

#[cfg(not(unix))]
#[allow(clippy::print_stderr)]
pub fn run(_command: ModelCommand, _directory: &Path, _llama: Option<PathBuf>) -> Result<(), u8> {
    eprintln!("error: the shared embedding runs on Linux servers only");
    Err(super::EXIT_USAGE)
}

#[cfg(unix)]
#[allow(clippy::print_stderr)]
pub fn run(command: ModelCommand, directory: &Path, llama: Option<PathBuf>) -> Result<(), u8> {
    use rhythm_sync_server::embedding::{DIRECTORY, model::ModelPin};
    let pin = ModelPin::catalog().map_err(|reason| {
        eprintln!("error: {reason}");
        super::EXIT_FAILURE
    })?;
    let embedding = directory.join(DIRECTORY);
    match command {
        ModelCommand::Status => unix::status(&pin, &embedding),
        ModelCommand::Install => unix::install(&pin, &embedding),
        ModelCommand::Check => unix::check(directory, llama),
    }
}

#[cfg(unix)]
mod unix {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use rhythm_device_sync::wire::core_link::{EmbedAnswer, EmbedNotice, EmbedRequest};
    use rhythm_sync_server::embedding::model::{self, Installed, ModelPin, ModelState};
    use rhythm_sync_server::embedding::{EmbedSettings, Embedder};

    use super::super::{EXIT_FAILURE, EXIT_USAGE, LLAMA_VARIABLE};

    /// How often an install says how far it is.
    const PROGRESS_STEP: u64 = 64 << 20;

    #[allow(clippy::print_stdout)]
    fn describe(pin: &ModelPin, path: &Path) {
        println!(
            "Model: {} ({})\nSource: {} at {}, {}\nSize: {} bytes\nSHA-256: {}\nFile: {}",
            pin.name,
            pin.id,
            pin.repository,
            pin.revision,
            pin.filename,
            pin.bytes,
            pin.sha256,
            path.display()
        );
    }

    #[allow(clippy::print_stdout, clippy::print_stderr)]
    pub(super) fn status(pin: &ModelPin, embedding: &Path) -> Result<(), u8> {
        let path = pin.path(embedding);
        describe(pin, &path);
        match model::check(&path, pin) {
            Ok(ModelState::Ready) => {
                println!("State: installed; the whole file matches its pin.");
                Ok(())
            }
            Ok(ModelState::Missing) => {
                println!(
                    "State: no model: notices are not classified. Install it with \
                     `rhythm-sync-server model install`."
                );
                Err(EXIT_FAILURE)
            }
            Ok(ModelState::Mismatch) => {
                println!(
                    "State: the file does not match its pin: notices are not classified. \
                     Install it again with `rhythm-sync-server model install`."
                );
                Err(EXIT_FAILURE)
            }
            Err(error) => {
                eprintln!("error: cannot read {}: {}", path.display(), error.kind());
                Err(EXIT_FAILURE)
            }
        }
    }

    fn runtime() -> Result<tokio::runtime::Runtime, u8> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| EXIT_FAILURE)
    }

    #[allow(clippy::print_stdout, clippy::print_stderr)]
    pub(super) fn install(pin: &ModelPin, embedding: &Path) -> Result<(), u8> {
        let path = pin.path(embedding);
        describe(pin, &path);
        let mut reported = 0;
        let mut progress = |done: u64, total: u64| {
            if done >= reported + PROGRESS_STEP || done == total {
                reported = done;
                eprintln!("{} of {} MiB", done >> 20, total >> 20);
            }
        };
        let installed =
            runtime()?.block_on(model::install(embedding, pin, &model::Https, &mut progress));
        match installed {
            Ok(Installed::Already) => {
                println!("It is installed already; the whole file matches its pin.");
                Ok(())
            }
            Ok(Installed::Downloaded) => {
                println!(
                    "Installed: the downloaded file matches its pinned size and SHA-256. \
                     The accounts' cores classify their notices with it once `serve` runs \
                     with --llama."
                );
                Ok(())
            }
            Err(reason) => {
                eprintln!("error: {reason}\nNothing was installed.");
                Err(EXIT_FAILURE)
            }
        }
    }

    /// Synthetic notices of three categories, and one as long as the
    /// classifier reads.
    fn notices() -> Vec<EmbedNotice> {
        let notice = |title: &str, body: &str| EmbedNotice {
            title: title.to_owned(),
            body: body.to_owned(),
        };
        vec![
            notice(
                "2026학년도 2학기 국가장학금 2차 신청 안내",
                "한국장학재단 국가장학금 2차 신청 기간과 제출 서류를 안내합니다. 기한 안에 신청해 주세요.",
            ),
            notice(
                "중간고사 시험 일정 및 시험 장소 안내",
                "이번 학기 중간고사는 10월 셋째 주에 실시합니다. 시험 장소는 강의실 변경 공지를 확인하세요.",
            ),
            notice(
                "벨라르미노 학사 하계 입사 신청 안내",
                "기숙사 하계 입사 신청 일정과 기숙사비 납부 방법을 알려 드립니다.",
            ),
            notice(
                "수업 운영 안내",
                &"이번 주 수업은 강의계획서에 따라 진행하며 과제 제출 기한과 출석 기준을 다시 안내합니다. "
                    .repeat(30),
            ),
        ]
    }

    /// The engine's peak resident memory, in bytes (`VmHWM`), on Linux.
    fn peak_memory(pid: u32) -> Option<u64> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
        let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kib * 1024)
    }

    fn seconds(duration: Duration) -> String {
        format!("{:.1} s", duration.as_secs_f64())
    }

    #[allow(clippy::print_stdout, clippy::print_stderr)]
    pub(super) fn check(directory: &Path, llama: Option<PathBuf>) -> Result<(), u8> {
        let Some(llama) = llama else {
            eprintln!("error: model check needs the engine: pass --llama or set {LLAMA_VARIABLE}");
            return Err(EXIT_USAGE);
        };
        let mut settings = EmbedSettings::new(llama, directory).map_err(|reason| {
            eprintln!("error: {reason}");
            EXIT_FAILURE
        })?;
        // Its own socket directory: `serve` may be running.
        settings.runtime = settings
            .directory
            .join(format!("check-{}", std::process::id()));
        settings.engine_log = std::env::var("RHYTHM_SYNC_LOG").as_deref() == Ok("debug");
        let runtime_dir = settings.runtime.clone();
        let model_path = settings.pin.path(&settings.directory);
        let notices = notices();
        let body = serde_json::to_vec(&EmbedRequest {
            config_hash: rhythm_embed::config_hash().to_owned(),
            notices: notices.clone(),
        })
        .map_err(|_| EXIT_FAILURE)?;
        println!(
            "Engine: {}\nModel: {}",
            settings.llama.display(),
            model_path.display()
        );
        let (first, again, memory) = runtime()?.block_on(async {
            let embedder = Embedder::new(settings);
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let task = tokio::spawn(Embedder::run(embedder.clone(), async {
                let _ = stopped.await;
            }));
            let started = Instant::now();
            let first = embedder.embed("model-check", &body).await;
            let first = (first, started.elapsed());
            let again = if matches!(first.0, EmbedAnswer::Embedded { .. }) {
                let started = Instant::now();
                let again = embedder.embed("model-check", &body).await;
                Some((again, started.elapsed()))
            } else {
                None
            };
            let memory = embedder.status().engine.and_then(peak_memory);
            let _ = stop.send(());
            let _ = task.await;
            (first, again, memory)
        });
        let _ = std::fs::remove_dir_all(&runtime_dir);
        let (answer, took) = first;
        let EmbedAnswer::Embedded {
            notices: embedded, ..
        } = answer
        else {
            eprintln!(
                "error: nothing was embedded ({}). `model status` tells whether the model is \
                 installed; RHYTHM_SYNC_LOG=debug shows the engine's own log.",
                answer.outcome()
            );
            return Err(EXIT_FAILURE);
        };
        println!(
            "First batch (the whole-file check, loading, {} prototypes and {} notices): {}",
            rhythm_embed::prototype_inputs().len(),
            notices.len(),
            seconds(took)
        );
        if let Some((again, took)) = again {
            println!(
                "The same {} notices again: {} ({})",
                notices.len(),
                seconds(took),
                again.outcome()
            );
        }
        if let Some(bytes) = memory {
            #[allow(clippy::cast_precision_loss)]
            let gib = bytes as f64 / f64::from(1_u32 << 30);
            println!("Engine peak memory (VmHWM): {gib:.2} GiB");
        }
        for (notice, result) in notices.iter().zip(embedded) {
            println!(
                "  {}{}  {:.3}  {}",
                result.category,
                if result.low_confidence {
                    " (low confidence)"
                } else {
                    ""
                },
                result.score,
                notice.title
            );
        }
        Ok(())
    }
}
