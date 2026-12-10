use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        LazyLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
pub enum Engine {
    Tstt,
    VoxNexus,
    #[default]
    TranscribeCpp,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub license: String,
    pub languages: Vec<String>,
    pub supports_streaming: bool,
    #[serde(default)]
    pub engine: Engine,
    revision: String,
    filename: String,
    sha256: String,
}

#[derive(Deserialize)]
struct Catalog {
    models: Vec<Model>,
}

pub static CATALOG: LazyLock<Vec<Model>> = LazyLock::new(|| {
    let mut catalog = serde_json::from_str::<Catalog>(include_str!("../assets/speech-models.json"))
        .expect("valid bundled speech model catalog")
        .models;
    catalog.splice(
        0..0,
        [
            Model {
                id: "voxnexusai/VoxNexus-ASR-en-24M-v1".into(),
                name: "VoxNexus ASR English 24M".into(),
                size: 30 * 1024 * 1024,
                license: "VoxNexus ASR Community 1.0".into(),
                languages: vec!["en".into()],
                supports_streaming: false,
                engine: Engine::VoxNexus,
                revision: "main".into(),
                filename: "voxnexus-en-offline-int8".into(),
                sha256: String::new(),
            },
            tstt(
                "tiny",
                "tstt Tiny",
                13_939_686,
                "780722eb868f312ee1725bcd627de8b97627b54db12c932839c42935a83ad3fb",
            ),
            tstt(
                "accurate",
                "tstt Accurate",
                116_518_407,
                "2a817b96d9c9e134d413fbab0d6815bc95dd320a9bafb75f8d03434f04bfbc70",
            ),
        ],
    );
    catalog
});

fn tstt(id: &str, name: &str, size: u64, sha256: &str) -> Model {
    Model {
        id: format!("tstt/{id}"),
        name: name.into(),
        size,
        license: "cc-by-4.0".into(),
        languages: vec!["en".into()],
        supports_streaming: false,
        engine: Engine::Tstt,
        revision: "v0.2.0".into(),
        filename: format!("{id}.q8.tstt"),
        sha256: sha256.into(),
    }
}

#[derive(Default)]
pub struct DownloadProgress {
    bytes_written: AtomicU64,
    cancelled: AtomicBool,
}

impl DownloadProgress {
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

impl Model {
    pub(crate) const fn supports_dictation(&self) -> bool {
        let supported_arch = cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));
        let supported_unix = cfg!(any(target_os = "linux", target_os = "macos"));
        supported_arch
            && match self.engine {
                Engine::Tstt => supported_unix,
                Engine::TranscribeCpp | Engine::VoxNexus => supported_unix || cfg!(windows),
            }
    }

    pub fn source(&self) -> String {
        match self.engine {
            Engine::Tstt => format!(
                "https://github.com/spelabs-ai/tstt/releases/download/{}/{}",
                self.revision, self.filename
            ),
            Engine::VoxNexus => format!("https://huggingface.co/{}", self.id),
            Engine::TranscribeCpp => format!(
                "https://huggingface.co/{}/resolve/{}/{}",
                self.id, self.revision, self.filename
            ),
        }
    }

    pub(crate) fn path(&self, root: &Path) -> PathBuf {
        if self.engine == Engine::VoxNexus {
            return root.join(&self.filename).join("offline-int8");
        }
        root.join(format!("{}-{}", self.sha256, self.filename))
    }

    pub fn installed(&self, root: &Path) -> bool {
        if self.engine == Engine::VoxNexus {
            return ["encoder.onnx", "decoder.onnx", "joiner.onnx", "tokens.txt"]
                .iter()
                .all(|file| {
                    fs::symlink_metadata(self.path(root).join(file))
                        .is_ok_and(|meta| meta.is_file() && meta.len() > 0)
                });
        }
        fs::symlink_metadata(self.path(root))
            .is_ok_and(|meta| meta.is_file() && meta.len() == self.size)
    }

    pub fn remove(&self, root: &Path) -> Result<()> {
        if self.engine == Engine::VoxNexus {
            for file in [
                "encoder.onnx",
                "decoder.onnx",
                "joiner.onnx",
                "tokens.txt",
                "SHA256SUMS",
            ] {
                match fs::remove_file(self.path(root).join(file)) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    result => result.context("remove VoxNexus model file")?,
                }
            }
            return Ok(());
        }
        match fs::remove_file(self.path(root)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result.context("remove speech model"),
        }
    }

    pub fn download(&self, root: &Path, progress: &DownloadProgress) -> Result<()> {
        ensure!(!progress.is_cancelled(), "Download cancelled");
        if self.installed(root) {
            return Ok(());
        }
        ensure!(
            self.engine != Engine::VoxNexus,
            "Accept the VoxNexus license and install the model using the setup instructions in the README."
        );
        download_verified_asset(
            &self.source(),
            &self.path(root),
            self.size,
            &self.sha256,
            progress,
        )
    }
}

