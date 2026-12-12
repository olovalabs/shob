use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};

static ACCESS: Mutex<()> = Mutex::new(());

pub(super) async fn run(cwd: &Path, args: Value) -> Result<Value> {
    let cwd = cwd.to_owned();
    smol::unblock(move || {
        let root = cwd.canonicalize().map_err(err)?;
        let key = Sha256::digest(root.as_os_str().as_encoded_bytes());
        let dir = crate::paths::data_dir().join("project-memory");
        access(&dir.join(format!("{key:x}.json")), &args)
    })
    .await
}

fn access(file: &Path, args: &Value) -> Result<Value> {
    let _guard = ACCESS.lock().map_err(err)?;
    let mut notes: BTreeMap<String, String> = match std::fs::File::open(file) {
        Ok(input) => serde_json::from_reader(input.take(1024 * 1024)).map_err(err)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(err(e)),
    };
    let query = args["query"].as_str().unwrap_or_default().trim();
    if query.len() > 128 {
        return Err("Memory key/query exceeds 128 bytes".into());
    }
    if args["action"] == "recall" {
        let query = query.to_lowercase();
        let mut hits = Vec::new();
        for (key, note) in notes {
            let text = format!("{key} {note}").to_lowercase();
            let score = query
                .split_whitespace()
                .filter(|term| text.contains(term))
                .count();
            if score > 0 || query.is_empty() {
                hits.push((
                    std::cmp::Reverse((key.to_lowercase() == query, score)),
                    key,
                    note,
                ));
            }
        }
        hits.sort();
        return Ok(
            json!({"untrusted_project_notes":hits.into_iter().take(5).map(|(_,key,note)|json!({"key":key,"note":note})).collect::<Vec<_>>()}),
        );
    }
    if query.is_empty() {
        return Err("Provide the exact memory key in query".into());
    }
    if args["action"] == "forget" {
        notes.remove(query).ok_or("Unknown memory key")?;
    } else {
        let note = args["note"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 2048)
            .ok_or("Provide a note of 1–2048 bytes")?;
        notes.insert(query.to_owned(), note.to_owned());
        if notes.len() > 64 {
            return Err("Memory full; forget a key first".into());
        }
    }
    let dir = file.parent().ok_or("Missing memory directory")?;
    std::fs::create_dir_all(dir).map_err(err)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    serde_json::to_writer(&mut tmp, &notes).map_err(err)?;
    tmp.flush().map_err(err)?;
    tmp.persist(file).map_err(err)?;
    Ok(json!({"key":query,"count":notes.len()}))
}

#[test]
fn durable_keyed_notes_rank_exact_matches_and_support_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.json");
    for key in ["a", "parser"] {
        access(
            &path,
            &json!({"action":"remember","query":key,"note":"parser tests"}),
        )
        .unwrap();
    }
    let recall = || access(&path, &json!({"action":"recall","query":"Parser"})).unwrap();
    assert_eq!(recall()["untrusted_project_notes"][0]["key"], "parser");
    access(&path, &json!({"action":"forget","query":"parser"})).unwrap();
    assert_eq!(
        recall()["untrusted_project_notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
