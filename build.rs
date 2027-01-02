fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    bundle_shob_worker();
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
        // GPUI Kit leaves Common Controls v6 (TaskDialogIndirect) to the host.
        let manifest = "components/gpui/resources/windows/gpui.manifest.xml";
        println!("cargo:rerun-if-changed={manifest}");
        std::fs::write(
            &resource,
            format!(
                r#"1 24 "{manifest}"
1 VERSIONINFO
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

fn bundle_shob_worker() {
    use sha2::{Digest, Sha256};
    use std::io::{self, Read, Seek};
    use std::{env, fs, path::PathBuf};

    println!("cargo:rustc-check-cfg=cfg(shob_check_only)");
    println!("cargo:rerun-if-env-changed=SHOB_CHECK_ONLY");
    println!("cargo:rerun-if-env-changed=SHOB_BUNDLE_RUST_AGENT");
    println!("cargo:rerun-if-env-changed=SHOB_OFFICIAL_RELEASE");
    let rust_source = env::var_os("SHOB_BUNDLE_RUST_AGENT").filter(|path| !path.is_empty());
    if env::var("SHOB_CHECK_ONLY").as_deref() == Ok("1") {
        assert!(
            env::var("PROFILE").as_deref() == Ok("debug")
                && env::var("SHOB_OFFICIAL_RELEASE").as_deref() != Ok("1"),
            "SHOB_CHECK_ONLY is forbidden for release builds"
        );
        assert!(
            rust_source.is_none(),
            "SHOB_BUNDLE_RUST_AGENT is incompatible with SHOB_CHECK_ONLY"
        );
        println!("cargo:rustc-cfg=shob_check_only");
        return;
    }

    let target = env::var("TARGET").unwrap();
    let executable = if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        "shob-rust-agent.exe"
    } else {
        "shob-rust-agent"
    };
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("target/shob-desktop")
        .join(&target);
    let source = rust_source.map_or_else(|| dir.join(executable), PathBuf::from);
    println!("cargo:rerun-if-changed={}", source.display());
    let mut worker = fs::File::open(&source).unwrap_or_else(|error| {
        panic!(
            "Build the Rust worker (`cargo build --locked --release --manifest-path tools/rust-agent/Cargo.toml`) and set SHOB_BUNDLE_RUST_AGENT to its executable: {}: {error}",
            source.display()
        );
    });
    let info = worker.metadata().unwrap();
    let size = info.len();
    assert!(
        info.is_file() && (1..=512 * 1024 * 1024).contains(&size),
        "Invalid desktop worker: {}",
        source.display()
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let level = if env::var("PROFILE").as_deref() == Ok("release") {
        19
    } else {
        3
    };
    let archive = out.join(format!("shob-worker-{level}.zst"));
    let hash_worker = |reader: &mut dyn Read| -> io::Result<(u64, String)> {
        let mut hash = Sha256::new();
        let bytes = io::copy(&mut reader.take(size + 1), &mut hash)?;
        Ok((bytes, format!("{:x}", hash.finalize())))
    };
    let (bytes, digest) = hash_worker(&mut worker).expect("Read desktop worker");
    assert_eq!(bytes, size, "Desktop worker size changed during the build");
    let verify_archive = |path: &std::path::Path| -> io::Result<bool> {
        let (bytes, hash) = hash_worker(&mut zstd::Decoder::new(fs::File::open(path)?)?)?;
        Ok(bytes == size && hash == digest)
    };
    if !verify_archive(&archive).unwrap_or(false) {
        let mut staged = tempfile::NamedTempFile::new_in(&out).unwrap();
        worker.rewind().unwrap();
        zstd::stream::copy_encode(worker, &mut staged, level).expect("Compress desktop worker");
        assert!(
            verify_archive(staged.path()).expect("Read compressed desktop worker"),
            "Compressed desktop worker digest mismatch"
        );
        staged.persist(&archive).expect("Cache desktop worker");
    }
    println!("cargo:rustc-env=SHOB_RUNTIME_BYTES={size}");
    println!("cargo:rustc-env=SHOB_RUNTIME_DIGEST={digest}");
    println!("cargo:rustc-env=SHOB_RUNTIME_ARCHIVE={}", archive.display());
    println!("cargo:rerun-if-changed={}", archive.display());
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
