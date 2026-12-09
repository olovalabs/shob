use std::{ffi::OsStr, path::Path};

use anyhow::{Context as _, Result, ensure};

#[path = "../../../src/voice_cpp/worker.rs"]
mod worker;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    ensure!(
        args.next().as_deref() == Some(OsStr::new("--voice-worker")),
        "Expected --voice-worker"
    );
    let library = args.next().context("Missing speech engine path")?;
    let model = args.next().context("Missing speech model path")?;
    let budget = args
        .next()
        .and_then(|value| value.to_str()?.parse().ok())
        .context("Missing speech worker memory limit")?;
    worker::worker_main(Path::new(&library), Path::new(&model), budget)
}