pub(crate) fn download_verified_asset(
    url: &str,
    destination: &Path,
    size: u64,
    checksum: &str,
    progress: &DownloadProgress,
) -> Result<()> {
    let root = destination.parent().context("Missing asset directory")?;
    fs::create_dir_all(root).context("create asset directory")?;
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .build()?;
    let mut response = client.get(url).send()?.error_for_status()?;
    if let Some(expected) = response.content_length() {
        ensure!(expected == size, "Unexpected download size");
    }
    let mut staged = tempfile::NamedTempFile::new_in(root).context("stage download")?;
    copy_verified(
        &mut response,
        staged.as_file_mut(),
        size,
        checksum,
        progress,
    )?;
    staged.as_file().sync_all().context("flush download")?;
    ensure!(!progress.is_cancelled(), "Download cancelled");
    staged.persist(destination).context("install download")?;
    Ok(())
}

fn copy_verified(
    mut input: impl Read,
    file: &mut File,
    size: u64,
    checksum: &str,
    progress: &DownloadProgress,
) -> Result<()> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut remaining = size;
    loop {
        ensure!(!progress.is_cancelled(), "Download cancelled");
        let read = input
            .read(&mut buffer)
            .context("read speech model download")?;
        if read == 0 {
            break;
        }
        if read as u64 > remaining {
            bail!("Speech model download exceeds its expected size");
        }
        remaining -= read as u64;
        hash.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .context("write speech model")?;
        progress
            .bytes_written
            .store(size - remaining, Ordering::Relaxed);
    }
    ensure!(remaining == 0, "Incomplete speech model download");
    ensure!(
        format!("{:x}", hash.finalize()) == checksum,
        "Speech model checksum mismatch"
    );
    Ok(())
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub fn tstt_executable() -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let (file, size, checksum) = (
        "tstt-linux-x86_64",
        360_368,
        "973d4a87634bb1aaa10a2db7342637620e4f2ec3cad1115b398ef16bf14ca840",
    );
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    let (file, size, checksum) = (
        "tstt-linux-arm64",
        247_104,
        "9438be84b8cd8225945bfba5839ab80185fd303c747f3519735c6c7d65bef441",
    );
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    let (file, size, checksum) = (
        "tstt-macos-x86_64",
        289_632,
        "148cecd21adb539ab35ca8f1f831b45163b21d5c112a0d9794383104a556d58f",
    );
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let (file, size, checksum) = (
        "tstt-macos-arm64",
        221_816,
        "1a84d9a688cdcb6d2a6420f633b54639cde251dc61639347f50ba7d4b0fdb405",
    );
    let mut artifact = tstt("runtime", "tstt runtime", size, checksum);
    artifact.filename = file.into();
    let root = crate::paths::data_dir().join("speech-runtime");
    artifact
        .download(&root, &DownloadProgress::default())
        .context("install tstt runtime")?;
    let path = artifact.path(&root);
    let mut bytes = Vec::with_capacity(size as usize);
    File::open(&path)?.take(size + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == size && format!("{:x}", Sha256::digest(&bytes)) == checksum,
        "tstt runtime checksum mismatch"
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

pub fn directory() -> PathBuf {
    crate::paths::data_dir().join("speech-models")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn pinned_catalog_has_unique_ids_and_safe_artifact_paths() {
        let mut ids = HashSet::new();
        let mut files = HashSet::new();
        for model in &*CATALOG {
            assert!(ids.insert(&model.id));
            assert!(files.insert((&model.sha256, &model.filename)));
            assert!(model.size > 0 && !model.license.is_empty() && !model.languages.is_empty());
            if model.engine == Engine::VoxNexus {
                assert_eq!(model.languages, ["en"]);
                assert!(
                    model
                        .path(Path::new("models"))
                        .ends_with("voxnexus-en-offline-int8/offline-int8")
                );
                continue;
            }
            assert_eq!(model.sha256.len(), 64);
            assert!(model.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(
                model
                    .filename
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            );
            if model.engine == Engine::TranscribeCpp {
                assert_eq!(model.revision.len(), 40);
                assert!(model.revision.bytes().all(|b| b.is_ascii_hexdigit()));
                assert!(model.id.starts_with("handy-computer/"));
                assert!(model.filename.ends_with(".gguf"));
            }
        }
    }

    #[test]
    fn rejects_cancelled_truncated_oversized_and_corrupt_payloads() {
        let checksum = format!("{:x}", Sha256::digest(b"abc"));
        for (payload, cancelled, expected, bytes_written) in [
            (&b"abc"[..], false, true, 3),
            (&b"ab"[..], false, false, 2),
            (&b"abcd"[..], false, false, 0),
            (&b"xyz"[..], false, false, 3),
            (&b"abc"[..], true, false, 0),
        ] {
            let mut file = tempfile::tempfile().unwrap();
            let progress = DownloadProgress::default();
            if cancelled {
                progress.cancel();
            }
            assert_eq!(
                copy_verified(payload, &mut file, 3, &checksum, &progress).is_ok(),
                expected
            );
            assert_eq!(progress.bytes_written(), bytes_written);
        }
    }
}
