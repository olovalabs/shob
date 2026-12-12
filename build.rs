fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    bundle_pi();
    pin_cleanup_worker();
    println!("cargo:rustc-check-cfg=cfg(embedded_browser)");
    if matches!(
        std::env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("linux" | "macos" | "windows")
    ) && matches!(
        std::env::var("CARGO_CFG_TARGET_ARCH").as_deref(),
        Ok("x86_64" | "aarch64")
    ) {
        println!("cargo:rustc-cfg=embedded_browser");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("assets/macos/Info.plist");
        println!("cargo:rerun-if-changed={}", plist.display());
        for argument in [
            "-sectcreate",
            "__TEXT",
            "__info_plist",
            plist.to_str().unwrap(),
        ] {
            println!("cargo:rustc-link-arg-bin=shob=-Xlinker");
            println!("cargo:rustc-link-arg-bin=shob={argument}");
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
    {
        build_x64_voice_worker();
    }
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let version = env!("CARGO_PKG_VERSION");
        let major = env!("CARGO_PKG_VERSION_MAJOR");
        let minor = env!("CARGO_PKG_VERSION_MINOR");
        let patch = env!("CARGO_PKG_VERSION_PATCH");
        let resource =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("shob.rc");
        std::fs::write(
            &resource,
            format!(
                r#"1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "Shob"
            VALUE "FileVersion", "{version}"
            VALUE "OriginalFilename", "shob.exe"
            VALUE "ProductName", "Shob"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
            ),
        )
        .unwrap();
        embed_resource::compile_for(resource, ["shob"], embed_resource::NONE)
            .manifest_required()
            .unwrap();
    }
}

fn bundle_pi() {
    use sha2::{Digest, Sha256};
    use std::{env, fs, io, path::PathBuf, process::Command};

    const VERSION: &str = "1.10.0";
    println!("cargo:rerun-if-env-changed=SHOB_PI_ARCHIVE");
    println!("cargo:rerun-if-env-changed=SHOB_PI_NODE_XZ");
    println!("cargo:rustc-check-cfg=cfg(bundled_node_pi)");
    println!("cargo:rerun-if-changed=assets/pi-LICENSE");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    if let Some(source) = env::var_os("SHOB_PI_NODE_XZ") {
        assert!(
            env::var_os("SHOB_PI_ARCHIVE").is_none(),
            "Set only one Pi archive override"
        );
        let source = fs::canonicalize(source).expect("Locate SHOB_PI_NODE_XZ");
        println!("cargo:rerun-if-changed={}", source.display());
        let manifest = pi_manifest(fs::File::open(&source).unwrap(), os == "windows", true);
        let mut hash = Sha256::new();
        io::copy(&mut fs::File::open(&source).unwrap(), &mut hash).unwrap();
        fs::write(out.join("pi_manifest.rs"), manifest).unwrap();
        println!("cargo:rustc-cfg=bundled_node_pi");
        println!(
            "cargo:rustc-env=SHOB_PI_RELEASE={VERSION}-node-{:x}",
            hash.finalize()
        );
        println!("cargo:rustc-env=SHOB_PI_ARCHIVE_PATH={}", source.display());
        return;
    }
    let (asset, digest) = match (os.as_str(), arch.as_str()) {
        ("linux", "x86_64") => (
            "pi-linux-x64.tar.gz",
            "9d3ab63c88f9974b74526b206592f50b2ef6e5858a5016d174a0234b28a6bd82",
        ),
        ("linux", "aarch64") => (
            "pi-linux-arm64.tar.gz",
            "8a481b3a167f8442813e2263b1f6025a99480ac39b1d02f841b4627a8b2aaaba",
        ),
        ("macos", "x86_64") => (
            "pi-darwin-x64.tar.gz",
            "ef00212bb6347f81c9c0ab1fde4d07ba958ffb26078e07e6c6202ab1907fe4e6",
        ),
        ("macos", "aarch64") => (
            "pi-darwin-arm64.tar.gz",
            "f62b267c3f5a47b5cf2c560f883b599f530be1729e5a33b4df4769e9b32b1f8f",
        ),
        ("windows", "x86_64") => (
            "pi-windows-x64.zip",
            "ebfb395df6253aebf410f1efb27c8bc763d126b525f6a6b0adef6b952e5761cb",
        ),
        ("windows", "aarch64") => (
            "pi-windows-arm64.zip",
            "28cd1c08118f53f643067af6f10b035cfa23138613da4356f67543400ed6f527",
        ),
        _ => panic!("Pi {VERSION} has no release for {os}/{arch}"),
    };
    let archive = out.join(format!("{VERSION}-{asset}"));
    let verified = |path: &std::path::Path| -> io::Result<bool> {
        let mut hash = Sha256::new();
        io::copy(&mut fs::File::open(path)?, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()) == digest)
    };
    let source = env::var_os("SHOB_PI_ARCHIVE").map(PathBuf::from);
    if let Some(path) = &source {
        println!("cargo:rerun-if-changed={}", path.display());
        assert!(
            verified(path).expect("Read SHOB_PI_ARCHIVE"),
            "SHOB_PI_ARCHIVE must be the official {asset} for Pi {VERSION} ({digest})"
        );
    }
    if !verified(&archive).unwrap_or(false) {
        if let Some(path) = source {
            fs::copy(path, &archive).expect("Cache Pi release");
        } else {
            let url = format!(
                "https://github.com/earendil-works/pi/releases/download/v{VERSION}/{asset}"
            );
            let status = Command::new("curl")
                .args(["-q", "-fsSL", "--proto", "=https", "--output"])
                .arg(&archive)
                .arg(&url)
                .status()
                .expect("Install curl or set SHOB_PI_ARCHIVE to the downloaded release archive");
            assert!(status.success(), "Download {url} or set SHOB_PI_ARCHIVE");
        }
        assert!(
            verified(&archive).expect("Read Pi release"),
            "Pi release SHA256 mismatch: expected {digest}"
        );
    }
    println!("cargo:rustc-env=SHOB_PI_RELEASE={VERSION}-{digest}");
    println!("cargo:rustc-env=SHOB_PI_ARCHIVE_PATH={}", archive.display());
    println!("cargo:rerun-if-changed={}", archive.display());
    let manifest = pi_manifest(fs::File::open(archive).unwrap(), os == "windows", false);
    fs::write(out.join("pi_manifest.rs"), manifest).unwrap();
}

