mod atoms;
mod bpe;
mod clock;
mod crf;
mod decode;
mod guard;
mod itn;
mod onnx;
mod protocol;
mod safety;
mod v3;

use std::{
    io::{self, Read, Write},
    path::Path,
    time::Instant,
};

use protocol::{BUDGET, MAX_BYTES, READY};
use v3::{config::Asr, runtime::Runtime};

pub fn run(folder: &Path) -> Result<(), String> {
    let runtime = Runtime::load(folder)?;
    serve(&runtime, io::stdin().lock(), io::stdout().lock()).map_err(|error| error.to_string())
}

fn serve(runtime: &Runtime, mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    output.write_all(&READY)?;
    output.flush()?;
    let mut header = [0; 5];
    let mut bytes = Vec::new();
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let asr = match header[0] {
            0 => Asr::Qwen3,
            1 => Asr::Parakeet,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        let len = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
        if !(1..=MAX_BYTES).contains(&len) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        bytes.resize(len, 0);
        input.read_exact(&mut bytes)?;
        let raw = std::str::from_utf8(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
        // A zero-length reply leaves the original transcript untouched.
        let result = clean_text(runtime, asr, raw, Instant::now() + BUDGET)
            .ok()
            .filter(|text| text.len() <= MAX_BYTES)
            .unwrap_or_default();
        output.write_all(&(result.len() as u32).to_le_bytes())?;
        output.write_all(result.as_bytes())?;
        output.flush()?;
    }
    Ok(())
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
