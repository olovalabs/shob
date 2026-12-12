mod client;
mod protocol;

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Instant,
};

use crate::speech_models::{self, DownloadProgress, Model};
use anyhow::{Context, Result, ensure};
use protocol::BUDGET;

const MODEL_URL: &str = "https://github.com/anomalyco/hex/releases/download/model-cleanup-tagger-3/HexCleanupTagger-3-onnx.zip";
const MODEL_SHA: &str = "e8e468e3e36b45a0c62f6aab136a49ecb0de451e43690f02bffe5303140c42ce";
const MODEL_SIZE: u64 = 26_975_342;
const FILES: [(&str, u64); 3] = [
    ("cleanup_tagger_v3.int8.onnx", 32 * 1024 * 1024),
    ("tokenizer.json", 4 * 1024 * 1024),
    ("runtime.json", 64 * 1024),
];

pub(crate) const AVAILABLE: bool = client::AVAILABLE;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Installation {
    #[default]
    Missing,
    ModelOnly,
    Ready,
}

fn folder(root: &Path) -> PathBuf {
    root.join("cleanup-tagger-v3.1")
}

pub(crate) fn installation(root: &Path) -> Installation {
    let path = folder(root);
    if !installed_folder(&path) {
        Installation::Missing
    } else if client::verified(&path) {
        Installation::Ready
    } else {
        Installation::ModelOnly
    }
}

pub(crate) fn installed(root: &Path) -> bool {
    // Recording starts on this check. Hash the engine on the settings scan and before spawn.
    let path = folder(root);
    installed_folder(&path) && client::present(&path)
}

fn installed_folder(folder: &Path) -> bool {
    fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir())
        && FILES.iter().all(|(name, cap)| {
            fs::symlink_metadata(folder.join(name))
                .is_ok_and(|meta| meta.is_file() && (1..=*cap).contains(&meta.len()))
        })
}

pub(crate) fn install(root: &Path, progress: &DownloadProgress) -> Result<()> {
    ensure!(!progress.is_cancelled(), "Download cancelled");
    let state = installation(root);
    if state == Installation::Ready {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    let staging = tempfile::tempdir_in(root)?;
    let engine = client::stage(staging.path(), progress)?;
    ensure!(!progress.is_cancelled(), "Download cancelled");
    if state == Installation::ModelOnly {
        return client::install(engine, &folder(root));
    }
    let archive = staging.path().join("model.zip");
    speech_models::download_verified_asset(MODEL_URL, &archive, MODEL_SIZE, MODEL_SHA, progress)?;
    let unpacked = staging.path().join("model");
    fs::create_dir(&unpacked)?;
    unpack(&archive, &unpacked)?;
    client::install(engine, &unpacked)?;
    ensure!(!progress.is_cancelled(), "Download cancelled");
    remove(root)?;
    fs::rename(unpacked, folder(root)).context("Install cleanup model")
}

fn unpack(archive: &Path, target: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?)?;
    for (name, max) in FILES {
        let mut entry = zip.by_name(&format!("cleanup-v3/{name}"))?;
        ensure!(
            entry.is_file() && entry.size() <= max,
            "Invalid cleanup model file"
        );
        let written = io::copy(
            &mut entry.by_ref().take(max + 1),
            &mut File::create(target.join(name))?,
        )?;
        ensure!(
            (1..=max).contains(&written) && written == entry.size(),
            "Invalid cleanup model size"
        );
    }
    Ok(())
}

pub(crate) fn remove(root: &Path) -> Result<()> {
    let folder = folder(root);
    match fs::symlink_metadata(&folder) {
        Ok(meta) if meta.is_dir() => {
            client::remove(&folder)?;
            for (name, _) in FILES {
                match fs::remove_file(folder.join(name)) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    result => result?,
                }
            }
            fs::remove_dir(folder)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => anyhow::bail!("Cleanup model path is not a directory"),
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub(crate) fn supports(model: &Model) -> bool {
    model.languages == ["en"]
}

pub(crate) fn warm(root: &Path) {
    client::warm(&folder(root));
}

pub(crate) async fn clean(root: PathBuf, model: &'static Model, text: String) -> Option<String> {
    let deadline = Instant::now() + BUDGET;
    smol::future::race(
        smol::unblock(move || {
            let parakeet = model.id.contains("parakeet") || model.id.contains("nemotron");
            client::clean(&folder(&root), parakeet, &text, deadline)
        }),
        async {
            smol::Timer::at(deadline).await;
            None
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_english_speech_models_use_local_cleanup() {
        for id in ["tstt/tiny", "handy-computer/parakeet-unified-en-0.6b-gguf"] {
            assert!(supports(
                speech_models::CATALOG
                    .iter()
                    .find(|model| model.id == id)
                    .unwrap()
            ));
        }
        assert!(!supports(
            speech_models::CATALOG
                .iter()
                .find(|model| model.name == "Whisper Medium")
                .unwrap()
        ));
    }

    #[test]
    fn missing_or_partial_cleanup_preserves_dictation_and_cancels_install() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = folder(root);
        fs::create_dir(&path).unwrap();
        for (file, _) in FILES {
            fs::write(path.join(file), b"partial").unwrap();
        }
        assert_eq!(installation(root), Installation::ModelOnly);
        let progress = DownloadProgress::default();
        progress.cancel();
        assert!(install(root, &progress).is_err());
        assert!(!installed(root));
        let text = "Do not change my transcript.";
        let model = &speech_models::CATALOG[0];
        assert!(smol::block_on(clean(root.to_owned(), model, text.into())).is_none());
        remove(root).unwrap();
        assert!(!path.exists());
    }

    #[test]
    #[ignore = "requires SHOB_CLEANUP_WORKER at build time and downloads the pinned model"]
    fn published_cleanup_model_installs_cleans_and_removes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert!(!installed(root));
        install(root, &DownloadProgress::default()).unwrap();
        assert!(installed(root));
        let model = &speech_models::CATALOG[0];
        let start = Instant::now();
        warm(root);
        println!("Cold model warmup: {:?}", start.elapsed());
        for (raw, expected) in [
            ("We can, uh, ship today.", "We can ship today."),
            ("I I think we should ship.", "I think we should ship."),
            (
                "Send the report on Tuesday, no wait, Wednesday.",
                "Send the report on Wednesday.",
            ),
            ("Let's meet at 1830.", "Let's meet at 18:30."),
            (
                "Email me at alice at example dot com.",
                "Email me at alice@example.com.",
            ),
            (
                "Keep useState and --no-verify unchanged.",
                "Keep useState and --no-verify unchanged.",
            ),
        ] {
            let start = Instant::now();
            let cleaned = smol::block_on(clean(root.to_owned(), model, raw.to_owned()));
            println!("{raw:?} → {cleaned:?} ({:?})", start.elapsed());
            assert_eq!(cleaned.as_deref(), Some(expected), "{raw}");
        }
        assert!(client::clean(&folder(root), false, "We can, uh, ship.", Instant::now()).is_none());
        client::remove(&folder(root)).unwrap();
        assert_eq!(installation(root), Installation::ModelOnly);
        let progress = DownloadProgress::default();
        install(root, &progress).unwrap();
        assert!(installed(root));
        assert_eq!(Some(progress.bytes_written()), client::size());
        remove(root).unwrap();
        assert!(!installed(root));
        assert!(
            smol::block_on(clean(root.to_owned(), model, "We can, uh, ship.".into())).is_none()
        );
    }
}