// Trust only the pinned archive, never a manifest stored alongside the cached executable.
fn pi_manifest(archive: std::fs::File, windows: bool, node_bundle: bool) -> String {
    use sha2::{Digest, Sha256};
    use std::{collections::BTreeMap, io, path::Path};

    let mut entries = BTreeMap::new();
    let mut record = |path: &Path, dir: bool, executable: bool, input: &mut dyn io::Read| {
        if path.as_os_str().is_empty() {
            return;
        }
        let name = path.to_str().unwrap().trim_end_matches('/').to_owned();
        let file = (!dir).then(|| {
            let mut hash = Sha256::new();
            let len = io::copy(input, &mut hash).unwrap();
            (len, executable, <[u8; 32]>::from(hash.finalize()))
        });
        assert!(entries.insert(name, file).is_none());
    };
    if windows && !node_bundle {
        let mut zip = zip::ZipArchive::new(archive).unwrap();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).unwrap();
            assert!(!entry.is_symlink());
            record(
                &entry.enclosed_name().unwrap(),
                entry.is_dir(),
                false,
                &mut entry,
            );
        }
    } else {
        let input: Box<dyn io::Read> = if node_bundle {
            Box::new(lzma_rust2::XzReader::new_mem_limit(archive, false, 65536))
        } else {
            Box::new(flate2::read::GzDecoder::new(archive))
        };
        let mut tar = tar::Archive::new(input);
        for entry in tar.entries().unwrap() {
            let mut entry = entry.unwrap();
            let kind = entry.header().entry_type();
            assert!(kind.is_dir() || kind.is_file());
            let path = entry.path().unwrap().into_owned();
            record(
                path.strip_prefix("pi").unwrap(),
                kind.is_dir(),
                entry.header().mode().unwrap() & 0o111 != 0,
                &mut entry,
            );
        }
    }
    record(
        Path::new("LICENSE"),
        false,
        false,
        &mut &include_bytes!("assets/pi-LICENSE")[..],
    );
    let binary = match (node_bundle, windows) {
        (true, true) => "node.exe",
        (true, false) => "node",
        (false, true) => "pi.exe",
        (false, false) => "pi",
    };
    assert!(entries[binary].is_some_and(|(_, executable, _)| windows || executable));
    if node_bundle {
        assert!(
            entries["node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"].is_some()
        );
    }
    format!("&{:?}", entries.into_iter().collect::<Vec<_>>())
}

fn pin_cleanup_worker() {
    use sha2::{Digest, Sha256};
    use std::{env, fs, io, path::PathBuf};

    println!("cargo:rerun-if-env-changed=SHOB_CLEANUP_WORKER");
    println!("cargo:rerun-if-env-changed=SHOB_OFFICIAL_RELEASE");
    let official = env::var("SHOB_OFFICIAL_RELEASE").as_deref() == Ok("1");
    let Some(path) = env::var_os("SHOB_CLEANUP_WORKER") else {
        assert!(!official, "Release builds must pin the cleanup worker");
        return;
    };
    let path = PathBuf::from(path)
        .canonicalize()
        .expect("Find cleanup worker");
    println!("cargo:rerun-if-changed={}", path.display());
    let mut hash = Sha256::new();
    let mut file = fs::File::open(&path).expect("Open cleanup worker");
    let size = io::copy(&mut file, &mut hash).expect("Hash cleanup worker");
    assert!(size > 0);
    println!("cargo:rustc-env=SHOB_CLEANUP_BYTES={size}");
    println!("cargo:rustc-env=SHOB_CLEANUP_DIGEST={:x}", hash.finalize());
    let target = env::var("TARGET").unwrap();
    println!("cargo:rustc-env=SHOB_CLEANUP_TARGET={target}");
    if !official {
        println!("cargo:rustc-env=SHOB_LOCAL_CLEANUP_PATH={}", path.display());
    }
}

fn build_x64_voice_worker() {
    const TARGET: &str = "x86_64-pc-windows-msvc";
    let target_dir =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("voice-worker");
    println!("cargo:rerun-if-changed=tools/voice-worker");
    println!("cargo:rerun-if-changed=src/voice_cpp/worker.rs");
    // The upstream Windows speech runtime ships x64 DLLs only.
    let status = std::process::Command::new(std::env::var_os("CARGO").unwrap())
        .args([
            "build",
            "--locked",
            "--release",
            "--manifest-path",
            "tools/voice-worker/Cargo.toml",
            "--target",
            TARGET,
            "--target-dir",
        ])
        .arg(&target_dir)
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .status()
        .expect("start the build for the x64 Windows voice worker");
    assert!(
        status.success(),
        "Could not build the x64 Windows voice worker. Install the x64 MSVC build tools and run `rustup target add {TARGET}`."
    );
    println!(
        "cargo:rustc-env=SHOB_VOICE_WORKER_X64={}",
        target_dir
            .join(TARGET)
            .join("release/shob-voice-worker.exe")
            .display()
    );
}
