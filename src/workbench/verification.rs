use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

const MAX_RECORD_BYTES: u64 = 8192;
static ACCESS: Mutex<()> = Mutex::new(());

#[derive(serde::Deserialize, serde::Serialize)]
struct Record {
    argv: Vec<String>,
    passed_at_unix_ms: u64,
}

impl Record {
    fn valid(&self) -> bool {
        (2..=5).contains(&self.argv.len())
            && self.argv.iter().all(|arg| {
                !arg.is_empty() && arg.len() <= 1024 && !arg.chars().any(char::is_control)
            })
    }
}

fn record_path(data: &Path, canonical_root: &Path) -> PathBuf {
    let key = Sha256::digest(canonical_root.as_os_str().as_encoded_bytes());
    data.join("project-verification")
        .join(format!("{key:x}.json"))
}

fn read(path: &Path) -> Result<Option<Record>> {
    match std::fs::File::open(path) {
        Ok(input) => {
            let record: Record =
                serde_json::from_reader(input.take(MAX_RECORD_BYTES)).map_err(err)?;
            if !record.valid() {
                return Err("Invalid saved verification record".into());
            }
            Ok(Some(record))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(err(error)),
    }
}

fn store(path: &Path, record: &Record) -> Result<()> {
    if !record.valid() {
        return Err("Verification command does not fit the history record".into());
    }
    let encoded = serde_json::to_vec(record).map_err(err)?;
    if encoded.len() as u64 > MAX_RECORD_BYTES {
        return Err("Verification record exceeds its size limit".into());
    }
    let _guard = ACCESS.lock().map_err(err)?;
    if read(path).is_ok_and(|previous| {
        previous.is_some_and(|previous| previous.passed_at_unix_ms > record.passed_at_unix_ms)
    }) {
        return Ok(());
    }
    let dir = path.parent().ok_or("Missing verification directory")?;
    std::fs::create_dir_all(dir).map_err(err)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    tmp.write_all(&encoded).map_err(err)?;
    tmp.as_file().sync_all().map_err(err)?;
    tmp.persist(path).map_err(err)?;
    Ok(())
}

fn remove(path: &Path) -> Result<bool> {
    let _guard = ACCESS.lock().map_err(err)?;
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(err(error)),
    }
}

pub(super) async fn remember(canonical_root: PathBuf, argv: Arc<[String]>) -> bool {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    smol::unblock(move || {
        let path = record_path(&crate::paths::data_dir(), &canonical_root);
        store(
            &path,
            &Record {
                argv: argv.to_vec(),
                passed_at_unix_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            },
        )
        .is_ok()
    })
    .await
}

pub(super) async fn history(cwd: &Path, forget: bool) -> Result<Value> {
    let cwd = cwd.to_owned();
    smol::unblock(move || {
        let root = cwd.canonicalize().map_err(err)?;
        let path = record_path(&crate::paths::data_dir(), &root);
        if forget {
            return Ok(json!({"forgot": remove(&path)?}));
        }
        Ok(json!({"untrusted_last_success": read(&path)?, "confirms_current_code": false}))
    })
    .await
}

#[test]
fn last_success_is_bounded_project_scoped_and_deletable() {
    let dir = tempfile::tempdir().unwrap();
    let a = record_path(dir.path(), Path::new("project-a"));
    let b = record_path(dir.path(), Path::new("project-b"));
    let record = |target: &str, time| Record {
        argv: vec![
            "cargo".into(),
            "test".into(),
            "--test".into(),
            target.into(),
        ],
        passed_at_unix_ms: time,
    };
    store(&a, &record("parser", 2)).unwrap();
    store(&a, &record("old", 1)).unwrap();
    assert!(store(&a, &record(&"x".repeat(1025), 3)).is_err());
    assert_eq!(read(&a).unwrap().unwrap().argv[3], "parser");
    assert_eq!(
        std::fs::read_to_string(&a).unwrap(),
        r#"{"argv":["cargo","test","--test","parser"],"passed_at_unix_ms":2}"#
    );
    assert!(read(&b).unwrap().is_none());
    assert!(remove(&a).unwrap());
    assert!(!remove(&a).unwrap());
    assert!(read(&a).unwrap().is_none());
}
