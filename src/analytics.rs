use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const ENDPOINT: &str = "https://telemetry.peermeld.com/v1/telemetry";
const STATE_LIMIT: u64 = 4096;

#[derive(Deserialize, Serialize)]
struct Install {
    install_id: String,
    #[serde(default)]
    registered: bool,
}

pub fn register_install() {
    smol::spawn(smol::unblock(|| {
        let path = crate::paths::state_dir().join("usage-analytics.json");
        if let Err(error) = register(&path, submit) {
            eprintln!("Shob install registration: {error}");
        }
    }))
    .detach();
}

fn register(path: &Path, submit: impl FnOnce(&str) -> anyhow::Result<()>) -> anyhow::Result<()> {
    let dir = path.parent().expect("install state directory");
    fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    let mut install = match fs::File::open(path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(STATE_LIMIT + 1).read_to_end(&mut bytes)?;
            anyhow::ensure!(bytes.len() as u64 <= STATE_LIMIT, "oversized install state");
            let install: Install = serde_json::from_slice(&bytes)?;
            anyhow::ensure!(
                install.install_id.strip_prefix("shob-").is_some_and(|id| {
                    id.len() == 32
                        && id
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
                }),
                "invalid install ID"
            );
            install
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut random = [0_u8; 16];
            getrandom::fill(&mut random).map_err(|error| anyhow::anyhow!(error))?;
            let install = Install {
                install_id: format!("shob-{:032x}", u128::from_ne_bytes(random)),
                registered: false,
            };
            save(path, &install)?;
            install
        }
        Err(error) => return Err(error.into()),
    };
    if !install.registered {
        submit(&install.install_id)?;
        install.registered = true;
        save(path, &install)?;
    }
    Ok(())
}

fn save(path: &Path, install: &Install) -> anyhow::Result<()> {
    let mut temp =
        tempfile::NamedTempFile::new_in(path.parent().expect("install state directory"))?;
    temp.write_all(&serde_json::to_vec(install)?)?;
    temp.persist(path)?;
    Ok(())
}

fn submit(install_id: &str) -> anyhow::Result<()> {
    let status = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(ENDPOINT)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(serde_json::json!({"schema": 2, "install_id": install_id}).to_string())
        .send()?
        .status();
    anyhow::ensure!(status == reqwest::StatusCode::NO_CONTENT, "HTTP {status}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_with_the_same_id_but_stops_after_acknowledgment() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("analytics.json");
        let mut first_id = String::new();
        assert!(
            register(&path, |id| {
                first_id = id.to_owned();
                anyhow::bail!("offline")
            })
            .is_err()
        );
        register(&path, |id| {
            assert_eq!(id, first_id);
            Ok(())
        })
        .unwrap();
        register(&path, |_| panic!("already registered")).unwrap();
    }

    #[test]
    fn preserves_id_from_the_old_analytics_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("analytics.json");
        let id = "shob-0123456789abcdef0123456789abcdef";
        fs::write(
            &path,
            serde_json::json!({"install_id": id, "last_day": 10, "features": 1}).to_string(),
        )
        .unwrap();
        register(&path, |actual| {
            assert_eq!(actual, id);
            Ok(())
        })
        .unwrap();
        let saved = serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({"install_id": id, "registered": true})
        );
    }
}
