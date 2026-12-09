fn main() {
    println!("cargo:rerun-if-changed=build.rs");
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
