#[path = "../../../src/local_cleanup/worker.rs"]
mod local_cleanup;

fn main() -> Result<(), String> {
    let folder = std::env::args_os()
        .nth(1)
        .ok_or("Missing model directory")?;
    local_cleanup::run(std::path::Path::new(&folder))
}
