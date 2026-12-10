mod atoms;
mod bpe;
mod clock;
mod crf;
mod decode;
mod guard;
mod itn;
mod onnx;
mod safety;
mod v3;

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use parking_lot::Mutex;

use crate::speech_models::{self, DownloadProgress, Model};
use v3::{config::Asr, runtime::Runtime};

const MODEL_URL: &str = "https://github.com/anomalyco/hex/releases/download/model-cleanup-tagger-3/HexCleanupTagger-3-onnx.zip";
const MODEL_SHA: &str = "e8e468e3e36b45a0c62f6aab136a49ecb0de451e43690f02bffe5303140c42ce";
pub(crate) const MODEL_SIZE: u64 = 26_975_342;
const FILES: [(&str, u64); 3] = [
    ("cleanup_tagger_v3.int8.onnx", 32 * 1024 * 1024),
    ("tokenizer.json", 4 * 1024 * 1024),
    ("runtime.json", 64 * 1024),
];
const BUDGET: Duration = Duration::from_millis(600);
static MODEL: Mutex<Option<(PathBuf, Runtime)>> = Mutex::new(None);

fn folder(root: &Path) -> PathBuf {
    root.join("cleanup-tagger-v3.1")
}

pub(crate) fn installed(root: &Path) -> bool {
    installed_folder(&folder(root))
}

fn installed_folder(folder: &Path) -> bool {
    fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir())
        && FILES.iter().all(|(name, cap)| {
            fs::symlink_metadata(folder.join(name))
                .is_ok_and(|meta| meta.is_file() && (1..=*cap).contains(&meta.len()))
        })
}

pub(crate) fn install(root: &Path, progress: &DownloadProgress) -> Result<()> {
    if installed(root) {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    let staging = tempfile::tempdir_in(root)?;
    let archive = staging.path().join("model.zip");
    speech_models::download_verified_asset(MODEL_URL, &archive, MODEL_SIZE, MODEL_SHA, progress)?;
    let unpacked = staging.path().join("model");
    fs::create_dir(&unpacked)?;
    unpack(&archive, &unpacked)?;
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
    let mut cached = MODEL.lock();
    if cached.as_ref().is_some_and(|(path, _)| *path == folder) {
        *cached = None;
    }
    match fs::symlink_metadata(&folder) {
        Ok(meta) if meta.is_dir() => {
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

fn asr(model: &Model) -> Asr {
    if model.id.contains("parakeet") || model.id.contains("nemotron") {
        Asr::Parakeet
    } else {
        Asr::Qwen3
    }
}

fn load<'a>(
    cached: &'a mut Option<(PathBuf, Runtime)>,
    path: &Path,
) -> Result<&'a Runtime, String> {
    if !installed_folder(path) {
        *cached = None;
        return Err("Cleanup model not installed".into());
    }
    if cached.as_ref().is_none_or(|(cached, _)| cached != path) {
        *cached = Some((path.to_owned(), Runtime::load(path)?));
    }
    Ok(&cached.as_ref().unwrap().1)
}

pub(crate) fn warm(root: &Path) {
    if let Some(mut cached) = MODEL.try_lock() {
        let _ = load(&mut cached, &folder(root));
    }
}

pub(crate) async fn clean(root: PathBuf, model: &'static Model, text: String) -> Option<String> {
    let deadline = Instant::now() + BUDGET;
    smol::future::race(
        smol::unblock(move || {
            let mut cached = MODEL.try_lock_until(deadline)?;
            let runtime = load(&mut cached, &folder(&root)).ok()?;
            clean_text(runtime, asr(model), &text, deadline).ok()
        }),
        async {
            smol::Timer::at(deadline).await;
            None
        },
    )
    .await
}

fn clean_text(
    runtime: &Runtime,
    asr: Asr,
    text: &str,
    deadline: Instant,
) -> Result<String, String> {
    let mut output = String::with_capacity(text.len());
    let protected = guard::ProtectedTerms::default();
    for line in text.split_inclusive('\n') {
        let raw = line.strip_suffix('\n').unwrap_or(line);
        let atoms = atoms::Atoms::new(raw);
        let words = atoms.model_words();
        if words.is_empty() {
            output.push_str(line);
            continue;
        }
        let scores = runtime.score(&words, asr, false, Some(deadline))?;
        let (rendered, _, _) = v3::decode(&atoms, &scores, &runtime.config, asr, &protected)?;
        output.push_str(&itn::format_explicit_emails(&rendered));
        if raw.len() < line.len() {
            output.push('\n');
        }
    }
    if Instant::now() >= deadline || output.trim().is_empty() {
        return Err("Cleanup did not produce text in time".into());
    }
    Ok(output)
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
    #[ignore = "downloads the pinned 27 MB release bundle"]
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
        {
            let cached = MODEL.lock();
            let runtime = &cached.as_ref().unwrap().1;
            assert!(clean_text(runtime, asr(model), "We can, uh, ship.", Instant::now()).is_err());
        }
        remove(root).unwrap();
        assert!(!installed(root));
        assert!(
            smol::block_on(clean(root.to_owned(), model, "We can, uh, ship.".into())).is_none()
        );
    }
}
